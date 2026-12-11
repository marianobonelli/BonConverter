//! ISOXML prescription (ISO 11783-10): the `TASKDATA` folder read by ISOBUS
//! terminals that don't open shapefiles (AGCO C3000 / MF Datatronic 5 /
//! Valtra SmartTouch, Case IH / New Holland AFS Pro 700 and IntelliView IV,
//! Kuhn CCI 800 / 1200, and in general any ISOBUS Task Controller: Müller,
//! Topcon, AFS Pro 1200...). It is the same structure that farm management
//! software such as Ag Leader SMS exports, written here without any external
//! runtime.
//!
//! Output: `TASKDATA/TASKDATA.XML` and, for grids, `TASKDATA/GRD00001.BIN`
//! (or optionally both inside `TASKDATA.zip`).
//!
//! One `TSK` (task, status "planned") per prescription, with:
//! - `CTR`/`FRM`/`PFD`: customer, farm and field (the field with its area
//!   and, when it can be built, its boundary as a type 1 `PLN`).
//! - `PDT`: one product per input.
//! - The rate, depending on the `tipo` parameter:
//!   - `grilla2` (default): type 2 `GRD`, one 32-bit integer per cell and per
//!     product in `GRD00001.BIN`, plus a `TZN` 1 that states which DDI and
//!     product each column of the binary holds.
//!   - `grilla1`: type 1 `GRD`, one byte per cell with the `TZN` code.
//!   - `vectorial`: one `TZN` per rate combination with its polygons
//!     (type 2 `PLN` = treatment zone).
//!
//! Units: rates arrive as the profile leaves them (seed in "sem/ha" and the
//! rest in "kg/ha" or "l/ha" is recommended) and are converted here to the
//! base unit of each ISO 11783-11 DDI:
//! - sem/ha → DDI 0x000B (Setpoint Count Per Area), 0.001 seeds/m²: ×0.1.
//! - kg/ha → DDI 0x0006 (Setpoint Mass Per Area), mg/m²: ×100.
//! - l/ha → DDI 0x0001 (Setpoint Volume Per Area), 0.01 mm³/m²: ×10 000.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;

use super::api::*;
use crate::rx::geom;

pub const PARAMS: &[Param] = &[
    Param {
        id: "tipo",
        label: "Map type",
        unit: "",
        default: "grilla2",
        choices: &[
            ("grilla2", "Type 2 grid (rate in each cell, like SMS)"),
            ("grilla1", "Type 1 grid (zone in each cell)"),
            ("vectorial", "Polygons (treatment zones)"),
        ],
        help: "The type 2 grid is read by every ISOBUS terminal and is what SMS exports. \
               Polygons keep the exact boundary, but some terminals don't accept them.",
    },
    Param {
        id: "celda",
        label: "Cell size",
        unit: "m",
        default: "10",
        choices: &[],
        help: "Grid only: side of each cell, between 2 and 50 m. With 10 m a 100 ha field \
               is about 10 000 cells; smaller cells follow the edges better but make bigger files.",
    },
    Param {
        id: "version",
        label: "ISOXML version",
        unit: "",
        default: "3",
        choices: &[("3", "Version 3 (most compatible)"), ("4", "Version 4")],
        help: "Every terminal reads version 3. If the terminal rejects the file, try the other one.",
    },
    Param {
        id: "sin_gps",
        label: "Rate if GPS is lost",
        unit: "",
        default: "terminal",
        choices: &[
            ("terminal", "The one set on the terminal"),
            ("promedio", "The field average"),
            ("cero", "Zero (stop applying)"),
        ],
        help: "What the machine applies while it has no position.",
    },
    Param {
        id: "cliente",
        label: "Customer",
        unit: "",
        default: "Cliente",
        choices: &[],
        help: "Customer name the terminal groups tasks under.",
    },
    Param {
        id: "campo",
        label: "Farm",
        unit: "",
        default: "Campo",
        choices: &[],
        help: "Name of the farm the field belongs to.",
    },
    Param {
        id: "zip",
        label: "Compress as ZIP",
        unit: "",
        default: "no",
        choices: &[("no", "No: TASKDATA folder"), ("si", "Yes: TASKDATA.zip (required by Valtra SmartTouch)")],
        help: "Some terminals (Valtra SmartTouch) require the TASKDATA folder compressed.",
    },
];

/// Code of the default treatment zone (the one that describes the columns of
/// the type 2 grid).
const TZN_DEFAULT: u8 = 1;
/// "Loss of GPS" zone code.
const TZN_NO_GPS: u8 = 253;
/// Rate zones go from 1 to 252 (253 and 254 are kept for "loss of GPS" and
/// "outside field").
const MAX_TZN: usize = 252;
/// Maximum length of names (designators) in ISO 11783-10.
const MAX_DESIGNATOR: usize = 32;
/// Metres per degree of latitude on the `geom` sphere (radius 6 378 137 m).
const M_PER_DEG: f64 = 6_378_137.0 * std::f64::consts::PI / 180.0;
/// Cell limit: no terminal loads a bigger grid.
const MAX_CELLS: usize = 4_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MapKind {
    Grid1,
    Grid2,
    Vector,
}

/// Treatment zone: code, name and integer rates per product.
type Tzn = (u8, String, Vec<i32>);

/// How a product goes into the XML: DDI and factor from the profile unit to
/// the DDI's integer unit.
#[derive(Clone, Debug)]
struct Prod {
    name: String,
    ddi: u16,
    factor: f64,
}

