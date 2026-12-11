//! Reader for the TIM `.srm` prescription (the inverse of
//! `rx::native::tim_srm`): the rate map ("Mapa de Dosificación") of the TIM /
//! Agrometal CS-Oro planter controllers and the TS-Oro Droid app, as produced
//! by proMAP-Siembra and as it comes back from the monitor.
//!
//! It is a grid in WGS84 degrees, in units of 0.1″ (1/36 000 of a degree),
//! little-endian (details in the writer):
//!
//! - 512-byte header: signature `B8 43` (`B9 45`, with the same layout, is
//!   also accepted), west and north edges (24 bits, `lon·36000 + 6 480 000`
//!   and `lat·36000 + 3 240 000`), cell side at 0x08 (1 = 0.1″; 2, 4… when
//!   the cell was doubled for a large field), width and height in cells
//!   (multiples of 8) at 0x15 and 0x17, and base (0x20) and scale (0x24) of
//!   each of the four products.
//! - From 0x200, blocks of 8 × 8 cells: block rows from the **north**, each
//!   from west to east; inside a block, row by row (north on top). Each cell
//!   is 8 bytes `[p1, p2, p3, p4, 00, 00, 01, 01]`.
//! - Code per product: `FF` = outside, `00` = rate 0 (inside the field), and
//!   otherwise `rate = ((code·scale + 15) >> 4) + base`.
//!
//! `.srm` files coming back from the monitor carry a second section after
//! the grid (`BA 46`, its offset at 0x30 of the header) that is not part of
//! the prescription; it is ignored here. Anything after the grid is harmless.
//!
//! Units: the file does not store them. Product 1 is the coarse-grain seed in
//! **seeds per 10 m** ("sem/10m"). Products 2 to 4 are in kg/ha: even where
//! Product 2 is fine grain on some machines, fine grain is also metered in
//! kg/ha, so the unit is the same either way. Product names are not in the
//! file either: the monitor channel name ("Product 2") is used, which tells
//! the user which meter the rate was for.
//!
//! What is lost: rates are the quantized integers the monitor reads (the
//! code is rounded up when writing, so they may be one or two units above the
//! original map's), polygons come from the cells (~3 m steps; the area
//! changes a little compared to the shapefile) and products with no rate at
//! all (all `FF` or all `00`, like Product 1 in fertilizer maps) are not
//! included.

use std::path::Path;

use super::raster::{self, RateGrid};
use super::{build_map, ImportProduct};
use crate::rx::read::RxMap;

const UNITS_PER_DEGREE: f64 = 36_000.0;
const LON_OFFSET: f64 = 6_480_000.0;
const LAT_OFFSET: f64 = 3_240_000.0;
const HEADER: usize = 512;
const CHANNELS: usize = 4;
const CELL_BYTES: usize = 8;
const NO_DATA: u8 = 0xFF;

pub fn read(path: &Path) -> Result<RxMap, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let name = path.file_stem().map(|s| s.to_string_lossy().trim().to_string()).filter(|s| !s.is_empty()).unwrap_or_else(|| "Field".into());
    read_bytes(&bytes, name)
}

