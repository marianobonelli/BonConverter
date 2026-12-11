//! Reader for the Verion Vcom 7.0 / 10.0 prescription (the inverse of
//! `rx::native::verion_vcom`, which documents the byte-level format).
//!
//! One folder per field with, for each product N (1 to 4), `productN.map`
//! (text header: `LatMin`, `LonMin`, `Width`, `Height`...), `productN.dat`
//! (`Width·Height` little-endian `f32`, row by row from the **south**,
//! `-1` = no data) and `productN.bmp` (a PNG preview, ignored here). The cell
//! is always 0.0001° × 0.0001°: it is fixed in the Vcom and in Agromapas.
//! Names may be upper case (`PRODUCT1.MAP`: the monitor writes them back to
//! the USB drive that way).
//!
//! You can pick the folder or any of its `productN.map`/`.dat` files: either
//! way, every product in the folder is read, and each one is a product
//! (column) of the prescription. Each product may have its own extent (the
//! writer crops each grid to its cells with a rate); since they are all
//! aligned to multiples of 0.0001°, they are placed on a common grid and the
//! zones come from [`raster::zones`].
//!
//! What is lost or inferred:
//! - The **unit** is not in the file: the monitor reads the number in the
//!   channel's unit (Product 1 of the planting software = seeds per 10 m; the
//!   rest, and everything in the fertilizing software = kg/ha). It is
//!   inferred, in this order: from the header of the field's `WorkReg.txt`
//!   (`P1-DT[Kg/Ha]`, what the monitor logged), from `machine.cfg`
//!   (`SoftwareVersion=FERTIL…` → everything in kg/ha), from `MapName`
//!   (BonConverter puts the product name there: "Maiz" → sem/10m, "Urea" →
//!   kg/ha) and, if none of these tells, kg/ha with a warning. The value
//!   range cannot tell: soybean in sem/10m (120–250) and fertilizer in kg/ha
//!   (50–300) overlap.
//! - The field **name** is the folder's (that is how the monitor uses it and
//!   how BonConverter builds it); `MapName` is per product (the product, or
//!   the shapefile column name in Agromapas, "Dosis Pres") and becomes the
//!   product name unless it is generic ("Dosis…").
//! - `DefDose` (the cell average) is not used: it is recomputed on writing.
//! - Polygons come out stair-stepped in cells of ~11 × 9 m.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use super::raster::{self, RateGrid};
use super::{build_map, ImportProduct};
use crate::rx::read::RxMap;

/// Cells per degree (Agromapas works with coordinates × 10⁴).
const SCALE: f64 = 10_000.0;
/// Safety cap so a broken `.map` does not allocate too much memory.
const MAX_CELLS: usize = 50_000_000;

pub fn read(path: &Path) -> Result<RxMap, String> {
    let dir = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent().map(Path::to_path_buf).ok_or_else(|| format!("cannot find the folder of \"{}\"", path.display()))?
    };
    let files = find_products(&dir)?;
    if files.is_empty() {
        return Err("the folder has no Vcom productN.map / productN.dat".into());
    }

    let mut warnings = Vec::new();
    let mut products: Vec<Product> = Vec::new();
    for (n, (map, dat)) in files {
        let (Some(map), Some(dat)) = (map, dat) else {
            warnings.push(format!("product{n}: the .map or the .dat is missing; skipped."));
            continue;
        };
        let p = read_product(n, &map, &dat, &mut warnings)?;
        if p.values.iter().all(Option::is_none) {
            warnings.push(format!("product{n} has no cell with a rate; skipped."));
            continue;
        }
        products.push(p);
    }
    if products.is_empty() {
        return Err("no Vcom product has rates".into());
    }

    let grid = common_grid(&products, &mut warnings)?;
    let units = Units::from_field(&dir);
    let inputs: Vec<ImportProduct> =
        products.iter().map(|p| ImportProduct { name: product_name(&p.map_name), unit: units.of(p, &mut warnings) }).collect();

    let name = dir
        .file_name()
        .map(|f| f.to_string_lossy().trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| products.iter().map(|p| p.map_name.trim().to_string()).find(|s| !s.is_empty()))
        .unwrap_or_else(|| "Vcom".into());

    let zones = raster::zones(&grid);
    Ok(build_map(name, &inputs, zones, warnings))
}

/// Paths of a product's `.map` and `.dat` (either may be missing).
type Files = (Option<PathBuf>, Option<PathBuf>);

