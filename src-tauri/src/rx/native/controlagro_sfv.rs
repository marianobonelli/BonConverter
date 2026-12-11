//! Prescriptions for the ControlAgro (SIID) CAS 4500: the `.sfv` file the
//! monitor reads, as produced by MHS's "export to SFV" (versions below 1.15,
//! v1.15 and v1.15 EX).
//!
//! It is a little-endian binary, vector, in WGS84 degrees:
//!
//! ```text
//! Header (32 bytes)
//!   0  "SFV\0"
//!   4  u8  VersionL = 0        5  u8 VersionH = 1
//!   6  u16 seeding width (mm)  8  u16 = 0
//!  10  u16 row spacing (mm)   12  u16 row count
//!  14  u8 ×4  unit of SEED1, SEED2, FERT1, FERT2  (0 = seeds/m, 1 = kg/ha)
//!  18  u16 ×4 factor of SEED1, SEED2, FERT1, FERT2
//!  26  u16 z_count            28  u32 offset of the first zone (= 32)
//! Zones (20 bytes each, contiguous)
//!   +0 u16 ×4 rate of SEED1, SEED2, FERT1, FERT2 (rate × 10, truncated)
//!   +8 u32 colour (MHS leaves it at 0)  +12 u16 = 0
//!  +14 u16 p_count                      +16 u32 offset of its part table
//! For each zone, in order: its part table (8 bytes per part:
//!   u16 = 4, u16 pt_count, u32 offset of the points) followed by the points
//!   (i32 lon × 10⁶, i32 lat × 10⁶, truncated), without repeating the first
//!   point at the end. A part without points is written as 8 zero bytes.
//! ```
//!
//! Rates and coordinates are quantized from their decimal text (15
//! significant digits, or 17 if 15 do not round-trip) and truncated toward
//! zero, so 2.3 gives 23 and not 22. The layout was validated against field
//! files: a real 19-zone `.sfv` (version below 1.15) decodes and re-encodes
//! byte for byte.
//!
//! Geometry as the monitor expects it from MHS (replicated here): each
//! **outer** ring is a zone with a single clockwise part and **holes are
//! dropped**; zones are written from the smallest to the largest area (ties
//! in input order, reversed). That way an island inside another zone's hole
//! comes before the zone that surrounds it, so the monitor picks the
//! innermost zone.
//!
//! Units this writer expects: seed in **seeds per linear metre** (`sem/m`)
//! or in kg/ha; fertilizer in kg/ha. The file stores rate × 10 in a
//! truncated `u16`: resolution 0.1 and maximum 6553.5.

use super::api::*;

pub const PARAMS: &[Param] = &[
    Param {
        id: "version",
        label: "CAS 4500 version",
        unit: "",
        default: "v115",
        choices: &[
            ("v115", "1.15 or later, no extended memory (up to 30 KB)"),
            ("ex", "1.15 EX, with extended memory (up to 200 KB)"),
            ("old", "Below 1.15 (up to 30 KB; includes the planter settings)"),
        ],
        help: "The version is shown on screen when the monitor starts. Choose EX only if the unit has the EX label. Below version 1.15 the file also carries the width, row spacing, row count and the calibration of each drive, which must match the values set on the monitor.",
    },
    Param {
        id: "ancho_m",
        label: "Seeding width (versions below 1.15 only)",
        unit: "m",
        default: "0",
        choices: &[],
        help: "Planter width in metres, same as set on the monitor.",
    },
    Param {
        id: "distancia_cm",
        label: "Row spacing (versions below 1.15 only)",
        unit: "cm",
        default: "0",
        choices: &[],
        help: "Row spacing in centimetres, same as set on the monitor.",
    },
    Param {
        id: "lineas",
        label: "Row count (versions below 1.15 only)",
        unit: "",
        default: "0",
        choices: &[],
        help: "Number of planter rows.",
    },
    Param {
        id: "carga_sie1",
        label: "Seed drive 1 calibration (versions below 1.15 only)",
        unit: "",
        default: "0",
        choices: &[],
        help: "If seed is in seeds/metre: meter calibration, in seeds per turn. If it is in kg/ha: chevron calibration, in grams per turn. It is the same value MHS asks for under \"Factores de ajuste\".",
    },
    Param {
        id: "carga_sie2",
        label: "Seed drive 2 calibration (versions below 1.15 only)",
        unit: "",
        default: "0",
        choices: &[],
        help: "Same as drive 1, for the second seed hopper. 0 if not used.",
    },
    Param {
        id: "carga_fer1",
        label: "Fertilizer chevron 1 calibration (versions below 1.15 only)",
        unit: "g/turn",
        default: "0",
        choices: &[],
        help: "Calibration of the first fertilizer's chevron, in grams per turn.",
    },
    Param {
        id: "carga_fer2",
        label: "Fertilizer chevron 2 calibration (versions below 1.15 only)",
        unit: "g/turn",
        default: "0",
        choices: &[],
        help: "Calibration of the second fertilizer's chevron, in grams per turn. 0 if not used.",
    },
];