pub fn write(rx: &NativeRx) -> Result<NativeOutput, String> {
    let mut warnings = Vec::new();

    let kind = match param_str(rx, "tipo", "grilla2").as_str() {
        "grilla2" => MapKind::Grid2,
        "grilla1" => MapKind::Grid1,
        "vectorial" => MapKind::Vector,
        other => return Err(format!("unknown map type: \"{other}\"")),
    };
    let version = match param_str(rx, "version", "3").as_str() {
        "3" => 3,
        "4" => 4,
        other => return Err(format!("unknown ISOXML version: \"{other}\" (must be 3 or 4)")),
    };
    let no_gps = param_str(rx, "sin_gps", "terminal");
    if !matches!(no_gps.as_str(), "terminal" | "promedio" | "cero") {
        return Err(format!("unknown option for \"sin_gps\": \"{no_gps}\""));
    }
    let zip = matches!(param_str(rx, "zip", "no").as_str(), "si" | "sí");

    if rx.products.is_empty() {
        return Err("the prescription has no products".into());
    }
    if rx.zones.is_empty() {
        return Err("the prescription has no zones".into());
    }
    let prods = products(rx.products)?;

    // Integer rates in each DDI's unit, per zone and product.
    let mut negatives = false;
    let raw: Vec<Vec<i32>> = rx
        .zones
        .iter()
        .map(|z| {
            prods
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let v = z.rates.get(i).copied().flatten().unwrap_or(0.0);
                    if v < 0.0 {
                        negatives = true;
                    }
                    to_raw(v, p.factor)
                })
                .collect()
        })
        .collect();
    if negatives {
        warnings.push("There were negative rates: they were written as 0.".into());
    }
    let no_rate = rx.zones.iter().filter(|z| z.rates.iter().all(Option::is_none)).count();
    if no_rate > 0 {
        warnings.push(format!("{no_rate} zone(s) without a rate: written as 0."));
    }

    let zone_area: Vec<f64> =
        rx.zones.iter().map(|z| z.polygons.iter().map(geom::polygon_area_ha).sum::<f64>() * 10_000.0).collect();
    let total_m2: f64 = zone_area.iter().sum();

    // Field boundary: the union of the zones.
    let outline = boundary(rx.zones, total_m2);
    if outline.is_none() {
        warnings.push(
            "The field boundary could not be built: the field is written without one (the terminal uses its own)."
                .into(),
        );
    }

    let mut files = Vec::new();
    let mut x = Xml::new();
    x.raw("<?xml version=\"1.0\" encoding=\"UTF-8\"?>");
    x.open(
        "ISO11783_TaskData",
        &[
            ("VersionMajor", version.to_string()),
            ("VersionMinor", if version == 3 { "3" } else { "2" }.to_string()),
            ("ManagementSoftwareManufacturer", "BonConverter".to_string()),
            ("ManagementSoftwareVersion", env!("CARGO_PKG_VERSION").to_string()),
            ("DataTransferOrigin", "1".to_string()),
        ],
    );
    x.empty("CTR", &[("A", "CTR1".into()), ("B", designator(&param_str(rx, "cliente", "Cliente"), "Cliente"))]);
    x.empty(
        "FRM",
        &[("A", "FRM1".into()), ("B", designator(&param_str(rx, "campo", "Campo"), "Campo")), ("I", "CTR1".into())],
    );
    for (i, p) in prods.iter().enumerate() {
        let mut attrs = vec![("A", format!("PDT{}", i + 1)), ("B", designator(&p.name, "Producto"))];
        if version >= 4 {
            // F = product type: 1 = single product (not a mixture).
            attrs.push(("F", "1".into()));
        }
        x.empty("PDT", &attrs);
    }

    let field_name = designator(rx.name, "Lote");
    let pfd_attrs = vec![
        ("A", "PFD1".to_string()),
        ("C", field_name.clone()),
        ("D", format!("{}", total_m2.round() as u64)),
        ("E", "CTR1".to_string()),
        ("F", "FRM1".to_string()),
    ];
    match &outline {
        Some(polys) if !polys.is_empty() => {
            x.open("PFD", &pfd_attrs);
            for p in polys {
                write_pln(&mut x, 1, p);
            }
            x.close("PFD");
        }
        _ => x.empty("PFD", &pfd_attrs),
    }

    // "Loss of GPS" zone (optional).
    let gps_rates: Option<Vec<i32>> = match no_gps.as_str() {
        "promedio" => Some(
            (0..prods.len())
                .map(|i| {
                    let (mut s, mut a) = (0.0, 0.0);
                    for (z, zone) in rx.zones.iter().enumerate() {
                        if let Some(v) = zone.rates.get(i).copied().flatten() {
                            s += v * zone_area[z];
                            a += zone_area[z];
                        }
                    }
                    to_raw(if a > 0.0 { s / a } else { 0.0 }, prods[i].factor)
                })
                .collect(),
        ),
        "cero" => Some(vec![0; prods.len()]),
        _ => None,
    };

    let mut tsk = vec![
        ("A", "TSK1".to_string()),
        ("B", field_name.clone()),
        ("C", "CTR1".to_string()),
        ("D", "FRM1".to_string()),
        ("E", "PFD1".to_string()),
        // G = task status: 1 = planned.
        ("G", "1".to_string()),
    ];
    if kind == MapKind::Grid2 {
        tsk.push(("H", TZN_DEFAULT.to_string()));
    }
    if gps_rates.is_some() {
        tsk.push(("I", TZN_NO_GPS.to_string()));
    }
    x.open("TSK", &tsk);

    match kind {
        MapKind::Grid2 | MapKind::Grid1 => {
            let cell = param_f64(rx, "celda")?;
            if !(2.0..=50.0).contains(&cell) {
                return Err(format!("the cell size must be between 2 and 50 m (got {cell})"));
            }
            let grid = rasterize(rx.zones, cell)?;
            let covered = grid.cells.iter().filter(|c| c.is_some()).count();
            let covered_m2 = covered as f64 * cell * cell;

            let (bin, tzns, grid_type, tzn_ref): (Vec<u8>, Vec<Tzn>, u8, Option<u8>) = if kind == MapKind::Grid2 {
                let mut bin = Vec::with_capacity(grid.cells.len() * prods.len() * 4);
                let zeros = vec![0; prods.len()];
                for c in &grid.cells {
                    for v in c.map(|z| &raw[z]).unwrap_or(&zeros) {
                        bin.extend_from_slice(&v.to_le_bytes());
                    }
                }
                (bin, vec![(TZN_DEFAULT, "Por defecto".into(), vec![0; prods.len()])], 2, Some(TZN_DEFAULT))
            } else {
                // One code per rate combination, in zone order; empty cells
                // go to a zone with rate 0.
                let mut combos: Vec<Vec<i32>> = Vec::new();
                let mut code_of_zone = Vec::with_capacity(raw.len());
                for r in &raw {
                    let k = combos.iter().position(|c| c == r).unwrap_or_else(|| {
                        combos.push(r.clone());
                        combos.len() - 1
                    });
                    code_of_zone.push(k);
                }
                let mut zero_code = None;
                if grid.cells.iter().any(Option::is_none) {
                    let zero = vec![0; prods.len()];
                    zero_code = Some(combos.iter().position(|c| *c == zero).unwrap_or_else(|| {
                        combos.push(zero);
                        combos.len() - 1
                    }));
                }
                if combos.len() > MAX_TZN {
                    return Err(format!(
                        "the type 1 grid allows up to {MAX_TZN} rate combinations and there are {}: use the type 2 grid",
                        combos.len()
                    ));
                }
                let bin: Vec<u8> = grid
                    .cells
                    .iter()
                    .map(|c| match c {
                        Some(z) => code_of_zone[*z] as u8 + 1,
                        None => zero_code.unwrap_or(0) as u8 + 1,
                    })
                    .collect();
                let tzns = combos
                    .into_iter()
                    .enumerate()
                    .map(|(k, r)| {
                        let name = if Some(k) == zero_code && r.iter().all(|v| *v == 0) {
                            "Sin dosis".to_string()
                        } else {
                            format!("Zona {}", k + 1)
                        };
                        (k as u8 + 1, name, r)
                    })
                    .collect();
                (bin, tzns, 1, None)
            };

            for (code, name, rates) in &tzns {
                write_tzn(&mut x, *code, name, &prods, rates, &[]);
            }
            if let Some(g) = &gps_rates {
                write_tzn(&mut x, TZN_NO_GPS, "Sin GPS", &prods, g, &[]);
            }
            let mut grd = vec![
                ("A", fmt9(grid.min_n)),
                ("B", fmt9(grid.min_e)),
                ("C", fmt9(grid.cell_n)),
                ("D", fmt9(grid.cell_e)),
                ("E", grid.cols.to_string()),
                ("F", grid.rows.to_string()),
                ("G", "GRD00001".to_string()),
                ("H", bin.len().to_string()),
                ("I", grid_type.to_string()),
            ];
            if let Some(t) = tzn_ref {
                grd.push(("J", t.to_string()));
            }
            x.empty("GRD", &grd);
            files.push(("TASKDATA/GRD00001.BIN".to_string(), bin));

            warnings.push(format!(
                "Type {grid_type} grid of {} × {} cells of {cell} m ({} KB).",
                grid.cols,
                grid.rows,
                files[0].1.len().div_ceil(1024)
            ));
            if total_m2 > 0.0 && ((covered_m2 - total_m2) / total_m2).abs() > 0.05 {
                warnings.push(format!(
                    "The grid covers {:.1} ha and the zones add up to {:.1} ha: consider a smaller cell.",
                    covered_m2 / 10_000.0,
                    total_m2 / 10_000.0
                ));
            }
        }
        MapKind::Vector => {
            // One TZN per rate combination with all its polygons.
            let mut combos: Vec<(Vec<i32>, Vec<&Polygon>)> = Vec::new();
            for (z, zone) in rx.zones.iter().enumerate() {
                match combos.iter_mut().find(|(r, _)| *r == raw[z]) {
                    Some((_, polys)) => polys.extend(zone.polygons.iter()),
                    None => combos.push((raw[z].clone(), zone.polygons.iter().collect())),
                }
            }
            if combos.len() > MAX_TZN {
                return Err(format!(
                    "ISOXML allows up to {MAX_TZN} treatment zones and there are {} rate combinations: use a grid",
                    combos.len()
                ));
            }
            for (k, (rates, polys)) in combos.iter().enumerate() {
                write_tzn(&mut x, k as u8 + 1, &format!("Zona {}", k + 1), &prods, rates, polys);
            }
            if let Some(g) = &gps_rates {
                write_tzn(&mut x, TZN_NO_GPS, "Sin GPS", &prods, g, &[]);
            }
        }
    }
    x.close("TSK");
    x.close("ISO11783_TaskData");
    files.insert(0, ("TASKDATA/TASKDATA.XML".to_string(), x.into_bytes()));

    let files = if zip {
        vec![OutFile { rel_path: "TASKDATA.zip".into(), bytes: make_zip(&files)? }]
    } else {
        files.into_iter().map(|(rel_path, bytes)| OutFile { rel_path, bytes }).collect()
    };
    Ok(NativeOutput { files, warnings })
}