/// The folder's `productN.map` and `productN.dat`, by N (case-insensitive).
fn find_products(dir: &Path) -> Result<BTreeMap<u32, Files>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read the folder \"{}\": {e}", dir.display()))?;
    let mut res: BTreeMap<u32, Files> = BTreeMap::new();
    for e in entries.filter_map(Result::ok) {
        let path = e.path();
        if !path.is_file() {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_ascii_lowercase();
        let Some((base, ext)) = name.rsplit_once('.') else { continue };
        let Some(num) = base.strip_prefix("product") else { continue };
        let Ok(n) = num.parse::<u32>() else { continue };
        let pair = res.entry(n).or_default();
        match ext {
            "map" => pair.0 = Some(path),
            "dat" => pair.1 = Some(path),
            _ => {}
        }
    }
    Ok(res)
}

/// A `productN` that was read.
struct Product {
    n: u32,
    map_name: String,
    lat_min: f64,
    lon_min: f64,
    width: usize,
    height: usize,
    /// Row 0 = south; `None` = no data.
    values: Vec<Option<f64>>,
}

fn read_product(n: u32, map: &Path, dat: &Path, warnings: &mut Vec<String>) -> Result<Product, String> {
    let text = std::fs::read(map).map_err(|e| format!("cannot read product{n}.map: {e}"))?;
    let text = String::from_utf8_lossy(&text);
    let mut keys: HashMap<String, String> = HashMap::new();
    let mut header = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if line.starts_with('[') {
            header |= line.eq_ignore_ascii_case("[WGS84 Map]");
        } else if let Some((k, v)) = line.split_once('=') {
            keys.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    if !header && !keys.contains_key("latmin") {
        return Err(format!("product{n}.map is not a Vcom map (\"[WGS84 Map]\" is missing)"));
    }
    let num = |k: &str| -> Result<f64, String> {
        let v = keys.get(k).ok_or_else(|| format!("product{n}.map: \"{k}\" is missing"))?;
        v.replace(',', ".")
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or_else(|| format!("product{n}.map: \"{k}={v}\" is not a number"))
    };
    let lat_min = num("latmin")?;
    let lon_min = num("lonmin")?;
    let width = num("width")?;
    let height = num("height")?;
    if width < 1.0 || height < 1.0 || width.fract() != 0.0 || height.fract() != 0.0 {
        return Err(format!("product{n}.map: invalid grid size ({width} × {height})"));
    }
    let (width, height) = (width as usize, height as usize);
    if width.saturating_mul(height) > MAX_CELLS {
        return Err(format!("product{n}.map: grid of {width} × {height} cells, too large"));
    }
    if lat_min.abs() > 90.0 || lon_min.abs() > 180.0 {
        return Err(format!("product{n}.map: corner out of range ({lon_min}, {lat_min})"));
    }
    // LatMax/LonMax are redundant (the cell is fixed); if they do not match,
    // warn and use the Vcom cell, which is what the monitor does.
    if let (Ok(lat_max), Ok(lon_max)) = (num("latmax"), num("lonmax")) {
        let (h, w) = ((lat_max - lat_min) * SCALE, (lon_max - lon_min) * SCALE);
        if (h - height as f64).abs() > 0.5 || (w - width as f64).abs() > 0.5 {
            warnings.push(format!(
                "product{n}.map: LatMax/LonMax do not match {width} × {height} cells of 0.0001°; the fixed Vcom cell is used."
            ));
        }
    }

    let bytes = std::fs::read(dat).map_err(|e| format!("cannot read product{n}.dat: {e}"))?;
    let cells = width * height;
    if bytes.len() < cells * 4 {
        return Err(format!(
            "product{n}.dat has {} bytes and the .map requires {} ({width} × {height} × 4): it is truncated",
            bytes.len(),
            cells * 4
        ));
    }
    if bytes.len() > cells * 4 {
        warnings.push(format!("product{n}.dat has {} extra bytes; they are ignored.", bytes.len() - cells * 4));
    }
    // The f32 is converted to the shortest decimal that represents it
    // (30.04f32 → 30.04 and not 30.040000915…): Agromapas and BonConverter
    // write rates with 2 decimals.
    let mut cache: HashMap<u32, f64> = HashMap::new();
    let mut invalid = 0usize;
    let values = bytes[..cells * 4]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| {
            let v = f32::from_le_bytes(*c);
            if v.is_nan() || v < 0.0 {
                if v.is_finite() && v != -1.0 {
                    invalid += 1;
                }
                return None;
            }
            if v.is_infinite() {
                invalid += 1;
                return None;
            }
            Some(*cache.entry(v.to_bits()).or_insert_with(|| format!("{v}").parse::<f64>().unwrap_or(v as f64)))
        })
        .collect();
    if invalid > 0 {
        warnings.push(format!("product{n}: {invalid} cell(s) with invalid values are left without data."));
    }
    Ok(Product { n, map_name: keys.get("mapname").cloned().unwrap_or_default(), lat_min, lon_min, width, height, values })
}