/// Decodes an `.srm` already loaded in memory.
fn read_bytes(b: &[u8], name: String) -> Result<RxMap, String> {
    if b.len() < HEADER {
        return Err("the .srm is too short: it does not even hold the header".into());
    }
    if !matches!((b[0], b[1]), (0xB8, 0x43) | (0xB9, 0x45)) {
        return Err(format!("this does not look like a TIM .srm rate map (signature {:02X} {:02X})", b[0], b[1]));
    }
    let u24 = |o: usize| (b[o] as u32 | (b[o + 1] as u32) << 8 | (b[o + 2] as u32) << 16) as f64;
    let u16_ = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as usize;
    let (x0, y0) = (u24(0x02), u24(0x05));
    let cell = b[0x08] as f64;
    let (width, height) = (u16_(0x15), u16_(0x17));
    if cell == 0.0 || width == 0 || height == 0 || width % 8 != 0 || height % 8 != 0 {
        return Err(format!("the .srm header is not valid (cell {cell}, grid {width} × {height})"));
    }
    let len = HEADER + width * height * CELL_BYTES;
    if b.len() < len {
        return Err(format!("the .srm is truncated: the {width} × {height} cell grid needs {len} bytes and it has {}", b.len()));
    }
    let base: [u32; CHANNELS] = std::array::from_fn(|p| b[0x20 + p] as u32);
    let scale: [u32; CHANNELS] = std::array::from_fn(|p| b[0x24 + p] as u32);

    // Codes per cell, row 0 = north (as stored in the file).
    let mut codes = vec![[NO_DATA; CHANNELS]; width * height];
    let mut o = HEADER;
    for br in (0..height).step_by(8) {
        for bc in (0..width).step_by(8) {
            for r in br..br + 8 {
                for c in bc..bc + 8 {
                    codes[r * width + c].copy_from_slice(&b[o..o + CHANNELS]);
                    o += CELL_BYTES;
                }
            }
        }
    }

    // Products with some rate: those with at least one code between 1 and
    // 254 (all FF or all 00 = unused channel).
    let channels: Vec<usize> = (0..CHANNELS).filter(|&p| codes.iter().any(|k| k[p] != 0 && k[p] != NO_DATA)).collect();
    if channels.is_empty() {
        return Err("the .srm has no rate in any product".into());
    }
    let products: Vec<ImportProduct> = channels
        .iter()
        .map(|&p| ImportProduct { name: format!("Product {}", p + 1), unit: if p == 0 { "sem/10m" } else { "kg/ha" }.into() })
        .collect();

    // Rate grid with row 0 at the south.
    let n = channels.len();
    let mut rates = vec![None; width * height * n];
    let mut lost = 0usize;
    for f in 0..height {
        let r = height - 1 - f;
        for c in 0..width {
            let k = &codes[f * width + c];
            let target = &mut rates[(r * width + c) * n..(r * width + c + 1) * n];
            for (d, &p) in target.iter_mut().zip(&channels) {
                *d = decode(k[p], base[p], scale[p]);
            }
            // A cell inside only through an unused channel (00 there, FF in
            // the channels with rates) is left outside.
            if target.iter().all(Option::is_none) && k.iter().any(|&x| x != NO_DATA) {
                lost += 1;
            }
        }
    }
    let side = cell / UNITS_PER_DEGREE;
    let grid = RateGrid {
        west: x0 / UNITS_PER_DEGREE - LON_OFFSET / UNITS_PER_DEGREE,
        south: (y0 - cell * height as f64) / UNITS_PER_DEGREE - LAT_OFFSET / UNITS_PER_DEGREE,
        cell_lon: side,
        cell_lat: side,
        width,
        height,
        products: n,
        rates,
    };
    let zones = raster::zones(&grid);
    if zones.is_empty() {
        return Err("the .srm has no cell with a rate".into());
    }

    let mut warnings = Vec::new();
    if lost > 0 {
        warnings.push(format!(
            "The .srm has {lost} cells without a rate in the products used (only 0 in an empty product): they are left outside the field."
        ));
    }
    Ok(build_map(name, &products, zones, warnings))
}