fn param_str(rx: &NativeRx, id: &str, default: &str) -> String {
    let v = rx.params.get(id).map(|s| s.trim().to_lowercase()).unwrap_or_default();
    if v.is_empty() {
        default.to_string()
    } else if matches!(id, "cliente" | "campo") {
        // Free text: keep the case.
        rx.params[id].trim().to_string()
    } else {
        v
    }
}

/// DDI and factor of each product according to its unit.
fn products(products: &[NativeProduct]) -> Result<Vec<Prod>, String> {
    let mut out: Vec<Prod> = Vec::new();
    for p in products {
        let u: String = p.unit.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
        let (ddi, factor) = match u.as_str() {
            // 0.001 seeds/m² = 0.1 seeds/ha.
            "sem/ha" | "semillas/ha" | "seeds/ha" | "pl/ha" | "plantas/ha" => (0x000B, 0.1),
            "milessem/ha" | "milsem/ha" | "ksem/ha" | "ksds/ha" | "milessemillas/ha" => (0x000B, 100.0),
            "sem/m2" | "sem/m²" | "semillas/m2" | "semillas/m²" => (0x000B, 1000.0),
            // mg/m²: 1 kg/ha = 100 mg/m².
            "kg/ha" => (0x0006, 100.0),
            "g/ha" => (0x0006, 0.1),
            // 0.01 mm³/m²: 1 l/ha = 100 mm³/m² = 10 000 units.
            "l/ha" | "lt/ha" | "litros/ha" => (0x0001, 10_000.0),
            "sem/m" | "sem/10m" | "semillas/m" => {
                return Err(format!(
                    "ISOXML stores seed per area and \"{}\" comes in \"{}\": the profile must convert it to sem/ha",
                    p.name, p.unit
                ))
            }
            _ => {
                return Err(format!(
                    "unit \"{}\" of \"{}\" is not supported in ISOXML (sem/ha, kg/ha or l/ha)",
                    p.unit, p.name
                ))
            }
        };
        let base = p.name.trim();
        let base = if base.is_empty() || base.eq_ignore_ascii_case("-No asignado-") {
            match p.kind {
                NativeKind::Seed => "Semilla",
                NativeKind::Other => "Fertilizante",
            }
        } else {
            base
        };
        let mut name = base.to_string();
        let mut n = 2;
        while out.iter().any(|o| o.name == name) {
            name = format!("{base} {n}");
            n += 1;
        }
        out.push(Prod { name, ddi, factor });
    }
    Ok(out)
}