/// Places every product on a single 0.0001° grid. Corners are multiples of
/// 0.0001° (`integer / 10⁴`), so rounding to cell indices is enough; with a
/// single product the corner is used as is.
fn common_grid(products: &[Product], warnings: &mut Vec<String>) -> Result<RateGrid, String> {
    let cell = 1.0 / SCALE;
    let np = products.len();
    if np == 1 {
        let p = &products[0];
        return Ok(RateGrid {
            west: p.lon_min,
            south: p.lat_min,
            cell_lon: cell,
            cell_lat: cell,
            width: p.width,
            height: p.height,
            products: 1,
            rates: p.values.clone(),
        });
    }
    let index = |v: f64| (v * SCALE).round() as i64;
    for p in products {
        let (dy, dx) = ((p.lat_min * SCALE - index(p.lat_min) as f64).abs(), (p.lon_min * SCALE - index(p.lon_min) as f64).abs());
        if dy > 1e-3 || dx > 1e-3 {
            warnings.push(format!(
                "product{}: the corner is not on the 0.0001° grid; it is shifted up to {:.0} m to align it with the other products.",
                p.n,
                dy.max(dx) * 11.132
            ));
        }
    }
    let r0 = products.iter().map(|p| index(p.lat_min)).min().unwrap_or(0);
    let c0 = products.iter().map(|p| index(p.lon_min)).min().unwrap_or(0);
    let r1 = products.iter().map(|p| index(p.lat_min) + p.height as i64).max().unwrap_or(0);
    let c1 = products.iter().map(|p| index(p.lon_min) + p.width as i64).max().unwrap_or(0);
    let (height, width) = ((r1 - r0) as usize, (c1 - c0) as usize);
    if width.saturating_mul(height).saturating_mul(np) > MAX_CELLS {
        return Err(format!(
            "the products together span {width} × {height} cells: too large (are they in different places?)"
        ));
    }
    let mut rates = vec![None; width * height * np];
    for (k, p) in products.iter().enumerate() {
        let (dr, dc) = ((index(p.lat_min) - r0) as usize, (index(p.lon_min) - c0) as usize);
        for r in 0..p.height {
            for c in 0..p.width {
                rates[((r + dr) * width + c + dc) * np + k] = p.values[r * p.width + c];
            }
        }
    }
    Ok(RateGrid { west: c0 as f64 / SCALE, south: r0 as f64 / SCALE, cell_lon: cell, cell_lat: cell, width, height, products: np, rates })
}

/// `MapName` as the product name, except the generic ones from Agromapas
/// ("Dosis Pres", the shapefile column name) or BonConverter ("Dosis", when
/// the product had no name).
fn product_name(map_name: &str) -> String {
    if is_generic(map_name) { String::new() } else { map_name.trim().to_string() }
}

fn is_generic(map_name: &str) -> bool {
    let l = map_name.trim().to_lowercase();
    l.is_empty() || ["dosis", "dose", "rate", "valor", "value"].iter().any(|g| l.starts_with(g))
}

/// What the field folder says about units.
#[derive(Default)]
struct Units {
    /// By product number, from the `WorkReg.txt` header (`P1-DT[Kg/Ha]`).
    work_reg: HashMap<u32, &'static str>,
    /// `SoftwareVersion=FERTIL…` in `machine.cfg`.
    fertilizer_sw: bool,
}

impl Units {
    fn from_field(dir: &Path) -> Units {
        let mut u = Units::default();
        if let Some(first) = find_file(dir, "workreg.txt").and_then(|p| first_line(&p)) {
            for field in first.split(',') {
                let field = field.trim();
                let Some(rest) = field.strip_prefix('P').or_else(|| field.strip_prefix('p')) else { continue };
                let Some((num, unit)) = rest.split_once("-DT[").or_else(|| rest.split_once("-dt[")) else { continue };
                let (Ok(n), Some(unit)) = (num.parse::<u32>(), unit.strip_suffix(']')) else { continue };
                if let Some(un) = unit_from_text(unit) {
                    u.work_reg.insert(n, un);
                }
            }
        }
        if let Some(cfg) = find_file(dir, "machine.cfg").and_then(|p| std::fs::read(p).ok()) {
            let cfg = String::from_utf8_lossy(&cfg);
            u.fertilizer_sw = cfg.lines().filter_map(|l| l.split_once('=')).any(|(k, v)| {
                k.trim().eq_ignore_ascii_case("SoftwareVersion") && v.trim().to_ascii_uppercase().starts_with("FERTIL")
            });
        }
        u
    }