/// Size limit for units without extended memory: the file must be smaller
/// than this. The manual says 35 KB; the stricter 30 720 bytes that MHS
/// enforces is used.
const LIMIT_NORMAL: usize = 30_720;
/// EX units: the manual says 200 KB (MHS allows up to 307 200 bytes); the
/// manual's limit is used.
const LIMIT_EX: usize = 200 * 1024;
/// Tolerances (in metres) tried to simplify boundaries when the file does
/// not fit.
const TOLERANCES_M: &[f64] = &[0.25, 0.5, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 7.0, 10.0];
/// Unit of each drive: seeds per metre or kg per hectare.
const UNIT_SEEDS_M: u8 = 0;
const UNIT_KG_HA: u8 = 1;

/// The four drives in file order.
const DRIVES: [&str; 4] = ["seed drive 1", "seed drive 2", "fertilizer drive 1", "fertilizer drive 2"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SfvHeader {
    /// Seeding width (mm).
    pub width_mm: u16,
    /// Row spacing (mm).
    pub spacing_mm: u16,
    /// Row count.
    pub rows: u16,
    /// Unit of each drive.
    pub units: [u8; 4],
    /// Factor of each drive.
    pub factors: [u16; 4],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SfvZone {
    /// Rate × 10 of each drive.
    pub rates: [u16; 4],
    pub color: u32,
    /// Parts: points (lon, lat) × 10⁶, not closed. Always one part in files
    /// produced by MHS.
    pub parts: Vec<Vec<(i32, i32)>>,
}

pub fn write(rx: &NativeRx) -> Result<NativeOutput, String> {
    let mut out = NativeOutput::default();
    let version = rx.params.get("version").map(|s| s.trim()).unwrap_or("v115");
    let (old, limit) = match version {
        "v115" => (false, LIMIT_NORMAL),
        "ex" => (false, LIMIT_EX),
        "old" => (true, LIMIT_NORMAL),
        other => return Err(format!("unknown CAS 4500 version: \"{other}\"")),
    };

    // Which product goes on each drive, and in which unit.
    let (slot_of_product, unit) = assign_drives(rx)?;

    // Rates per zone.
    let mut missing_rates = 0usize;
    let mut clipped = 0usize;
    let mut zone_rates: Vec<[u16; 4]> = Vec::with_capacity(rx.zones.len());
    let mut used = [false; 4];
    for z in rx.zones {
        let mut d = [0u16; 4];
        for (i, slot) in slot_of_product.iter().enumerate() {
            let Some(slot) = *slot else { continue };
            match z.rates.get(i).copied().flatten() {
                Some(v) => {
                    if !v.is_finite() || v < 0.0 {
                        return Err(format!("invalid rate for \"{}\": {v}", rx.products[i].name));
                    }
                    let x = trunc_scaled(&round_trip_text(v), 1);
                    if x > u16::MAX as i64 {
                        clipped += 1;
                    }
                    d[slot] = x.clamp(0, u16::MAX as i64) as u16;
                    if d[slot] > 0 {
                        used[slot] = true;
                    }
                }
                None => missing_rates += 1,
            }
        }
        zone_rates.push(d);
    }
    if missing_rates > 0 {
        out.warnings.push(format!(
            "{missing_rates} empty rates were written as 0 (the monitor does not apply in those zones)."
        ));
    }
    if clipped > 0 {
        out.warnings.push(format!(
            "{clipped} rates exceeded 6553.5 (the format's maximum) and were capped at that value."
        ));
    }

    let header = if old { old_header(rx, unit, &slot_of_product)? } else { new_header(unit, used) };

    // Geometry: one outer ring = one zone of the file (holes are dropped).
    let mut rings: Vec<SfvRing> = Vec::new();
    let mut dropped = 0usize;
    let mut with_holes = 0usize;
    for (zi, z) in rx.zones.iter().enumerate() {
        for p in &z.polygons {
            if !p.holes.is_empty() {
                with_holes += 1;
            }
            match clockwise_ring(&p.outer) {
                Some(points) => rings.push(SfvRing { zone: zi, area: planar_area(&points).abs(), points }),
                None => dropped += 1,
            }
        }
    }
    if rings.is_empty() {
        return Err("the prescription has no valid polygons".into());
    }
    if dropped > 0 {
        out.warnings.push(format!("{dropped} polygons with fewer than 3 vertices were dropped."));
    }
    if with_holes > 0 {
        let all: Vec<&Polygon> = rx.zones.iter().flat_map(|z| z.polygons.iter()).collect();
        let uncovered = crate::rx::geom::uncovered_holes(&all);
        if uncovered > 0 {
            out.warnings.push(format!(
                "The .sfv has no holes: {uncovered} holes with no other zone inside will get the rate of the zone around them."
            ));
        }
    }
    // Sorted by area from largest to smallest (ties in input order), then
    // reversed: the file goes from smallest to largest.
    rings.sort_by(|a, b| b.area.total_cmp(&a.area));
    rings.reverse();

    // Build the file; if it does not fit within the limit, simplify the
    // boundaries.
    let mut tolerance_used = None;
    let mut zones = build_zones(&rings, &zone_rates, None);
    if size(&zones) >= limit {
        let original = size(&zones);
        for &tol in TOLERANCES_M {
            zones = build_zones(&rings, &zone_rates, Some(tol));
            if size(&zones) < limit {
                tolerance_used = Some((tol, original));
                break;
            }
        }
        if size(&zones) >= limit {
            return Err(format!(
                "the .sfv is {} KB even after simplifying boundaries to {} m and the CAS 4500 accepts less than {} KB: merge zones (fewer rate classes) or split the field{}",
                kb(size(&zones)),
                TOLERANCES_M[TOLERANCES_M.len() - 1],
                kb(limit),
                if version == "ex" { "" } else { ", or use a v1.15 EX unit" }
            ));
        }
    }
    if let Some((tol, original)) = tolerance_used {
        out.warnings.push(format!(
            "The map was {} KB and the CAS 4500 accepts less than {} KB: boundaries were simplified with a {tol} m tolerance (now {} KB). Narrow strips with no rate or with overlapping rates may appear between neighbouring zones.",
            kb(original),
            kb(limit),
            kb(size(&zones))
        ));
    }

    let bytes = encode(&header, &zones);
    let mut name: String = if rx.name.trim().is_empty() { "MAPA".into() } else { rx.name.trim().to_string() };
    if name.chars().count() > 8 {
        name = name.chars().take(8).collect();
        out.warnings.push(format!("The CAS 4500 needs names of up to 8 characters: the file was saved as {name}.sfv."));
    }
    out.files.push(OutFile { rel_path: format!("{name}.sfv"), bytes });
    Ok(out)
}

/// Product → drive (0 = seed 1 … 3 = fertilizer 2) and each drive's unit.
/// Seed takes seed drives 1 and 2 in order; everything else, fertilizer
/// drives 1 and 2.
fn assign_drives(rx: &NativeRx) -> Result<(Vec<Option<usize>>, [u8; 4]), String> {
    if rx.products.is_empty() {
        return Err("the prescription has no products".into());
    }
    // Default for drives not configured: seed in seeds/metre, fertilizer in
    // kg/ha.
    let mut unit = [UNIT_SEEDS_M, UNIT_SEEDS_M, UNIT_KG_HA, UNIT_KG_HA];
    let mut slots = Vec::with_capacity(rx.products.len());
    let (mut seed, mut fert) = (0usize, 0usize);
    for p in rx.products {
        let u = normalize_unit(&p.unit);
        let slot = match p.kind {
            NativeKind::Seed => {
                if seed == 2 {
                    return Err("the CAS 4500 handles up to two seed drives (SIE1 and SIE2)".into());
                }
                seed += 1;
                seed - 1
            }
            NativeKind::Other => {
                if fert == 2 {
                    return Err("the CAS 4500 handles up to two fertilizer drives (FER1 and FER2)".into());
                }
                fert += 1;
                2 + fert - 1
            }
        };
        unit[slot] = match (p.kind, u.as_str()) {
            (NativeKind::Seed, "sem/m" | "semillas/m" | "sem/metro") => UNIT_SEEDS_M,
            (_, "kg/ha") => UNIT_KG_HA,
            (NativeKind::Seed, _) => {
                return Err(format!(
                    "seed \"{}\" came in \"{}\": the CAS 4500 needs it in seeds per linear metre or in kg/ha",
                    p.name, p.unit
                ))
            }
            (NativeKind::Other, _) => {
                return Err(format!(
                    "input \"{}\" came in \"{}\": the CAS 4500 meters fertilizer in kg/ha",
                    p.name, p.unit
                ))
            }
        };
        slots.push(Some(slot));
    }
    Ok((slots, unit))
}

fn normalize_unit(u: &str) -> String {
    u.trim().to_lowercase().replace(' ', "")
}

/// v1.15 and EX: width, spacing and rows at 0; each factor is 1 if any zone
/// has a rate above 0 on that drive, otherwise 0.
fn new_header(unit: [u8; 4], used: [bool; 4]) -> SfvHeader {
    SfvHeader { width_mm: 0, spacing_mm: 0, rows: 0, units: unit, factors: used.map(u16::from) }
}

/// Versions below 1.15: the planter settings and each drive's factor,
/// computed from its calibration.
fn old_header(rx: &NativeRx, unit: [u8; 4], slots: &[Option<usize>]) -> Result<SfvHeader, String> {
    let width = param_f64(rx, "ancho_m")?;
    let spacing = param_f64(rx, "distancia_cm")?;
    let rows = param_f64(rx, "lineas")?;
    if width <= 0.0 || spacing <= 0.0 || rows < 1.0 {
        return Err("for versions below 1.15 you must enter the seeding width, row spacing and row count (same as on the monitor)".into());
    }
    if rows.fract() != 0.0 || rows > u16::MAX as f64 {
        return Err(format!("invalid row count: {rows}"));
    }
    let rows_i = rows as i32;
    let ids = ["carga_sie1", "carga_sie2", "carga_fer1", "carga_fer2"];
    let mut factors = [0u16; 4];
    for (t, id) in ids.iter().enumerate() {
        // Empty = 0 (unused drive).
        let empty = rx.params.get(*id).is_none_or(|s| s.trim().is_empty());
        let calibration = if empty { 0.0 } else { param_f64(rx, id)? };
        if calibration < 0.0 {
            return Err(format!("the calibration of {} cannot be negative", DRIVES[t]));
        }
        if calibration == 0.0 && slots.contains(&Some(t)) {
            return Err(format!(
                "the calibration of {} is missing (the one set on the monitor): without it the CAS 4500 cannot compute the rate",
                DRIVES[t]
            ));
        }
        let f = if unit[t] == UNIT_SEEDS_M {
            // Seeds per metre: the calibration itself, rounded half to even.
            calibration.round_ties_even()
        } else {
            // kg/ha (chevron): truncate(calibration · rows / 1000 · (10000 / width)).
            let k = if width > 0.0 { 10_000.0 / width } else { 0.0 };
            ((calibration * rows_i as f64) / 1000.0 * k).trunc()
        };
        factors[t] = f.clamp(0.0, u16::MAX as f64) as u16;
    }
    // Millimetres from the 15-significant-digit text: width × 1000 and
    // spacing (cm) × 10, truncated.
    let a = trunc_scaled(&format!("{:.14e}", width), 3);
    let s = trunc_scaled(&format!("{:.14e}", spacing), 1);
    Ok(SfvHeader {
        width_mm: a.clamp(0, u16::MAX as i64) as u16,
        spacing_mm: s.clamp(0, u16::MAX as i64) as u16,
        rows: rows_i as u16,
        units: unit,
        factors,
    })
}

struct SfvRing {
    zone: usize,
    area: f64,
    /// In degrees, clockwise, without repeating the first point.
    points: Vec<(f64, f64)>,
}

fn build_zones(rings: &[SfvRing], rates: &[[u16; 4]], tolerance_m: Option<f64>) -> Vec<SfvZone> {
    rings
        .iter()
        .map(|a| {
            let points = match tolerance_m {
                Some(t) => simplify(&a.points, t),
                None => a.points.clone(),
            };
            let part = points.iter().map(|&(x, y)| (coord(x), coord(y))).collect();
            SfvZone { rates: rates[a.zone], color: 0, parts: vec![part] }
        })
        .collect()
}

fn coord(v: f64) -> i32 {
    trunc_scaled(&round_trip_text(v), 6).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// Bytes the file will take.
fn size(zones: &[SfvZone]) -> usize {
    32 + zones.iter().map(|z| 20 + z.parts.iter().map(|p| 8 + 8 * p.len()).sum::<usize>()).sum::<usize>()
}

fn kb(bytes: usize) -> String {
    format!("{:.1}", bytes as f64 / 1024.0)
}

/// Encodes the `.sfv` file (layout in the module docs).
pub(crate) fn encode(hdr: &SfvHeader, zones: &[SfvZone]) -> Vec<u8> {
    let mut b = Vec::with_capacity(size(zones));
    b.extend_from_slice(b"SFV\0");
    b.push(0); // VersionL
    b.push(1); // VersionH
    b.extend_from_slice(&hdr.width_mm.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&hdr.spacing_mm.to_le_bytes());
    b.extend_from_slice(&hdr.rows.to_le_bytes());
    b.extend_from_slice(&hdr.units);
    for f in hdr.factors {
        b.extend_from_slice(&f.to_le_bytes());
    }
    b.extend_from_slice(&(zones.len() as u16).to_le_bytes());
    b.extend_from_slice(&32u32.to_le_bytes());

    // Zone records; each one's part-table offset is computed knowing that
    // all tables and points follow, in order.
    let mut cursor = 32 + 20 * zones.len();
    for z in zones {
        for d in z.rates {
            b.extend_from_slice(&d.to_le_bytes());
        }
        b.extend_from_slice(&z.color.to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&(z.parts.len() as u16).to_le_bytes());
        b.extend_from_slice(&(cursor as u32).to_le_bytes());
        cursor += z.parts.iter().map(|p| 8 + 8 * p.len()).sum::<usize>();
    }
    for z in zones {
        let mut pts = b.len() + 8 * z.parts.len();
        for p in &z.parts {
            if p.is_empty() {
                // A part without points.
                b.extend_from_slice(&[0; 8]);
                continue;
            }
            b.extend_from_slice(&4u16.to_le_bytes());
            b.extend_from_slice(&(p.len() as u16).to_le_bytes());
            b.extend_from_slice(&(pts as u32).to_le_bytes());
            pts += 8 * p.len();
        }
        for p in &z.parts {
            for &(x, y) in p {
                b.extend_from_slice(&x.to_le_bytes());
                b.extend_from_slice(&y.to_le_bytes());
            }
        }
    }
    b
}

/// The ring as the file stores it: clockwise (as in ESRI shapefiles; a
/// counter-clockwise ring is reversed keeping its first vertex) and without
/// the closing point. `None` if fewer than 3 vertices remain.
fn clockwise_ring(ring: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    let mut r = ring.to_vec();
    if r.len() >= 2 && r.first() == r.last() {
        r.pop();
    }
    if r.len() < 3 {
        return None;
    }
    if planar_area(&r) > 0.0 {
        r[1..].reverse();
    }
    Some(r)
}

/// Signed area in degrees² (positive = counter-clockwise). Good enough for
/// sorting: within a field it is proportional to the real area.
fn planar_area(r: &[(f64, f64)]) -> f64 {
    let n = r.len();
    let mut s = 0.0;
    for i in 0..n {
        let (x1, y1) = r[i];
        let (x2, y2) = r[(i + 1) % n];
        s += x1 * y2 - x2 * y1;
    }
    s / 2.0
}

/// Douglas-Peucker on the closed ring (in metres, local projection),
/// keeping the first vertex. If fewer than 3 vertices remain the ring is
/// left as it was.
fn simplify(r: &[(f64, f64)], tol_m: f64) -> Vec<(f64, f64)> {
    if r.len() <= 3 {
        return r.to_vec();
    }
    let lat0 = r.iter().map(|p| p.1).sum::<f64>() / r.len() as f64;
    let kx = 111_320.0 * lat0.to_radians().cos();
    let ky = 110_540.0;
    let m: Vec<(f64, f64)> = r.iter().chain(std::iter::once(&r[0])).map(|&(x, y)| (x * kx, y * ky)).collect();
    let n = m.len();
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;
    let mut stack = vec![(0usize, n - 1)];
    while let Some((a, b)) = stack.pop() {
        if b <= a + 1 {
            continue;
        }
        let (mut idx, mut dmax) = (a, -1.0);
        for i in a + 1..b {
            let d = segment_distance(m[i], m[a], m[b]);
            if d > dmax {
                dmax = d;
                idx = i;
            }
        }
        if dmax > tol_m {
            keep[idx] = true;
            stack.push((a, idx));
            stack.push((idx, b));
        }
    }
    let out: Vec<(f64, f64)> = (0..n - 1).filter(|&i| keep[i]).map(|i| r[i]).collect();
    if out.len() < 3 {
        r.to_vec()
    } else {
        out
    }
}

fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    if l2 == 0.0 {
        return ((p.0 - a.0).powi(2) + (p.1 - a.1).powi(2)).sqrt();
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0);
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
}

/// Shortest round-trip decimal text of a `double`: 15 significant digits if
/// they recover the value, otherwise 17. The file's values are quantized
/// from this text.
fn round_trip_text(v: f64) -> String {
    let s15 = format!("{v:.14e}");
    if s15.parse::<f64>().ok() == Some(v) {
        s15
    } else {
        format!("{v:.16e}")
    }
}

/// `trunc(value · 10^scale)` computed in decimal on the text (truncating
/// toward zero: 2.3 → 23, 1.15 → 11, -58.10000049 → -58100000). Accepts
/// Rust's scientific notation (`1.5e1`).
fn trunc_scaled(text: &str, scale: i32) -> i64 {
    let (mant, exp) = match text.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().unwrap_or(0)),
        None => (text, 0),
    };
    let neg = mant.starts_with('-');
    let mant = mant.trim_start_matches(['-', '+']);
    let (int, dec) = mant.split_once('.').unwrap_or((mant, ""));
    let digits: String = int.chars().chain(dec.chars()).collect();
    let Ok(n) = digits.parse::<i128>() else { return 0 };
    let shift = exp - dec.len() as i32 + scale;
    let v = if shift >= 0 {
        if shift > 30 {
            i128::MAX / 2
        } else {
            n.saturating_mul(10i128.pow(shift as u32))
        }
    } else if -shift > 38 {
        0
    } else {
        n / 10i128.pow((-shift) as u32)
    };
    let v = v.clamp(i64::MIN as i128 / 2, i64::MAX as i128 / 2) as i64;
    if neg {
        -v
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|h| u8::from_str_radix(h, 16).unwrap()).collect()
    }

    fn rx<'a>(
        products: &'a [NativeProduct],
        zones: &'a [NativeZone],
        params: &'a BTreeMap<String, String>,
    ) -> NativeRx<'a> {
        NativeRx { name: "FIELD1", products, zones, params }
    }

    fn square(x0: f64, y0: f64, side: f64) -> Vec<(f64, f64)> {
        vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side), (x0, y0)]
    }

    fn products() -> Vec<NativeProduct> {
        vec![
            NativeProduct { name: "Corn".into(), unit: "sem/m".into(), kind: NativeKind::Seed },
            NativeProduct { name: "MAP".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ]
    }

    /// Reference file for one polygon with SEED1=3.55, SEED2=2.04,
    /// FERT1=123.46, FERT2=80, width 8.4 m, spacing 52.5 cm, 16 rows, units
    /// 0 1 1 0 and factors 11 22 33 44.
    #[test]
    fn encodes_reference_header_and_rates() {
        let hdr = SfvHeader { width_mm: 8400, spacing_mm: 525, rows: 16, units: [0, 1, 1, 0], factors: [11, 22, 33, 44] };
        let rates = [3.55, 2.04, 123.46, 80.0].map(|v| trunc_scaled(&round_trip_text(v), 1) as u16);
        let part = [(-58.1, -38.3), (-58.09, -38.3), (-58.09, -38.31)]
            .iter()
            .map(|&(x, y)| (coord(x), coord(y)))
            .collect();
        let zone = SfvZone { rates, color: 0x123456, parts: vec![part] };
        let expected = hex(
            "53 46 56 00 00 01 d0 20 00 00 0d 02 10 00 00 01
             01 00 0b 00 16 00 21 00 2c 00 01 00 20 00 00 00
             23 00 14 00 d2 04 20 03 56 34 12 00 00 00 01 00
             34 00 00 00 04 00 03 00 3c 00 00 00 e0 76 89 fc
             a0 96 b7 fd f0 9d 89 fc a0 96 b7 fd f0 9d 89 fc
             90 6f b7 fd",
        );
        assert_eq!(encode(&hdr, &[zone]), expected);
    }

    /// Reference file with three zones: the part tables and points follow
    /// the zone records, zone by zone.
    #[test]
    fn encodes_reference_several_zones() {
        let hdr = SfvHeader { width_mm: 0, spacing_mm: 0, rows: 0, units: [0, 0, 1, 1], factors: [1, 0, 0, 0] };
        let p = |v: &[(f64, f64)]| v.iter().map(|&(x, y)| (coord(x), coord(y))).collect::<Vec<_>>();
        let zones = vec![
            SfvZone { rates: [30, 0, 0, 0], color: 3, parts: vec![p(&[(5.0, 5.0), (6.0, 5.0), (6.0, 6.0)])] },
            SfvZone {
                rates: [20, 0, 0, 0],
                color: 2,
                parts: vec![p(&[(3.0, 3.0), (4.0, 3.0), (3.0, 3.0), (4.0, 4.0), (3.0, 4.0)])],
            },
            SfvZone { rates: [10, 0, 0, 0], color: 1, parts: vec![p(&[(1.0, 1.0), (2.0, 1.0), (2.0, 2.0), (1.0, 2.0)])] },
        ];
        let expected = hex(
            "53 46 56 00 00 01 00 00 00 00 00 00 00 00 00 00
             01 01 01 00 00 00 00 00 00 00 03 00 20 00 00 00
             1e 00 00 00 00 00 00 00 03 00 00 00 00 00 01 00
             5c 00 00 00 14 00 00 00 00 00 00 00 02 00 00 00
             00 00 01 00 7c 00 00 00 0a 00 00 00 00 00 00 00
             01 00 00 00 00 00 01 00 ac 00 00 00 04 00 03 00
             64 00 00 00 40 4b 4c 00 40 4b 4c 00 80 8d 5b 00
             40 4b 4c 00 80 8d 5b 00 80 8d 5b 00 04 00 05 00
             84 00 00 00 c0 c6 2d 00 c0 c6 2d 00 00 09 3d 00
             c0 c6 2d 00 c0 c6 2d 00 c0 c6 2d 00 00 09 3d 00
             00 09 3d 00 c0 c6 2d 00 00 09 3d 00 04 00 04 00
             b4 00 00 00 40 42 0f 00 40 42 0f 00 80 84 1e 00
             40 42 0f 00 80 84 1e 00 80 84 1e 00 40 42 0f 00
             80 84 1e 00",
        );
        assert_eq!(encode(&hdr, &zones), expected);
    }

    /// Rate × 10 truncated, as stored in reference files. Note 2.3: in f64
    /// 2.3 × 10 = 22.999…; the file holds 23.
    #[test]
    fn rates_match_reference() {
        let cases = [
            (2.3, 23),
            (4.35, 43),
            (0.1, 1),
            (0.2, 2),
            (0.3, 3),
            (0.7, 7),
            (1.1, 11),
            (1.15, 11),
            (2.55, 25),
            (3.45, 34),
            (5.05, 50),
            (6.95, 69),
            (8.2, 82),
            (9.99, 99),
            (12.3, 123),
            (46.3, 463),
            (120.7, 1207),
            (4.6, 46),
            (0.29, 2),
            (0.57, 5),
            (1.005, 10),
            (64.4, 644),
            (655.36, 6553),
            (6553.6, 65536), // capped at 65535 when written
            (123.46, 1234),
        ];
        for (v, e) in cases {
            assert_eq!(trunc_scaled(&round_trip_text(v), 1), e, "{v}");
        }
    }

    #[test]
    fn coordinates_truncated_toward_zero() {
        assert_eq!(coord(-58.10000049), -58_100_000);
        assert_eq!(coord(-38.30000051), -38_300_000);
        assert_eq!(coord(2.0000006), 2_000_000);
        assert_eq!(coord(-58.1455233), -58_145_523);
        assert_eq!(coord(-58.14581), -58_145_810);
    }

    #[test]
    fn holes_dropped_and_zones_smallest_to_largest() {
        // Zone A: large square with a hole; zone B: island in the hole.
        let large = Polygon { outer: square(-58.0, -38.0, 0.01), holes: vec![square(-57.996, -37.996, 0.002)] };
        let island = Polygon { outer: square(-57.996, -37.996, 0.002), holes: vec![] };
        let zones = vec![
            NativeZone { polygons: vec![large], rates: vec![Some(3.5), Some(100.0)] },
            NativeZone { polygons: vec![island], rates: vec![Some(4.2), Some(120.0)] },
        ];
        let prods = products();
        let params = BTreeMap::new();
        let out = write(&rx(&prods, &zones, &params)).unwrap();
        assert_eq!(out.files[0].rel_path, "FIELD1.sfv");
        let b = &out.files[0].bytes;
        assert_eq!(&b[0..4], b"SFV\0");
        assert_eq!(u16::from_le_bytes([b[26], b[27]]), 2, "two zones, no holes");
        // First zone in the file: the island (smaller).
        assert_eq!(u16::from_le_bytes([b[32], b[33]]), 42);
        assert_eq!(u16::from_le_bytes([b[36], b[37]]), 1200);
        assert_eq!(u16::from_le_bytes([b[52], b[53]]), 35);
        // Each zone has a single part of 4 vertices.
        assert_eq!(u16::from_le_bytes([b[46], b[47]]), 1);
        let off = u32::from_le_bytes([b[48], b[49], b[50], b[51]]) as usize;
        assert_eq!(u16::from_le_bytes([b[off + 2], b[off + 3]]), 4);
        assert_eq!(b.len(), 32 + 2 * (20 + 8 + 4 * 8));
        // The hole is covered by the island: no hole warning.
        assert!(!out.warnings.iter().any(|w| w.contains("holes")), "{:?}", out.warnings);
    }

    #[test]
    fn counter_clockwise_ring_is_reversed_and_loses_closing_point() {
        let r = square(0.0, 0.0, 1.0); // counter-clockwise
        let h = clockwise_ring(&r).unwrap();
        assert_eq!(h, vec![(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0)]);
        assert!(planar_area(&h) < 0.0);
    }

    #[test]
    fn v115_header_flags_used_drives() {
        let zones = vec![NativeZone { polygons: vec![Polygon { outer: square(0.0, 0.0, 0.01), holes: vec![] }], rates: vec![Some(3.0), Some(0.0)] }];
        let prods = products();
        let params = BTreeMap::new();
        let b = write(&rx(&prods, &zones, &params)).unwrap().files.remove(0).bytes;
        assert_eq!(&b[6..14], &[0; 8], "width, spacing and rows at 0");
        assert_eq!(&b[14..18], &[0, 0, 1, 1]);
        // Seed drive 1 used; fertilizer 1 without any rate > 0.
        assert_eq!(&b[18..26], &[1, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn old_header_computes_factors() {
        let zones = vec![NativeZone { polygons: vec![Polygon { outer: square(0.0, 0.0, 0.01), holes: vec![] }], rates: vec![Some(4.0), Some(100.0)] }];
        let prods = products();
        let mut params = BTreeMap::new();
        for (k, v) in [
            ("version", "old"),
            ("ancho_m", "8,4"),
            ("distancia_cm", "52.5"),
            ("lineas", "16"),
            ("carga_sie1", "24"),
            ("carga_fer1", "29"),
        ] {
            params.insert(k.to_string(), v.to_string());
        }
        let b = write(&rx(&prods, &zones, &params)).unwrap().files.remove(0).bytes;
        assert_eq!(u16::from_le_bytes([b[6], b[7]]), 8400);
        assert_eq!(u16::from_le_bytes([b[10], b[11]]), 525);
        assert_eq!(u16::from_le_bytes([b[12], b[13]]), 16);
        assert_eq!(u16::from_le_bytes([b[18], b[19]]), 24);
        // 29 g/turn · 16 / 1000 · 10000 / 8.4 = 552.38 → 552 (as in a field file).
        assert_eq!(u16::from_le_bytes([b[22], b[23]]), 552);
        // Missing calibration for a drive in use is an error.
        params.remove("carga_fer1");
        params.insert("carga_fer1".into(), "0".into());
        assert!(write(&rx(&prods, &zones, &params)).is_err());
    }

    #[test]
    fn seed_per_hectare_is_an_error() {
        let prods = vec![NativeProduct { name: "Soybean".into(), unit: "sem/ha".into(), kind: NativeKind::Seed }];
        let zones = vec![NativeZone { polygons: vec![Polygon { outer: square(0.0, 0.0, 0.01), holes: vec![] }], rates: vec![Some(300000.0)] }];
        let params = BTreeMap::new();
        let e = write(&rx(&prods, &zones, &params)).unwrap_err();
        assert!(e.contains("per linear metre"), "{e}");
    }

    #[test]
    fn simplifies_when_too_large() {
        // A 20 000-vertex circle (≈ 160 KB) does not fit in 30 KB.
        let n = 20_000;
        let ring: Vec<(f64, f64)> = (0..n)
            .map(|i| {
                let a = -(i as f64) / n as f64 * std::f64::consts::TAU;
                (-58.0 + 0.01 * a.cos(), -38.0 + 0.01 * a.sin())
            })
            .collect();
        let zones = vec![NativeZone { polygons: vec![Polygon { outer: ring, holes: vec![] }], rates: vec![Some(3.0), Some(100.0)] }];
        let prods = products();
        let params = BTreeMap::new();
        let out = write(&rx(&prods, &zones, &params)).unwrap();
        assert!(out.files[0].bytes.len() < LIMIT_NORMAL);
        assert!(out.warnings.iter().any(|w| w.contains("simplified")), "{:?}", out.warnings);
    }

    // ---------------------------------------------------------------------
    // Real files (set BONCONVERTER_SAMPLES; run with `cargo test -- --ignored`).

    /// Reads a .sfv with this module's layout.
    fn decode(b: &[u8]) -> (SfvHeader, Vec<SfvZone>) {
        let u16a = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
        let u32a = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as usize;
        let i32a = |o: usize| i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        assert_eq!(&b[0..6], b"SFV\0\0\x01");
        let hdr = SfvHeader {
            width_mm: u16a(6),
            spacing_mm: u16a(10),
            rows: u16a(12),
            units: [b[14], b[15], b[16], b[17]],
            factors: [u16a(18), u16a(20), u16a(22), u16a(24)],
        };
        let z0 = u32a(28);
        let zones = (0..u16a(26) as usize)
            .map(|i| {
                let o = z0 + 20 * i;
                let parts = (0..u16a(o + 14) as usize)
                    .map(|p| {
                        let e = u32a(o + 16) + 8 * p;
                        let pts = u32a(e + 4);
                        (0..u16a(e + 2) as usize).map(|k| (i32a(pts + 8 * k), i32a(pts + 8 * k + 4))).collect()
                    })
                    .collect();
                SfvZone { rates: [u16a(o), u16a(o + 2), u16a(o + 4), u16a(o + 6)], color: u32a(o + 8) as u32, parts }
            })
            .collect();
        (hdr, zones)
    }

    fn find_by_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                find_by_ext(&p, ext, out);
            } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
                out.push(p);
            }
        }
    }

    /// Every `.sfv` under `BONCONVERTER_SAMPLES` re-encodes byte for byte and
    /// follows the geometry rules this module replicates: one part per zone,
    /// clockwise, not closed, from the smallest zone to the largest.
    #[test]
    #[ignore]
    fn sample_sfv_files_reencode_identically() {
        let Some(dir) = std::env::var_os("BONCONVERTER_SAMPLES").map(PathBuf::from) else { return };
        let mut files = Vec::new();
        find_by_ext(&dir, "sfv", &mut files);
        for path in &files {
            let b = std::fs::read(path).unwrap();
            let (hdr, zones) = decode(&b);
            assert!(!zones.is_empty(), "no zones");
            assert_eq!(encode(&hdr, &zones), b);
            let mut prev_area = 0.0;
            for z in &zones {
                assert_eq!(z.parts.len(), 1);
                let r: Vec<(f64, f64)> = z.parts[0].iter().map(|&(x, y)| (x as f64, y as f64)).collect();
                assert_ne!(r.first(), r.last());
                let a = planar_area(&r);
                assert!(a < 0.0, "clockwise");
                assert!(-a >= prev_area, "smallest to largest");
                prev_area = -a;
            }
            eprintln!("sfv: {} zones, {} bytes", zones.len(), b.len());
        }
        eprintln!("{} .sfv files checked", files.len());
    }
}