fn to_raw(v: f64, factor: f64) -> i32 {
    let r = (v * factor).round();
    if r.is_nan() || r <= 0.0 {
        0
    } else if r >= i32::MAX as f64 {
        i32::MAX
    } else {
        r as i32
    }
}

/// Value for a text attribute: no control characters and up to 32 characters.
fn designator(s: &str, default: &str) -> String {
    let t: String =
        s.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(MAX_DESIGNATOR).collect();
    if t.trim().is_empty() {
        default.to_string()
    } else {
        t.trim_end().to_string()
    }
}

/// Coordinate or size in degrees with 9 decimals (what the standard allows).
fn fmt9(v: f64) -> String {
    let s = format!("{v:.9}");
    if s == "-0.000000000" {
        "0.000000000".into()
    } else {
        s
    }
}

fn write_tzn(x: &mut Xml, code: u8, name: &str, prods: &[Prod], rates: &[i32], polys: &[&Polygon]) {
    x.open("TZN", &[("A", code.to_string()), ("B", designator(name, "Zona"))]);
    for (i, p) in prods.iter().enumerate() {
        x.empty("PDV", &[("A", format!("{:04X}", p.ddi)), ("B", rates[i].to_string()), ("C", format!("PDT{}", i + 1))]);
    }
    for p in polys {
        write_pln(x, 2, p);
    }
    x.close("TZN");
}

/// A polygon (`PLN`) with its exterior ring (type 1 `LSG`) and its holes
/// (type 2 `LSG`). Rings are closed, the exterior counter-clockwise and the
/// holes clockwise.
fn write_pln(x: &mut Xml, pln_type: u8, p: &Polygon) {
    if p.outer.len() < 3 {
        return;
    }
    x.open("PLN", &[("A", pln_type.to_string())]);
    write_lsg(x, 1, &oriented(&p.outer, true));
    for h in &p.holes {
        if h.len() >= 3 {
            write_lsg(x, 2, &oriented(h, false));
        }
    }
    x.close("PLN");
}

fn write_lsg(x: &mut Xml, lsg_type: u8, ring: &[(f64, f64)]) {
    x.open("LSG", &[("A", lsg_type.to_string())]);
    for &(lon, lat) in ring {
        // PNT type 2 = "other" (ordinary boundary point).
        x.empty("PNT", &[("A", "2".into()), ("C", fmt9(lat)), ("D", fmt9(lon))]);
    }
    x.close("LSG");
}

/// Signed area in degrees² (positive = counter-clockwise).
fn signed_area(r: &[(f64, f64)]) -> f64 {
    let n = r.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..n {
        let (x1, y1) = r[i];
        let (x2, y2) = r[(i + 1) % n];
        s += x1 * y2 - x2 * y1;
    }
    s / 2.0
}

fn oriented(r: &[(f64, f64)], ccw: bool) -> Ring {
    let mut c = geom::closed(r);
    if (signed_area(&c) > 0.0) != ccw {
        c.reverse();
    }
    c
}

/// Field boundary as the union of the zones: in zone maps the edges shared by
/// two zones have the same vertices, so it is enough to cancel each edge
/// against its opposite and chain what is left. If the result doesn't match
/// the zones' area (edges that don't coincide exactly), no boundary is
/// written.
fn boundary(zones: &[NativeZone], total_m2: f64) -> Option<Vec<Polygon>> {
    type P = (i64, i64);
    let q = |p: (f64, f64)| -> P { ((p.0 * 1e9).round() as i64, (p.1 * 1e9).round() as i64) };
    let mut edges: HashMap<(P, P), i32> = HashMap::new();
    let mut add_ring = |ring: &Ring, ccw: bool| {
        let r = oriented(ring, ccw);
        for w in r.windows(2) {
            let (a, b) = (q(w[0]), q(w[1]));
            if a == b {
                continue;
            }
            match edges.get_mut(&(b, a)) {
                Some(n) if *n > 0 => *n -= 1,
                _ => *edges.entry((a, b)).or_insert(0) += 1,
            }
        }
    };
    for z in zones {
        for p in &z.polygons {
            if p.outer.len() < 3 {
                continue;
            }
            add_ring(&p.outer, true);
            for h in &p.holes {
                if h.len() >= 3 {
                    add_ring(h, false);
                }
            }
        }
    }
    let mut next: BTreeMap<P, Vec<P>> = BTreeMap::new();
    let mut remaining = 0usize;
    for (&(a, b), &n) in &edges {
        for _ in 0..n.max(0) {
            next.entry(a).or_default().push(b);
            remaining += 1;
        }
    }
    if remaining == 0 || remaining > 200_000 {
        return None;
    }
    let mut rings: Vec<Ring> = Vec::new();
    while let Some((&start, _)) = next.iter().find(|(_, v)| !v.is_empty()) {
        let mut ring = vec![start];
        let mut cur = start;
        loop {
            let nb = next.get_mut(&cur).and_then(|v| v.pop())?;
            if nb == start {
                break;
            }
            ring.push(nb);
            cur = nb;
            if ring.len() > remaining + 1 {
                return None;
            }
        }
        if ring.len() >= 3 {
            rings.push(ring.iter().map(|&(x, y)| (x as f64 / 1e9, y as f64 / 1e9)).collect());
        }
    }
    let polys = geom::rings_to_polygons(rings.into_iter().map(|r| geom::closed(&r)).collect());
    let area: f64 = polys.iter().map(geom::polygon_area_ha).sum::<f64>() * 10_000.0;
    if polys.is_empty() || total_m2 <= 0.0 || ((area - total_m2) / total_m2).abs() > 0.005 || polys.len() > 100 {
        return None;
    }
    Some(polys)
}

struct Grid {
    min_n: f64,
    min_e: f64,
    cell_n: f64,
    cell_e: f64,
    rows: usize,
    cols: usize,
    /// Row 0 = the southernmost; each row from west to east. `Some(z)` = index
    /// of the zone that covers the cell.
    cells: Vec<Option<usize>>,
}

fn round9(v: f64) -> f64 {
    (v * 1e9).round() / 1e9
}