    fn of(&self, p: &Product, warnings: &mut Vec<String>) -> String {
        if let Some(u) = self.work_reg.get(&p.n) {
            return u.to_string();
        }
        if self.fertilizer_sw {
            return "kg/ha".into();
        }
        if let Some(u) = unit_from_name(&p.map_name) {
            return u.into();
        }
        // No clues: Products 2 to 4 are always kg/ha on the Vcom (fertilizers
        // of the planting software, or the fertilizing software); Product 1
        // may be seed (sem/10m) or fertilizer. Agromapas exports ("Dosis
        // Pres") are typically for fertilizer spreaders, so kg/ha is assumed
        // with a warning.
        if p.n == 1 {
            warnings.push(
                "The Vcom does not store the unit: Product 1 is taken as fertilizer in kg/ha. If it is seed, it is in seeds per 10 m.".into(),
            );
        }
        "kg/ha".into()
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.is_file() && p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name)))
}

fn first_line(p: &Path) -> Option<String> {
    let mut line = Vec::new();
    BufReader::new(std::fs::File::open(p).ok()?).read_until(b'\n', &mut line).ok()?;
    Some(String::from_utf8_lossy(&line).into_owned())
}

/// Unit from the `WorkReg.txt` header (`Kg/Ha`, `s/10m`...) as the texts the
/// UI understands.
fn unit_from_text(t: &str) -> Option<&'static str> {
    let u: String = t.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if u.contains("10m") {
        Some("sem/10m")
    } else if u.contains("kg") {
        Some("kg/ha")
    } else if u.starts_with("l/") || u.starts_with("lt") || u.contains("l/ha") {
        Some("l/ha")
    } else if u.contains("ks/") || u.contains("mil") {
        Some("miles sem/ha")
    } else if u.ends_with("/m") {
        Some("sem/m")
    } else if u.ends_with("/ha") && (u.starts_with('s') || u.starts_with("pl")) {
        Some("sem/ha")
    } else {
        None
    }
}