/// The rate the monitor reads from a code: `FF` = no data, `00` = rate 0,
/// otherwise `((code·scale + 15) >> 4) + base`.
fn decode(code: u8, base: u32, scale: u32) -> Option<f64> {
    match code {
        NO_DATA => None,
        0 => Some(0.0),
        k => Some((((k as u32 * scale + 15) >> 4) + base) as f64),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rx::geom::{polygon_area_ha, polygon_contains, Polygon};
    use crate::rx::native::api::{NativeKind, NativeProduct, NativeRx, NativeZone};
    use crate::rx::read::{Attr, RxFeature};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Polygon {
        Polygon { outer: vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], holes: vec![] }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let unique = format!(
            "bonconverter-import-tim-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        );
        let d = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes with the native writer and reads the file back with `read`.
    fn round_trip(name: &str, prods: &[NativeProduct], zones: &[NativeZone], channel: &str) -> RxMap {
        let p = BTreeMap::from([("canal_insumos".to_string(), channel.to_string())]);
        let o = crate::rx::native::tim_srm::write(&NativeRx { name, products: prods, zones, params: &p }).unwrap();
        let dir = temp_dir(name);
        let path = dir.join(&o.files[0].rel_path);
        std::fs::write(&path, &o.files[0].bytes).unwrap();
        let m = read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        m
    }

    fn rate(f: &RxFeature, i: usize) -> Option<f64> {
        f.attrs[i].as_f64()
    }

    fn area(m: &RxMap) -> f64 {
        m.features.iter().flat_map(|f| &f.polygons).map(polygon_area_ha).sum()
    }

    /// Feature containing the point.
    fn at(m: &RxMap, p: (f64, f64)) -> Option<&RxFeature> {
        m.features.iter().find(|f| f.polygons.iter().any(|pol| polygon_contains(p, pol)))
    }

    #[test]
    fn round_trip_with_hole_and_two_products() {
        // North: 30 sem/10m + 100 kg/ha, with a hole; south: 40 + 120 and a
        // strip with 0 fertilizer.
        let north = Polygon {
            outer: vec![(-60.010, -34.005), (-60.000, -34.005), (-60.000, -34.000), (-60.010, -34.000)],
            holes: vec![vec![(-60.006, -34.004), (-60.004, -34.004), (-60.004, -34.002), (-60.006, -34.002)]],
        };
        let zones = vec![
            NativeZone { polygons: vec![north.clone()], rates: vec![Some(30.0), Some(100.0)] },
            NativeZone { polygons: vec![square(-60.010, -34.010, -60.003, -34.005)], rates: vec![Some(40.0), Some(120.0)] },
            NativeZone { polygons: vec![square(-60.003, -34.010, -60.000, -34.005)], rates: vec![Some(40.0), Some(0.0)] },
        ];
        let prods = vec![
            NativeProduct { name: "Corn".into(), unit: "sem/10m".into(), kind: NativeKind::Seed },
            NativeProduct { name: "MAP".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let m = round_trip("Field12", &prods, &zones, "2");
        assert_eq!(m.name, "Field12");
        assert_eq!(m.columns, ["Dosis Prescrita 1", "Dosis Prescrita 2", "Insumo 1", "Insumo 2", "Unidad 1", "Unidad 2"]);
        assert_eq!(m.features.len(), 3);
        let f = &m.features[0];
        assert_eq!(f.attrs[2], Attr::Text("Product 1".into()));
        assert_eq!(f.attrs[3], Attr::Text("Product 2".into()));
        assert_eq!(f.attrs[4], Attr::Text("sem/10m".into()));
        assert_eq!(f.attrs[5], Attr::Text("kg/ha".into()));

        // Rates per zone: what the monitor reads (base/scale for 30–40 and
        // 100–120 represent those exact rates).
        let n = at(&m, (-60.008, -34.001)).expect("north zone");
        assert_eq!((rate(n, 0), rate(n, 1)), (Some(30.0), Some(100.0)));
        let s = at(&m, (-60.008, -34.008)).expect("south zone");
        assert_eq!((rate(s, 0), rate(s, 1)), (Some(40.0), Some(120.0)));
        let e = at(&m, (-60.001, -34.008)).expect("strip without fertilizer");
        assert_eq!((rate(e, 0), rate(e, 1)), (Some(40.0), Some(0.0)));
        // The hole stays outside.
        assert!(at(&m, (-60.005, -34.003)).is_none());
        assert!(n.polygons.iter().any(|p| !p.holes.is_empty()));

        // Area: the field's minus the hole, with the tolerance of the 0.1″
        // cells along the edge.
        let expected: f64 = zones.iter().flat_map(|z| &z.polygons).map(polygon_area_ha).sum();
        let got = area(&m);
        assert!((got - expected).abs() / expected < 0.02, "area {got:.3} ha, expected {expected:.3} ha");
    }

    #[test]
    fn empty_product_is_not_included() {
        // Only fertilizer in channel 3: Products 1 and 2 are 0 inside the
        // field and must not show up.
        let zones = vec![
            NativeZone { polygons: vec![square(-60.01, -34.01, -60.005, -34.0)], rates: vec![Some(80.0)] },
            NativeZone { polygons: vec![square(-60.005, -34.01, -60.0, -34.0)], rates: vec![Some(110.0)] },
        ];
        let prods = vec![NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let m = round_trip("U", &prods, &zones, "3");
        assert_eq!(m.columns, ["Dosis Prescrita 1", "Insumo 1", "Unidad 1"]);
        assert_eq!(m.features[0].attrs[1], Attr::Text("Product 3".into()));
        assert_eq!(m.features[0].attrs[2], Attr::Text("kg/ha".into()));
        let mut d: Vec<f64> = m.features.iter().filter_map(|f| rate(f, 0)).collect();
        d.sort_by(f64::total_cmp);
        assert_eq!(d, [80.0, 110.0]);
        assert!(m.warnings.is_empty(), "{:?}", m.warnings);
        assert!((area(&m) - 0.01 * 0.01 * 111.32 * 111.32 * 34f64.to_radians().cos() * 100.0).abs() < 2.0);
    }

    #[test]
    fn doubled_cell_and_errors() {
        // 0.5° side: the cell grows to 1.6″.
        let zones = vec![NativeZone { polygons: vec![square(-60.5, -34.5, -60.0, -34.0)], rates: vec![Some(50.0)] }];
        let prods = vec![NativeProduct { name: "F".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let m = round_trip("G", &prods, &zones, "2");
        assert_eq!(m.features.len(), 1);
        assert_eq!(rate(&m.features[0], 0), Some(51.0)); // single rate: stored as d + 1
        let expected = polygon_area_ha(&zones[0].polygons[0]);
        assert!((area(&m) - expected).abs() / expected < 0.01);

        assert!(read_bytes(&[0u8; 100], "x".into()).unwrap_err().contains("too short"));
        let mut b = vec![0u8; 512];
        assert!(read_bytes(&b, "x".into()).unwrap_err().contains("signature"));
        b[0] = 0xB9;
        b[1] = 0x45;
        b[8] = 1;
        b[0x15] = 8;
        b[0x17] = 8;
        assert!(read_bytes(&b, "x".into()).unwrap_err().contains("truncated"));
        // An 8 × 8 grid entirely outside, with signature B9 45.
        b.extend(std::iter::repeat_n([0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 1, 1], 64).flatten());
        assert!(read_bytes(&b, "x".into()).unwrap_err().contains("in any product"));
        // One cell with a rate: read the same way with B9 45.
        b[0x21] = 79;
        b[0x25] = 2;
        b[512 + 1] = 0xF8;
        let m = read_bytes(&b, "x".into()).unwrap();
        assert_eq!(m.features.len(), 1);
        assert_eq!(rate(&m.features[0], 0), Some(110.0));
    }

    /// Every `.srm` under `BONCONVERTER_SAMPLES` (run with `-- --ignored`):
    /// it must read, have some area and plausible rates (seed in sem/10m,
    /// the rest in kg/ha).
    #[test]
    #[ignore]
    fn reads_sample_srm_files() {
        for p in super::super::sample_files("srm") {
            let m = read(&p).unwrap_or_else(|e| panic!("{e}"));
            let ha = area(&m);
            let n = m.columns.len() / 3;
            eprintln!("{} zones, {ha:.2} ha, columns {:?}", m.features.len(), m.columns);
            for f in &m.features {
                let d: Vec<String> = (0..n).map(|i| format!("{:?}", rate(f, i))).collect();
                let a: f64 = f.polygons.iter().map(polygon_area_ha).sum();
                eprintln!("    {} → {a:.2} ha in {} polygons", d.join(" / "), f.polygons.len());
            }
            for w in &m.warnings {
                eprintln!("    warning: {w}");
            }
            assert!(ha > 0.0);
            assert!(n >= 1);
            for f in &m.features {
                for i in 0..n {
                    let (Some(d), Attr::Text(unit)) = (rate(f, i), &f.attrs[2 * n + i]) else { continue };
                    let range = if unit == "sem/10m" { 0.0..=100.0 } else { 0.0..=500.0 };
                    assert!(range.contains(&d), "{d} {unit}");
                }
            }
        }
    }
}