/// Converts the zones to a grid in degrees (WGS84) with cells of `cell`
/// metres per side. Each cell is sampled at 3 × 3 points: the zone at the
/// centre wins and, if the centre falls outside, the zone with the most
/// samples (so edge cells that touch the field don't end up at zero).
fn rasterize(zones: &[NativeZone], cell: f64) -> Result<Grid, String> {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for z in zones {
        for p in &z.polygons {
            for &(x, y) in &p.outer {
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
            }
        }
    }
    if !(min_x.is_finite() && max_x > min_x && max_y > min_y) {
        return Err("the zones have no valid polygons".into());
    }
    let lat0 = ((min_y + max_y) / 2.0).to_radians();
    let cell_n = round9(cell / M_PER_DEG);
    let cell_e = round9(cell / (M_PER_DEG * lat0.cos()));
    let min_n = (min_y * 1e9).floor() / 1e9;
    let min_e = (min_x * 1e9).floor() / 1e9;
    let rows = (((max_y - min_n) / cell_n).ceil() as usize).max(1);
    let cols = (((max_x - min_e) / cell_e).ceil() as usize).max(1);
    if rows.saturating_mul(cols) > MAX_CELLS {
        return Err(format!("the grid would have {} cells: use a bigger cell", rows.saturating_mul(cols)));
    }

    // Edges of each polygon (exterior + holes: even-odd rule).
    struct Part {
        zone: usize,
        edges: Vec<((f64, f64), (f64, f64))>,
        min_y: f64,
        max_y: f64,
    }
    let mut parts = Vec::new();
    for (zi, z) in zones.iter().enumerate() {
        for p in &z.polygons {
            if p.outer.len() < 3 {
                continue;
            }
            let mut edges = Vec::new();
            let (mut lo, mut hi) = (f64::MAX, f64::MIN);
            for r in std::iter::once(&p.outer).chain(p.holes.iter()) {
                let r = geom::closed(r);
                for w in r.windows(2) {
                    edges.push((w[0], w[1]));
                    lo = lo.min(w[0].1);
                    hi = hi.max(w[0].1);
                }
            }
            parts.push(Part { zone: zi, edges, min_y: lo, max_y: hi });
        }
    }

    const SUB: [f64; 3] = [1.0 / 6.0, 0.5, 5.0 / 6.0];
    let mut cells = vec![None; rows * cols];
    let mut samples: Vec<[u32; 9]> = vec![[0; 9]; cols];
    let mut xs: Vec<f64> = Vec::new();
    for row in 0..rows {
        for s in samples.iter_mut() {
            *s = [0; 9];
        }
        for (si, sy) in SUB.iter().enumerate() {
            let y = min_n + (row as f64 + sy) * cell_n;
            for part in &parts {
                if y < part.min_y || y > part.max_y {
                    continue;
                }
                xs.clear();
                for &((x1, y1), (x2, y2)) in &part.edges {
                    if (y1 > y) != (y2 > y) {
                        xs.push(x1 + (y - y1) * (x2 - x1) / (y2 - y1));
                    }
                }
                xs.sort_by(f64::total_cmp);
                for &[a, b] in xs.as_chunks::<2>().0 {
                    for (sj, sx) in SUB.iter().enumerate() {
                        // Columns whose sample point x = min_e + (c + sx)·cell_e falls in [a, b).
                        let c0 = ((a - min_e) / cell_e - sx).ceil().max(0.0) as usize;
                        let c1 = ((b - min_e) / cell_e - sx).ceil().max(0.0) as usize;
                        for s in samples.iter_mut().take(c1.min(cols)).skip(c0) {
                            let slot = &mut s[si * 3 + sj];
                            if *slot == 0 {
                                *slot = part.zone as u32 + 1;
                            }
                        }
                    }
                }
            }
        }
        for (c, s) in samples.iter().enumerate() {
            let zone = if s[4] != 0 {
                Some(s[4])
            } else {
                // The most frequent among the samples (tie: the first one).
                let mut best: Option<(u32, usize)> = None;
                for &v in s.iter().filter(|v| **v != 0) {
                    let n = s.iter().filter(|w| **w == v).count();
                    if best.is_none_or(|(_, bn)| n > bn) {
                        best = Some((v, n));
                    }
                }
                best.map(|(v, _)| v)
            };
            cells[row * cols + c] = zone.map(|v| v as usize - 1);
        }
    }
    Ok(Grid { min_n, min_e, cell_n, cell_e, rows, cols, cells })
}

fn make_zip(files: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    use std::io::Write;
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (path, bytes) in files {
        w.start_file(path.as_str(), opts).map_err(|e| format!("could not build the ZIP: {e}"))?;
        w.write_all(bytes).map_err(|e| format!("could not build the ZIP: {e}"))?;
    }
    let cursor = w.finish().map_err(|e| format!("could not build the ZIP: {e}"))?;
    Ok(cursor.into_inner())
}

/// Minimal XML writer: elements with attributes, indented with two spaces and
/// CRLF line endings (as Windows tools write it).
struct Xml {
    out: String,
    depth: usize,
}

impl Xml {
    fn new() -> Xml {
        Xml { out: String::with_capacity(1 << 16), depth: 0 }
    }

    fn raw(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push_str("\r\n");
    }