/// Unit from the product name BonConverter puts in `MapName`. The word lists
/// match crop and fertilizer names as users type them (Spanish and
/// Portuguese included).
fn unit_from_name(map_name: &str) -> Option<&'static str> {
    let l = map_name.to_lowercase();
    let words: Vec<&str> = l.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    const SEEDS: &[&str] = &[
        "maiz", "maíz", "soj", "giras", "trig", "sorg", "ceba", "colza", "aven", "arvej", "pisingal", "semill", "seed", "centen", "mani",
        "algod", "porot", "garban", "alfalf",
    ];
    const FERTILIZER_PREFIXES: &[&str] = &["urea", "fosf", "sulf", "fert", "nitr", "yeso", "mezcl", "superf", "abono", "adubo", "micro"];
    const FERTILIZERS: &[&str] = &["map", "dap", "uan", "tsp", "spt", "sps", "npk", "cal", "kg", "kgha"];
    if words.iter().any(|w| *w == "sem" || SEEDS.iter().any(|s| w.starts_with(s))) {
        return Some("sem/10m");
    }
    if words.iter().any(|w| FERTILIZERS.contains(w) || FERTILIZER_PREFIXES.iter().any(|s| w.starts_with(s))) {
        return Some("kg/ha");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rx::geom::{polygon_area_ha, Polygon};
    use crate::rx::native::api::{NativeKind, NativeProduct, NativeRx, NativeZone};
    use crate::rx::read::Attr;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Polygon {
        Polygon { outer: vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], holes: vec![] }
    }

    fn temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("bonconv_vcom_{label}_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes the writer's output under `base` (with the relative paths it
    /// returns), optionally turning the file names to upper case.
    fn dump(o: &crate::rx::native::api::NativeOutput, base: &Path, upper: bool) {
        for f in &o.files {
            let mut path = base.join(&f.rel_path);
            if upper {
                let name = path.file_name().unwrap().to_string_lossy().to_uppercase();
                path.set_file_name(name);
            }
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &f.bytes).unwrap();
        }
    }

    fn rates(f: &crate::rx::read::RxFeature, n: usize) -> Vec<Option<f64>> {
        f.attrs[..n].iter().map(Attr::as_f64).collect()
    }

    fn text(a: &Attr) -> String {
        match a {
            Attr::Text(s) => s.clone(),
            _ => String::new(),
        }
    }

    fn area(polys: &[Polygon]) -> f64 {
        polys.iter().map(polygon_area_ha).sum()
    }

    /// Seed + fertilizer, with a hole, a zone without fertilizer (product2
    /// ends up smaller than product1) and a zone not aligned to the grid.
    fn zones() -> Vec<NativeZone> {
        let mut with_hole = square(-60.0010, -34.0010, -60.0000, -34.0000);
        with_hole.holes.push(vec![(-60.0006, -34.0006), (-60.0004, -34.0006), (-60.0004, -34.0004), (-60.0006, -34.0004)]);
        vec![
            NativeZone { polygons: vec![with_hole], rates: vec![Some(30.04), Some(100.0)] },
            NativeZone { polygons: vec![square(-60.0010, -34.0000, -60.0000, -33.9990)], rates: vec![Some(35.0), None] },
            NativeZone { polygons: vec![square(-59.999_93, -34.002_07, -59.997_96, -34.000_12)], rates: vec![Some(40.5), Some(150.0)] },
        ]
    }

    #[test]
    fn round_trip_with_the_writer() {
        // A Spanish product name: the unit is inferred from it (sem/10m).
        let prods = vec![
            NativeProduct { name: "Maíz".into(), unit: "sem/10m".into(), kind: NativeKind::Seed },
            NativeProduct { name: "MAP".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let zs = zones();
        let params = BTreeMap::from([("equipo".to_string(), "siembra".to_string())]);
        let o = crate::rx::native::verion_vcom::write(&NativeRx { name: "Field 7", products: &prods, zones: &zs, params: &params }).unwrap();
        let base = temp_dir("roundtrip");
        dump(&o, &base, false);

        let map = read(&base.join("Field 7")).unwrap();
        assert_eq!(map.name, "Field 7");
        assert_eq!(map.columns.len(), 6);
        let f0 = &map.features[0];
        assert_eq!(text(&f0.attrs[2]), "Maiz");
        assert_eq!(text(&f0.attrs[3]), "MAP");
        assert_eq!(text(&f0.attrs[4]), "sem/10m");
        assert_eq!(text(&f0.attrs[5]), "kg/ha");
        assert_eq!(map.features.len(), 3, "{:?}", map.features.iter().map(|f| rates(f, 2)).collect::<Vec<_>>());

        for (z, tolerance) in zs.iter().zip([0.001, 0.001, 0.10]) {
            let f = map.features.iter().find(|f| rates(f, 2) == z.rates).unwrap_or_else(|| panic!("zone {:?} is missing", z.rates));
            let (a, b) = (area(&f.polygons), area(&z.polygons));
            assert!((a - b).abs() / b <= tolerance, "zone {:?}: {a} ha vs {b} ha", z.rates);
        }
        // The hole comes back as a hole.
        let f = map.features.iter().find(|f| rates(f, 2) == vec![Some(30.04), Some(100.0)]).unwrap();
        assert_eq!(f.polygons.iter().map(|p| p.holes.len()).sum::<usize>(), 1);
        let total: f64 = map.features.iter().map(|f| area(&f.polygons)).sum();
        let original: f64 = zs.iter().map(|z| area(&z.polygons)).sum();
        assert!((total - original).abs() / original < 0.03, "{total} vs {original}");

        // Picking a file (in upper case) instead of the folder gives the same.
        let base2 = temp_dir("upper");
        dump(&o, &base2, true);
        let m2 = read(&base2.join("Field 7").join("PRODUCT2.DAT")).unwrap();
        assert_eq!(m2.features.len(), 3);
        assert_eq!(m2.columns, map.columns);
        let _ = std::fs::remove_dir_all(base);
        let _ = std::fs::remove_dir_all(base2);
    }

    #[test]
    fn product_without_seed_and_field_units() {
        // Fertilizer spreader ("orden"), no product name: MapName = "Dosis".
        let prods = vec![NativeProduct { name: String::new(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let zs = vec![NativeZone { polygons: vec![square(-60.001, -34.001, -60.0, -34.0)], rates: vec![Some(120.0)] }];
        let params = BTreeMap::from([("equipo".to_string(), "orden".to_string())]);
        let o = crate::rx::native::verion_vcom::write(&NativeRx { name: "F", products: &prods, zones: &zs, params: &params }).unwrap();
        let base = temp_dir("units");
        dump(&o, &base, false);
        let field = base.join("F");

        let m = read(&field).unwrap();
        assert_eq!(m.columns.len(), 3);
        assert_eq!(m.features[0].attrs[1], Attr::Null);
        assert_eq!(text(&m.features[0].attrs[2]), "kg/ha");
        assert!(m.warnings.iter().any(|w| w.contains("does not store the unit")));

        // With a fertilizer spreader machine.cfg: kg/ha without a warning.
        std::fs::write(field.join("machine.cfg"), "[Archivo de configuracion de la maquina]\r\nSoftwareVersion=FERTIL3P-9.0sg\r\n").unwrap();
        let m = read(&field.join("product1.map")).unwrap();
        assert_eq!(text(&m.features[0].attrs[2]), "kg/ha");
        assert!(!m.warnings.iter().any(|w| w.contains("does not store the unit")));

        // WorkReg.txt takes precedence.
        std::fs::write(field.join("WorkReg.txt"), "1:WGS84-File,Latitud,Longitud,Fecha,P1-DT[s/10m],P1-DR[s/10m]\r\nOP,1,2\r\n").unwrap();
        let m = read(&field).unwrap();
        assert_eq!(text(&m.features[0].attrs[2]), "sem/10m");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn units_from_text_and_name() {
        assert_eq!(unit_from_text("Kg/Ha"), Some("kg/ha"));
        assert_eq!(unit_from_text("s/10m"), Some("sem/10m"));
        assert_eq!(unit_from_text("L/Ha"), Some("l/ha"));
        assert_eq!(unit_from_text("Km/h"), None);
        assert_eq!(unit_from_name("Maiz"), Some("sem/10m"));
        assert_eq!(unit_from_name("Soja DM46"), Some("sem/10m"));
        assert_eq!(unit_from_name("Urea"), Some("kg/ha"));
        assert_eq!(unit_from_name("MAP"), Some("kg/ha"));
        assert_eq!(unit_from_name("Dosis Pres"), None);
        assert!(is_generic("Dosis Pres") && is_generic("") && !is_generic("Maiz"));
    }

    #[test]
    fn truncated_dat_is_an_error() {
        let base = temp_dir("truncated");
        std::fs::write(base.join("product1.map"), "[WGS84 Map]\r\nMapName=X\r\nLatMin=-34\r\nLonMin=-60\r\nWidth=3\r\nHeight=3\r\n").unwrap();
        std::fs::write(base.join("product1.dat"), [0u8; 20]).unwrap();
        assert!(read(&base).unwrap_err().contains("truncated"));
        let _ = std::fs::remove_dir_all(base);
    }

    /// Reads every Vcom prescription folder (a folder with a `productN.map`)
    /// under `BONCONVERTER_SAMPLES`. Run with `-- --ignored`.
    #[test]
    #[ignore]
    fn reads_the_sample_folders() {
        let has_product = |dir: &Path| {
            std::fs::read_dir(dir).is_ok_and(|entries| {
                entries.filter_map(Result::ok).any(|e| {
                    let n = e.file_name().to_string_lossy().to_ascii_lowercase();
                    n.starts_with("product") && n.ends_with(".map")
                })
            })
        };
        let folders = super::super::sample_paths(|p| p.is_dir() && has_product(p));
        let mut good = 0;
        for c in &folders {
            match read(c) {
                Ok(m) => {
                    let n = m.columns.len() / 3;
                    let ha: f64 = m.features.iter().map(|f| area(&f.polygons)).sum();
                    let all: Vec<f64> = m.features.iter().flat_map(|f| rates(f, n)).flatten().collect();
                    let (min, max) = all.iter().fold((f64::MAX, f64::MIN), |(a, b), &v| (a.min(v), b.max(v)));
                    let unit = text(&m.features[0].attrs[2 * n]);
                    println!("{n} product(s), {} zones, {ha:.1} ha, rates {min}–{max} {unit}, {} warning(s)", m.features.len(), m.warnings.len());
                    let ok = ha > 0.0 && min >= 0.0 && max <= 500.0 && !unit.is_empty() && !m.features.is_empty();
                    if ok {
                        good += 1;
                    } else {
                        println!("  ^ fails the check");
                    }
                }
                Err(e) => println!("ERROR {e}"),
            }
        }
        println!("{good} of {} folders read correctly", folders.len());
        assert_eq!(good, folders.len());
    }
}