    fn tag(&mut self, name: &str, attrs: &[(&str, String)], end: &str) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push('<');
        self.out.push_str(name);
        for (k, v) in attrs {
            let _ = write!(self.out, " {k}=\"{}\"", escape(v));
        }
        self.out.push_str(end);
        self.out.push_str("\r\n");
    }

    fn open(&mut self, name: &str, attrs: &[(&str, String)]) {
        self.tag(name, attrs, ">");
        self.depth += 1;
    }

    fn empty(&mut self, name: &str, attrs: &[(&str, String)]) {
        self.tag(name, attrs, " />");
    }

    fn close(&mut self, name: &str) {
        self.depth -= 1;
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        let _ = write!(self.out, "</{name}>\r\n");
    }

    fn into_bytes(self) -> Vec<u8> {
        self.out.into_bytes()
    }
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            _ => o.push(c),
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn params(p: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut m: BTreeMap<String, String> =
            PARAMS.iter().map(|p| (p.id.to_string(), p.default.to_string())).collect();
        for (k, v) in p {
            m.insert(k.to_string(), v.to_string());
        }
        m
    }

    fn square(x0: f64, y0: f64, side: f64) -> Ring {
        vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side), (x0, y0)]
    }

    /// Two adjacent squares of ~110 m per side, at 38° S.
    fn two_zones() -> (Vec<NativeProduct>, Vec<NativeZone>) {
        let s = 0.001;
        let products = vec![
            NativeProduct { name: "-No asignado-".into(), unit: "sem/ha".into(), kind: NativeKind::Seed },
            NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let zones = vec![
            NativeZone {
                polygons: vec![Polygon { outer: square(-58.0, -38.0, s), holes: vec![] }],
                rates: vec![Some(60000.0), Some(120.0)],
            },
            NativeZone {
                polygons: vec![Polygon { outer: square(-58.0 + s, -38.0, s), holes: vec![] }],
                rates: vec![Some(80000.0), None],
            },
        ];
        (products, zones)
    }

    fn file<'a>(out: &'a NativeOutput, path: &str) -> &'a [u8] {
        &out.files.iter().find(|f| f.rel_path == path).unwrap_or_else(|| panic!("missing {path}")).bytes
    }

    fn xml(out: &NativeOutput) -> String {
        String::from_utf8(file(out, "TASKDATA/TASKDATA.XML").to_vec()).unwrap()
    }

    /// Value of an attribute of the first `<tag ...` element found.
    fn attr(xml: &str, tag: &str, a: &str) -> Option<String> {
        let i = xml.find(&format!("<{tag} "))?;
        let el = &xml[i..i + xml[i..].find('>')?];
        let j = el.find(&format!(" {a}=\""))? + a.len() + 3;
        Some(el[j..j + el[j..].find('"')?].to_string())
    }

    #[test]
    fn grid2_rate_per_cell() {
        let (products, zones) = two_zones();
        let p = params(&[]);
        let rx = NativeRx { name: "Lote & 1", products: &products, zones: &zones, params: &p };
        let out = write(&rx).unwrap();
        let x = xml(&out);
        assert!(x.starts_with(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<ISO11783_TaskData VersionMajor=\"3\" VersionMinor=\"3\""
        ));
        assert!(x.contains("<PDT A=\"PDT1\" B=\"Semilla\" />"));
        assert!(x.contains("<PDT A=\"PDT2\" B=\"Urea\" />"));
        assert!(x.contains("C=\"Lote &amp; 1\""));
        assert_eq!(attr(&x, "TSK", "H").as_deref(), Some("1"));
        assert_eq!(attr(&x, "TSK", "I"), None);
        assert!(x.contains("<PDV A=\"000B\" B=\"0\" C=\"PDT1\" />"));
        assert!(x.contains("<PDV A=\"0006\" B=\"0\" C=\"PDT2\" />"));
        assert_eq!(attr(&x, "GRD", "I").as_deref(), Some("2"));
        assert_eq!(attr(&x, "GRD", "J").as_deref(), Some("1"));
        // The boundary is the union: a single 4-sided rectangle (+ closing point).
        let pfd = &x[x.find("<PFD").unwrap()..x.find("</PFD>").unwrap()];
        assert_eq!(pfd.matches("<PLN A=\"1\">").count(), 1);
        assert!(pfd.matches("<PNT").count() >= 5);

        let cols: usize = attr(&x, "GRD", "E").unwrap().parse().unwrap();
        let rows: usize = attr(&x, "GRD", "F").unwrap().parse().unwrap();
        let bin = file(&out, "TASKDATA/GRD00001.BIN");
        assert_eq!(bin.len(), cols * rows * 2 * 4);
        assert_eq!(attr(&x, "GRD", "H").unwrap(), bin.len().to_string());
        let at = |r: usize, c: usize, k: usize| {
            let o = ((r * cols + c) * 2 + k) * 4;
            i32::from_le_bytes(bin[o..o + 4].try_into().unwrap())
        };
        // Middle cell of the west zone and of the east zone.
        let r = rows / 2;
        assert_eq!((at(r, cols / 4, 0), at(r, cols / 4, 1)), (6000, 12000));
        assert_eq!((at(r, 3 * cols / 4, 0), at(r, 3 * cols / 4, 1)), (8000, 0));
        // 10 m cells: 0.002° of longitude at 38° S is ~175 m and 0.001° of latitude ~111 m.
        assert!((17..=19).contains(&cols) && (11..=13).contains(&rows), "{cols}×{rows}");
    }

    #[test]
    fn grid1_and_vector() {
        let (products, zones) = two_zones();
        let p = params(&[("tipo", "grilla1"), ("version", "4"), ("sin_gps", "promedio")]);
        let rx = NativeRx { name: "L1", products: &products, zones: &zones, params: &p };
        let out = write(&rx).unwrap();
        let x = xml(&out);
        assert!(x.contains("VersionMajor=\"4\" VersionMinor=\"2\""));
        assert!(x.contains("<PDT A=\"PDT1\" B=\"Semilla\" F=\"1\" />"));
        assert_eq!(attr(&x, "GRD", "I").as_deref(), Some("1"));
        assert_eq!(attr(&x, "GRD", "J"), None);
        assert_eq!(attr(&x, "TSK", "I").as_deref(), Some("253"));
        // Area-weighted average (both zones are almost the same size).
        assert!(x.contains("<TZN A=\"253\" B=\"Sin GPS\">\r\n      <PDV A=\"000B\" B=\"7000\""));
        let bin = file(&out, "TASKDATA/GRD00001.BIN");
        let cols: usize = attr(&x, "GRD", "E").unwrap().parse().unwrap();
        let rows: usize = attr(&x, "GRD", "F").unwrap().parse().unwrap();
        assert_eq!(bin.len(), cols * rows);
        assert!(bin.iter().all(|b| (1..=3).contains(b)));

        let p = params(&[("tipo", "vectorial")]);
        let rx = NativeRx { name: "L1", products: &products, zones: &zones, params: &p };
        let out = write(&rx).unwrap();
        assert_eq!(out.files.len(), 1);
        let x = xml(&out);
        assert_eq!(x.matches("<TZN ").count(), 2);
        assert_eq!(x.matches("<PLN A=\"2\">").count(), 2);
        assert!(x.contains("<PDV A=\"000B\" B=\"8000\" C=\"PDT1\" />"));
        assert!(!x.contains("<GRD"));
    }

    #[test]
    fn units_and_zip() {
        let (mut products, zones) = two_zones();
        products[1].unit = "l/ha".into();
        products[0].unit = "miles sem/ha".into();
        let zones: Vec<NativeZone> = zones
            .into_iter()
            .map(|mut z| {
                z.rates[0] = z.rates[0].map(|v| v / 1000.0);
                z
            })
            .collect();
        let p = params(&[("tipo", "vectorial"), ("zip", "si")]);
        let rx = NativeRx { name: "L1", products: &products, zones: &zones, params: &p };
        let out = write(&rx).unwrap();
        assert_eq!(out.files.len(), 1);
        assert_eq!(out.files[0].rel_path, "TASKDATA.zip");
        let mut z = zip::ZipArchive::new(std::io::Cursor::new(out.files[0].bytes.clone())).unwrap();
        let mut s = String::new();
        std::io::Read::read_to_string(&mut z.by_name("TASKDATA/TASKDATA.XML").unwrap(), &mut s).unwrap();
        assert!(s.contains("<PDV A=\"000B\" B=\"6000\" C=\"PDT1\" />"));
        assert!(s.contains("<PDV A=\"0001\" B=\"1200000\" C=\"PDT2\" />"));

        products[0].unit = "sem/m".into();
        let rx = NativeRx { name: "L1", products: &products, zones: &zones, params: &p };
        assert!(write(&rx).unwrap_err().contains("sem/ha"));
    }

    /// Files under `dir` (recursively) for which `pred` returns true.
    fn find_files(dir: &Path, pred: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(dir) else { return out };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                out.extend(find_files(&p, pred));
            } else if pred(&p) {
                out.push(p);
            }
        }
        out
    }

    fn has_ext(p: &Path, ext: &str) -> bool {
        p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case(ext))
    }

    /// Reads a prescription fixture: JSON with `name`, `products` (`name`,
    /// `unit`, `kind`) and `zones` (`rates`, `polygons` with `outer` and
    /// `holes`). `None` if the file doesn't have that shape.
    fn load_fixture(path: &Path) -> Option<(String, Vec<NativeProduct>, Vec<NativeZone>)> {
        let text = std::fs::read_to_string(path).ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        let ring = |r: &serde_json::Value| -> Option<Ring> {
            r.as_array()?.iter().map(|p| Some((p[0].as_f64()?, p[1].as_f64()?))).collect()
        };
        let products = v["products"]
            .as_array()?
            .iter()
            .map(|p| NativeProduct {
                name: p["name"].as_str().unwrap_or("").into(),
                unit: p["unit"].as_str().unwrap_or("").into(),
                kind: if p["kind"] == "seed" { NativeKind::Seed } else { NativeKind::Other },
            })
            .collect();
        let zones = v["zones"]
            .as_array()?
            .iter()
            .map(|z| {
                Some(NativeZone {
                    rates: z["rates"].as_array()?.iter().map(|r| r.as_f64()).collect(),
                    polygons: z["polygons"]
                        .as_array()?
                        .iter()
                        .map(|p| {
                            Some(Polygon {
                                outer: ring(&p["outer"])?,
                                holes: p["holes"]
                                    .as_array()
                                    .map(|h| h.iter().filter_map(ring).collect())
                                    .unwrap_or_default(),
                            })
                        })
                        .collect::<Option<Vec<_>>>()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some((v["name"].as_str().unwrap_or("Field").to_string(), products, zones))
    }

    /// Prescription fixtures (`*.json`, see `load_fixture`) found recursively
    /// under `BONCONVERTER_SAMPLES`. Empty if the variable is not set.
    fn sample_fixtures() -> Vec<(PathBuf, String, Vec<NativeProduct>, Vec<NativeZone>)> {
        let Ok(dir) = std::env::var("BONCONVERTER_SAMPLES") else {
            eprintln!("BONCONVERTER_SAMPLES is not set: skipping");
            return Vec::new();
        };
        find_files(Path::new(&dir), &|p| has_ext(p, "json"))
            .into_iter()
            .filter_map(|p| load_fixture(&p).map(|(n, pr, z)| (p, n, pr, z)))
            .collect()
    }

    /// Writes every sample fixture in the three variants and checks generic
    /// facts: the boundary is built, its area matches the zones, and every
    /// rate of the map shows up in the type 2 grid.
    #[test]
    #[ignore]
    fn sample_prescriptions() {
        for (i, (_, name, input, zones)) in sample_fixtures().into_iter().enumerate() {
            let p = params(&[]);
            let rx = NativeRx { name: &name, products: &input, zones: &zones, params: &p };
            let Ok(prods) = products(&input) else {
                eprintln!("sample {i}: units not supported by ISOXML, skipped");
                continue;
            };
            let out = write(&rx).unwrap();
            let x = xml(&out);
            // The boundary gets built (zones share vertices).
            assert!(x.contains("<PLN A=\"1\">"), "sample {i}: {:?}", out.warnings);
            let area: f64 = attr(&x, "PFD", "D").unwrap().parse().unwrap();
            let zone_area: f64 =
                zones.iter().flat_map(|z| &z.polygons).map(geom::polygon_area_ha).sum::<f64>() * 10_000.0;
            assert!((area - zone_area).abs() < 1.0 && area > 0.0, "sample {i}: area {area} vs {zone_area}");
            // Every rate of the map shows up in the grid (except zones
            // smaller than a cell, which may fall between sample points).
            let cell = param_f64(&rx, "celda").unwrap();
            let bin = file(&out, "TASKDATA/GRD00001.BIN");
            let n = prods.len();
            let mut seen = std::collections::BTreeSet::new();
            for cell_bytes in bin.chunks_exact(4 * n) {
                let v: Vec<i32> = cell_bytes.as_chunks::<4>().0.iter().map(|b| i32::from_le_bytes(*b)).collect();
                seen.insert(v);
            }
            for z in &zones {
                let k: Vec<i32> = prods
                    .iter()
                    .enumerate()
                    .map(|(j, p)| to_raw(z.rates.get(j).copied().flatten().unwrap_or(0.0), p.factor))
                    .collect();
                let z_m2 = z.polygons.iter().map(geom::polygon_area_ha).sum::<f64>() * 10_000.0;
                if z_m2 >= cell * cell {
                    assert!(seen.contains(&k), "sample {i}: missing {k:?}");
                }
            }
            for kind in ["grilla1", "vectorial"] {
                let p = params(&[("tipo", kind)]);
                let rx = NativeRx { name: &name, products: &input, zones: &zones, params: &p };
                if let Err(e) = write(&rx) {
                    eprintln!("sample {i} ({kind}): {e}");
                }
            }
            println!("sample {i}: {} zones, {:.1} ha, {:?}", zones.len(), area / 10_000.0, out.warnings);
        }
    }

    /// Grid read from a TASKDATA: returns the rates (DDI → value) at a point.
    /// Reads type 1 and 2 GRD and TZN with PDV; enough to compare with an
    /// export from other farm management software.
    struct RefGrid {
        a: f64,
        b: f64,
        c: f64,
        d: f64,
        cols: usize,
        rows: usize,
        gtype: u8,
        bin: Vec<u8>,
        tzn: BTreeMap<u32, Vec<(String, i64)>>,
        layout: Vec<String>,
    }

    impl RefGrid {
        /// Reads `TASKDATA.XML` and its grid binary from a folder.
        fn read(dir: &Path) -> RefGrid {
            let x = std::fs::read_to_string(dir.join("TASKDATA.XML")).expect("missing TASKDATA.XML");
            let g = attr(&x, "GRD", "G").expect("missing GRD G");
            let bin = ["BIN", "bin"]
                .iter()
                .find_map(|e| std::fs::read(dir.join(format!("{g}.{e}"))).ok())
                .expect("missing the grid .bin");
            RefGrid::parse(&x, bin)
        }

        fn parse(x: &str, bin: Vec<u8>) -> RefGrid {
            let num = |t: &str, a: &str| attr(x, t, a).unwrap_or_else(|| panic!("missing {t} {a}"));
            let mut tzn = BTreeMap::new();
            let mut rest = x;
            while let Some(i) = rest.find("<TZN ") {
                let el = &rest[i..];
                let code: u32 = attr(el, "TZN", "A").unwrap().parse().unwrap();
                let end = el.find("</TZN>").unwrap_or(el.len());
                let mut pdvs = Vec::new();
                let mut body = &el[..end];
                while let Some(j) = body.find("<PDV ") {
                    let p = &body[j..];
                    pdvs.push((attr(p, "PDV", "A").unwrap(), attr(p, "PDV", "B").unwrap().parse().unwrap()));
                    body = &p[5..];
                }
                tzn.insert(code, pdvs);
                rest = &el[5..];
            }
            let gtype: u8 = num("GRD", "I").parse().unwrap();
            let layout = if gtype == 2 {
                let j: u32 = num("GRD", "J").parse().unwrap();
                tzn[&j].iter().map(|(d, _)| d.clone()).collect()
            } else {
                Vec::new()
            };
            RefGrid {
                a: num("GRD", "A").parse().unwrap(),
                b: num("GRD", "B").parse().unwrap(),
                c: num("GRD", "C").parse().unwrap(),
                d: num("GRD", "D").parse().unwrap(),
                cols: num("GRD", "E").parse().unwrap(),
                rows: num("GRD", "F").parse().unwrap(),
                gtype,
                bin,
                tzn,
                layout,
            }
        }

        fn at(&self, lon: f64, lat: f64) -> Option<Vec<(String, i64)>> {
            let r = ((lat - self.a) / self.c).floor();
            let c = ((lon - self.b) / self.d).floor();
            if r < 0.0 || c < 0.0 || r as usize >= self.rows || c as usize >= self.cols {
                return None;
            }
            let i = r as usize * self.cols + c as usize;
            if self.gtype == 1 {
                return self.tzn.get(&(self.bin[i] as u32)).cloned();
            }
            let n = self.layout.len();
            Some(
                (0..n)
                    .map(|k| {
                        let o = (i * n + k) * 4;
                        (self.layout[k].clone(), i32::from_le_bytes(self.bin[o..o + 4].try_into().unwrap()) as i64)
                    })
                    .collect(),
            )
        }
    }

    /// Compares our output with a reference ISOXML export of the same field
    /// made by other farm management software (e.g. SMS). Put each fixture
    /// (`*.json`) and the reference `TASKDATA` folder of the same field in one
    /// folder under `BONCONVERTER_SAMPLES`.
    ///
    /// Bytes are not compared: other software writes the export date in a
    /// comment, other names, another cell size and origin, and may use DDI
    /// 0x0008 instead of 0x0006 depending on how the attribute is chosen. The
    /// rate at the centre of each of our cells that falls inside the field is
    /// compared: at least 95 % must match (edge cells may differ).
    #[test]
    #[ignore]
    fn compare_with_reference_export() {
        for (i, (path, name, products, zones)) in sample_fixtures().into_iter().enumerate() {
            let folder = path.parent().unwrap();
            let Some(reference) = find_files(folder, &|p| {
                p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case("TASKDATA.XML"))
            })
            .into_iter()
            .next() else {
                eprintln!("sample {i}: no reference TASKDATA.XML next to it, skipped");
                continue;
            };
            let reference = RefGrid::read(reference.parent().unwrap());
            let p = params(&[]);
            let out = write(&NativeRx { name: &name, products: &products, zones: &zones, params: &p }).unwrap();
            let mine = RefGrid::parse(&xml(&out), file(&out, "TASKDATA/GRD00001.BIN").to_vec());
            // Mass: the reference may use 0x0006 (setpoint) or 0x0008 (default); same value.
            let norm = |v: Vec<(String, i64)>| -> Vec<(String, i64)> {
                let mut v: Vec<(String, i64)> =
                    v.into_iter().map(|(d, x)| (if d == "0008" { "0006".to_string() } else { d }, x)).collect();
                v.sort();
                v
            };
            let (mut total, mut matching) = (0, 0);
            for r in 0..mine.rows {
                for c in 0..mine.cols {
                    let lat = mine.a + (r as f64 + 0.5) * mine.c;
                    let lon = mine.b + (c as f64 + 0.5) * mine.d;
                    let m = norm(mine.at(lon, lat).unwrap());
                    if m.iter().all(|(_, v)| *v == 0) {
                        continue;
                    }
                    total += 1;
                    // The reference may round seed to thousands: 1 % tolerance.
                    if let Some(s) = reference.at(lon, lat).map(norm) {
                        let ok = s.len() == m.len()
                            && s.iter().zip(&m).all(|((da, a), (db, b))| {
                                da == db && (a - b).abs() as f64 <= 0.01 * (*b as f64).abs()
                            });
                        if ok {
                            matching += 1;
                        }
                    }
                }
            }
            let pct = 100.0 * matching as f64 / total.max(1) as f64;
            println!("sample {i}: {matching} of {total} cells match ({pct:.1} %)");
            assert!(pct >= 95.0, "sample {i}: only {pct:.1} % of cells match");
        }
    }
}
