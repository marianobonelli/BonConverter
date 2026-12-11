//! Reader for the ControlAgro (SIID) CAS 4500 `.sfv` prescription (the
//! inverse of `rx::native::controlagro_sfv`, which documents the byte-level
//! layout).
//!
//! Format summary: little-endian binary, vector, in WGS84 degrees. A 32-byte
//! header (`"SFV\0"`, version, planter data, unit and factor of each of the
//! four units, zone count and offset of the first zone); 20-byte zone records
//! with four rates × 10 (Seed 1, Seed 2, Fertilizer 1, Fertilizer 2) and the
//! offset of their part table; parts with `i32` × 10⁶ points, the first point
//! not repeated. The three monitor versions (below 1.15, v1.15 and v1.15 EX)
//! use the same layout: only the header values change (the old one carries
//! width, row spacing, row count and each unit's load in `Fact_*`; the new
//! ones carry zeros and `Fact_*` = 1 if the unit is used) and the size limit.
//! `Fact_*` values are monitor calibration data: they do not change the rate,
//! which is already in seeds/m or kg/ha.
//!
//! Units: `Unid_*` = 0 → seeds per linear meter (`"sem/m"`), 1 → kg/ha; any
//! other (MHS writes -1 = 255 when it is not set) → empty. Rates are returned
//! as they are, unconverted: converting seeds per meter to per hectare needs
//! the row spacing, and the tab does it.
//!
//! Geometry: the `.sfv` **does not store holes**. MHS writes one outer ring
//! per zone, from the smallest zone to the largest, and the monitor takes the
//! first zone that contains the position. The reader rebuilds that: an
//! earlier zone lying inside a later one is a hole of the later one (only the
//! largest of the earlier ones, so holes do not overlap), which yields a
//! coverage without overlaps. Zones with several parts are accepted (other
//! MHS export modes: a zone's rings are assembled with
//! [`rings_to_polygons`]), and so are unsorted files (a zone lying entirely
//! inside an earlier one is never used by the monitor: it is dropped with a
//! warning).
//!
//! What is lost: product names (the file does not store them; the unit names
//! are used instead), each zone's color, the planter data of the old version
//! (reported in a warning) and, above all, the no-rate holes of the original
//! map, which on the monitor get the rate of the surrounding zone and can no
//! longer be told apart (always reported).

use std::path::Path;

use crate::rx::geom::{
    closed, interior_point, point_in_ring, polygon_area_ha, polygon_contains, ring_area_m2, rings_to_polygons, Polygon, Ring,
};
use crate::rx::read::RxMap;

use super::{build_map, ImportProduct, ImportZone};

/// The four units in file order.
const UNITS: [&str; 4] = ["Seed 1", "Seed 2", "Fertilizer 1", "Fertilizer 2"];
/// Pieces smaller than this (m²) left by the hole reconstruction (a zone
/// equal to an earlier one, for example) are dropped silently.
const MIN_AREA_M2: f64 = 0.5;
/// Maximum nesting of islands inside holes inside islands… when subtracting.
const MAX_DEPTH: usize = 8;

/// File header (the fields the reader uses).
struct Header {
    version: (u8, u8),
    width_mm: u16,
    spacing_mm: u16,
    rows: u16,
    unit: [u8; 4],
}

/// A zone as stored in the file.
struct SfvZone {
    rates: [u16; 4],
    /// Parts with 3 or more vertices, in degrees and closed.
    rings: Vec<Ring>,
}

pub fn read(path: &Path) -> Result<RxMap, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let name = path.file_stem().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default();
    read_bytes(&bytes, name)
}

fn read_bytes(b: &[u8], name: String) -> Result<RxMap, String> {
    let (header, zones_in, empty_parts) = decode(b)?;
    let mut warnings = Vec::new();

    if header.version != (0, 1) {
        warnings.push(format!(
            "The .sfv says it is version {}.{} of the format (the known one is 1.0): it was read anyway.",
            header.version.1, header.version.0
        ));
    }
    if header.width_mm != 0 || header.rows != 0 || header.spacing_mm != 0 {
        warnings.push(format!(
            "The .sfv is for monitor versions below 1.15 (planter of {} m, {} rows at {} cm): those values and each unit's load are not imported.",
            decimal(header.width_mm as f64 / 1000.0),
            header.rows,
            decimal(header.spacing_mm as f64 / 10.0)
        ));
    }
    if empty_parts > 0 {
        warnings.push(format!("{empty_parts} parts with fewer than 3 vertices were dropped."));
    }

    // Units with some rate: those without any are not used (the file always
    // carries all four, the unused ones at 0).
    let used: Vec<usize> = (0..4).filter(|&t| zones_in.iter().any(|z| z.rates[t] > 0)).collect();
    if used.is_empty() {
        return Err("the .sfv has no rate in any zone".into());
    }
    let mut products = Vec::with_capacity(used.len());
    for &t in &used {
        let unit = match header.unit[t] {
            0 => "sem/m",
            1 => "kg/ha",
            other => {
                warnings.push(format!("The .sfv does not say which unit {} is in (code {other}): it is left without a unit.", UNITS[t]));
                ""
            }
        };
        products.push(ImportProduct { name: UNITS[t].to_string(), unit: unit.to_string() });
    }
    let capped = zones_in.iter().flat_map(|z| used.iter().map(|&t| z.rates[t])).filter(|&d| d == u16::MAX).count();
    if capped > 0 {
        warnings.push(format!("{capped} rates are at 6553.5, the format's maximum: the original may have been higher."));
    }

    let (pieces, covered) = rebuild(&zones_in);
    if covered > 0 {
        warnings.push(format!(
            "{covered} zones of the .sfv lie entirely inside earlier ones (the monitor never uses them) and were dropped."
        ));
    }
    warnings.push(
        "The .sfv does not store holes: if the original map had holes without a rate, they show up here with the rate of the surrounding zone (as the monitor applies them)."
            .into(),
    );

    let zones: Vec<ImportZone> = zones_in
        .iter()
        .zip(pieces)
        .map(|(z, polygons)| ImportZone { polygons, rates: used.iter().map(|&t| Some(z.rates[t] as f64 / 10.0)).collect() })
        .collect();
    if zones.iter().all(|z| z.polygons.is_empty()) {
        return Err("the .sfv has no valid polygons".into());
    }
    Ok(build_map(name, &products, zones, warnings))
}

/// Number without trailing zeros ("8.4", "52.5", "16").
fn decimal(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Header, zones and number of parts dropped for having fewer than 3
/// vertices.
fn decode(b: &[u8]) -> Result<(Header, Vec<SfvZone>, usize), String> {
    const DAMAGED: &str = "the .sfv is truncated or damaged";
    if b.len() < 32 || &b[0..4] != b"SFV\0" {
        return Err("not a CAS 4500 .sfv (it does not start with \"SFV\")".into());
    }
    let u16a = |o: usize| -> Result<u16, String> {
        b.get(o..o + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or_else(|| DAMAGED.to_string())
    };
    let u32a = |o: usize| -> Result<usize, String> {
        b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize).ok_or_else(|| DAMAGED.to_string())
    };
    let i32a = |o: usize| -> Result<i32, String> {
        b.get(o..o + 4).map(|s| i32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| DAMAGED.to_string())
    };
    let header = Header {
        version: (b[4], b[5]),
        width_mm: u16a(6)?,
        spacing_mm: u16a(10)?,
        rows: u16a(12)?,
        unit: [b[14], b[15], b[16], b[17]],
    };
    let z_count = u16a(26)? as usize;
    let z0 = u32a(28)?;
    if z_count == 0 {
        return Err("the .sfv has no zones".into());
    }
    let mut empty = 0usize;
    let mut zones = Vec::with_capacity(z_count);
    for i in 0..z_count {
        let o = z0.checked_add(20 * i).ok_or(DAMAGED)?;
        let rates = [u16a(o)?, u16a(o + 2)?, u16a(o + 4)?, u16a(o + 6)?];
        let p_count = u16a(o + 14)? as usize;
        let table = u32a(o + 16)?;
        let mut rings = Vec::with_capacity(p_count);
        for p in 0..p_count {
            let e = table.checked_add(8 * p).ok_or(DAMAGED)?;
            let pt_count = u16a(e + 2)? as usize;
            let pts = u32a(e + 4)?;
            if pt_count < 3 {
                empty += 1;
                continue;
            }
            let mut r: Ring = Vec::with_capacity(pt_count + 1);
            for k in 0..pt_count {
                let q = pts.checked_add(8 * k).ok_or(DAMAGED)?;
                r.push((i32a(q)? as f64 / 1e6, i32a(q + 4)? as f64 / 1e6));
            }
            rings.push(closed(&r));
        }
        zones.push(SfvZone { rates, rings });
    }
    Ok((header, zones, empty))
}

/// Polygons of each zone without overlaps, following the monitor's rule (the
/// first zone in the file that contains the point wins), and how many pieces
/// were dropped because an earlier zone covers them.
///
/// Assumes edges do not cross (the zones come from a coverage and share
/// edges): each earlier polygon is either entirely inside or entirely outside
/// each later polygon, so testing one interior point is enough.
fn rebuild(zones: &[SfvZone]) -> (Vec<Vec<Polygon>>, usize) {
    let mut earlier: Vec<Earlier> = Vec::new();
    let mut result = Vec::with_capacity(zones.len());
    let mut covered = 0usize;
    for z in zones {
        let own = rings_to_polygons(z.rings.clone());
        let mut pieces = Vec::new();
        for region in &own {
            for piece in subtract(region, &earlier, 0) {
                if polygon_area_ha(&piece) * 10_000.0 < MIN_AREA_M2 {
                    continue;
                }
                let Some(pt) = inner_point(&piece) else { continue };
                if earlier.iter().any(|p| polygon_contains(pt, &p.poly)) {
                    covered += 1;
                    continue;
                }
                pieces.push(piece);
            }
        }
        for poly in own {
            let pt = inner_point(&poly);
            let area = ring_area_m2(&poly.outer);
            earlier.push(Earlier { poly, pt, area });
        }
        result.push(pieces);
    }
    (result, covered)
}

/// A polygon of an already processed zone, with an interior point (outside
/// its holes) and the area of its outer ring.
struct Earlier {
    poly: Polygon,
    pt: Option<(f64, f64)>,
    area: f64,
}

/// `region` minus the earlier polygons lying inside it: the largest of them
/// become holes and, if any of those has holes of its own (not covered by
/// another earlier zone), those holes go back to `region` as islands.
fn subtract(region: &Polygon, earlier: &[Earlier], depth: usize) -> Vec<Polygon> {
    // Inside = smaller and with its interior point inside `region` (the area
    // check is needed: the centroid of a large zone may fall in a small
    // island).
    let area = ring_area_m2(&region.outer);
    let inside: Vec<usize> = earlier
        .iter()
        .enumerate()
        .filter(|(_, p)| p.area < area && p.pt.is_some_and(|pt| polygon_contains(pt, region)))
        .map(|(i, _)| i)
        .collect();
    // Only those not inside another of the inside ones (if two are equal, the
    // first one is kept).
    let contains = |d: usize, c: usize| -> bool {
        let (pd, pc) = (&earlier[d], &earlier[c]);
        (pd.area > pc.area || (pd.area == pc.area && d < c)) && point_in_ring(pc.pt.unwrap(), &pd.poly.outer)
    };
    let maximal: Vec<usize> = inside.iter().copied().filter(|&c| !inside.iter().any(|&d| d != c && contains(d, c))).collect();

    let mut piece = region.clone();
    piece.holes.extend(maximal.iter().map(|&m| earlier[m].poly.outer.clone()));
    let mut out = vec![piece];
    if depth < MAX_DEPTH {
        for &m in &maximal {
            for h in &earlier[m].poly.holes {
                let island = Polygon { outer: h.clone(), holes: Vec::new() };
                out.extend(subtract(&island, earlier, depth + 1));
            }
        }
    }
    out
}

/// A point inside the polygon and outside its holes. Without holes, the one
/// from [`interior_point`]; otherwise, the middle of the widest span of a
/// horizontal line crossing the polygon (trying several heights). `None` if
/// the polygon has no area (e.g. a hole equal to the outer ring).
fn inner_point(p: &Polygon) -> Option<(f64, f64)> {
    if p.holes.is_empty() {
        if let Some(pt) = interior_point(&p.outer) {
            return Some(pt);
        }
    }
    let rings: Vec<&Ring> = std::iter::once(&p.outer).chain(p.holes.iter()).collect();
    let mut ys: Vec<f64> = rings.iter().flat_map(|r| r.iter().map(|q| q.1)).collect();
    ys.sort_by(f64::total_cmp);
    ys.dedup();
    if ys.len() < 2 {
        return None;
    }
    let middle = (ys[0] + ys[ys.len() - 1]) / 2.0;
    let mut heights: Vec<f64> = ys.windows(2).map(|w| (w[0] + w[1]) / 2.0).collect();
    heights.sort_by(|a, b| (a - middle).abs().total_cmp(&(b - middle).abs()));
    let mut best: Option<(f64, (f64, f64))> = None;
    for &y in heights.iter().take(32) {
        let mut xs = Vec::new();
        for r in &rings {
            let n = r.len();
            for i in 0..n {
                let (a, b) = (r[i], r[(i + 1) % n]);
                if (a.1 > y) != (b.1 > y) {
                    xs.push(a.0 + (y - a.1) * (b.0 - a.0) / (b.1 - a.1));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for pair in xs.as_chunks::<2>().0 {
            let width = pair[1] - pair[0];
            if width > best.map_or(0.0, |m| m.0) {
                best = Some((width, ((pair[0] + pair[1]) / 2.0, y)));
            }
        }
    }
    best.map(|m| m.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rx::native::api::{NativeKind, NativeProduct, NativeRx, NativeZone};
    use crate::rx::native::controlagro_sfv::{encode, write, SfvHeader as HeaderW, SfvZone as ZoneW};
    use crate::rx::read::Attr;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn square(x0: f64, y0: f64, side: f64) -> Ring {
        vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side), (x0, y0)]
    }

    fn temp_dir(name: &str) -> PathBuf {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("bonconverter-sfv-{name}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn area_ha(map: &RxMap) -> f64 {
        map.features.iter().flat_map(|f| f.polygons.iter()).map(polygon_area_ha).sum()
    }

    fn num(a: &Attr) -> Option<f64> {
        match a {
            Attr::Num(v) => Some(*v),
            _ => None,
        }
    }

    /// The row with those rates (the first two columns).
    fn row(map: &RxMap, d: [f64; 2]) -> &crate::rx::read::RxFeature {
        map.features
            .iter()
            .find(|f| {
                num(&f.attrs[0]).is_some_and(|v| (v - d[0]).abs() < 1e-9) && num(&f.attrs[1]).is_some_and(|v| (v - d[1]).abs() < 1e-9)
            })
            .unwrap_or_else(|| panic!("zone {d:?} is missing"))
    }

    fn write_and_read(zones: &[NativeZone], params: &BTreeMap<String, String>, name: &str) -> RxMap {
        let prods = vec![
            NativeProduct { name: "Corn".into(), unit: "sem/m".into(), kind: NativeKind::Seed },
            NativeProduct { name: "MAP".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let out = write(&NativeRx { name: "FIELD1", products: &prods, zones, params }).unwrap();
        let dir = temp_dir(name);
        for f in &out.files {
            std::fs::write(dir.join(&f.rel_path), &f.bytes).unwrap();
        }
        let map = read(&dir.join("FIELD1.sfv")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        map
    }

    /// Zone with a hole + an island in the hole, zone with an empty hole
    /// (lost) and a two-part zone.
    fn test_zones() -> Vec<NativeZone> {
        let hole = square(-57.996, -37.996, 0.002);
        vec![
            NativeZone {
                polygons: vec![Polygon { outer: square(-58.0, -38.0, 0.01), holes: vec![hole.clone()] }],
                rates: vec![Some(3.5), Some(100.0)],
            },
            NativeZone { polygons: vec![Polygon { outer: hole, holes: vec![] }], rates: vec![Some(4.2), Some(120.0)] },
            NativeZone {
                polygons: vec![Polygon { outer: square(-57.99, -38.0, 0.01), holes: vec![square(-57.986, -37.996, 0.002)] }],
                rates: vec![Some(2.0), Some(0.0)],
            },
            NativeZone {
                polygons: vec![
                    Polygon { outer: square(-58.0, -37.99, 0.005), holes: vec![] },
                    Polygon { outer: square(-57.99, -37.99, 0.005), holes: vec![] },
                ],
                rates: vec![Some(3.0), Some(80.0)],
            },
        ]
    }

    #[test]
    fn round_trip_with_the_writer() {
        let zones = test_zones();
        let map = write_and_read(&zones, &BTreeMap::new(), "rt");
        assert_eq!(map.name, "FIELD1");
        assert_eq!(map.columns, ["Dosis Prescrita 1", "Dosis Prescrita 2", "Insumo 1", "Insumo 2", "Unidad 1", "Unidad 2"]);
        assert_eq!(map.features.len(), 4);
        let a = row(&map, [3.5, 100.0]);
        assert_eq!(a.polygons.len(), 1);
        assert_eq!(a.polygons[0].holes.len(), 1, "the hole with an island is rebuilt");
        assert_eq!(a.attrs[2], Attr::Text("Seed 1".into()));
        assert_eq!(a.attrs[3], Attr::Text("Fertilizer 1".into()));
        assert_eq!(a.attrs[4], Attr::Text("sem/m".into()));
        assert_eq!(a.attrs[5], Attr::Text("kg/ha".into()));
        let b = row(&map, [4.2, 120.0]);
        assert_eq!(b.polygons.len(), 1);
        assert!(b.polygons[0].holes.is_empty());
        let c = row(&map, [2.0, 0.0]);
        assert!(c.polygons[0].holes.is_empty(), "the hole without an island is lost");
        let d = row(&map, [3.0, 80.0]);
        assert_eq!(d.polygons.len(), 2);

        // Area: the original plus zone C's lost hole.
        let original: f64 = zones.iter().flat_map(|z| z.polygons.iter()).map(polygon_area_ha).sum::<f64>()
            + ring_area_m2(&square(-57.986, -37.996, 0.002)) / 10_000.0;
        let read_area = area_ha(&map);
        assert!((read_area - original).abs() / original < 0.002, "{read_area} vs {original}");
        assert!(map.warnings.iter().any(|w| w.contains("does not store holes")), "{:?}", map.warnings);
        assert!(!map.warnings.iter().any(|w| w.contains("below 1.15")), "{:?}", map.warnings);
    }

    #[test]
    fn round_trip_old_and_ex_versions() {
        let zones = test_zones();
        let mut params = BTreeMap::new();
        for (k, v) in [("version", "old"), ("ancho_m", "8,4"), ("distancia_cm", "52.5"), ("lineas", "16"), ("carga_sie1", "24"), ("carga_fer1", "29")] {
            params.insert(k.to_string(), v.to_string());
        }
        let old = write_and_read(&zones, &params, "old");
        assert_eq!(old.features.len(), 4);
        assert!(
            old.warnings.iter().any(|w| w.contains("below 1.15") && w.contains("8.4 m") && w.contains("16 rows") && w.contains("52.5 cm")),
            "{:?}",
            old.warnings
        );
        params.clear();
        params.insert("version".into(), "ex".into());
        let ex = write_and_read(&zones, &params, "ex");
        assert_eq!(ex.features.len(), 4);
        assert!((area_ha(&ex) - area_ha(&old)).abs() < 1e-9);
    }

    fn micro(r: &[(f64, f64)]) -> Vec<(i32, i32)> {
        r.iter().map(|&(x, y)| ((x * 1e6).round() as i32, (y * 1e6).round() as i32)).collect()
    }

    fn sfv(zones: Vec<ZoneW>) -> Vec<u8> {
        encode(&HeaderW { width_mm: 0, spacing_mm: 0, rows: 0, units: [0, 0, 1, 1], factors: [1, 0, 1, 0] }, &zones)
    }

    /// Three nested rings (a ⊂ b ⊂ c, smallest first): c has only b as a
    /// hole, not a.
    #[test]
    fn nested_only_the_immediate_hole() {
        let a = square(-58.004, -38.004, 0.002);
        let b = square(-58.006, -38.006, 0.006);
        let c = square(-58.01, -38.01, 0.02);
        let z = |d: u16, r: &Ring| ZoneW { rates: [d, 0, 100, 0], color: 0, parts: vec![micro(&r[..r.len() - 1])] };
        let map = read_bytes(&sfv(vec![z(10, &a), z(20, &b), z(30, &c)]), "x".into()).unwrap();
        assert_eq!(map.features.len(), 3);
        let hc = &row(&map, [3.0, 10.0]).polygons[0].holes;
        assert_eq!(hc.len(), 1);
        assert!((ring_area_m2(&hc[0]) - ring_area_m2(&b)).abs() < 1.0, "the hole is b");
        assert_eq!(row(&map, [2.0, 10.0]).polygons[0].holes.len(), 1);
        // Total area = that of the largest.
        assert!((area_ha(&map) - ring_area_m2(&c) / 1e4).abs() < 1e-6);
        // Only Seed 1 and Fertilizer 1 have rates.
        assert_eq!(map.columns.len(), 6);
    }

    /// Unsorted file: a small zone after a large one that contains it is
    /// covered and dropped.
    #[test]
    fn covered_zone_is_dropped() {
        let large = square(-58.0, -38.0, 0.01);
        let small = square(-57.996, -37.996, 0.002);
        let z = |d: u16, r: &Ring| ZoneW { rates: [d, 0, 0, 0], color: 0, parts: vec![micro(&r[..4])] };
        let map = read_bytes(&sfv(vec![z(30, &large), z(40, &small)]), "x".into()).unwrap();
        assert_eq!(map.features.len(), 1);
        assert!(map.warnings.iter().any(|w| w.contains("were dropped")), "{:?}", map.warnings);
        assert_eq!(map.columns.len(), 3, "a single product");
    }

    /// Zone with two parts (outer + hole, a non-default MHS export mode) and a
    /// larger later zone around it: the first zone's hole goes back to the
    /// outer zone as an island.
    #[test]
    fn zone_with_its_own_hole() {
        let ring = square(-58.004, -38.004, 0.008);
        let hole = square(-58.002, -38.002, 0.004);
        let outside = square(-58.01, -38.01, 0.02);
        let zones = vec![
            ZoneW { rates: [20, 0, 0, 0], color: 0, parts: vec![micro(&ring[..4]), micro(&hole[..4])] },
            ZoneW { rates: [30, 0, 0, 0], color: 0, parts: vec![micro(&outside[..4])] },
        ];
        let map = read_bytes(&sfv(zones), "x".into()).unwrap();
        let f2: Vec<&Polygon> = map.features.iter().filter(|f| num(&f.attrs[0]) == Some(2.0)).flat_map(|f| f.polygons.iter()).collect();
        assert_eq!(f2.len(), 1);
        assert_eq!(f2[0].holes.len(), 1);
        let f3: Vec<&Polygon> = map.features.iter().filter(|f| num(&f.attrs[0]) == Some(3.0)).flat_map(|f| f.polygons.iter()).collect();
        assert_eq!(f3.len(), 2, "the outer one and the island in the hole");
        assert!((area_ha(&map) - ring_area_m2(&outside) / 1e4).abs() < 1e-6);
    }

    #[test]
    fn damaged_or_foreign_file() {
        assert!(read_bytes(b"hello", "x".into()).is_err());
        let z = ZoneW { rates: [10, 0, 0, 0], color: 0, parts: vec![micro(&square(0.0, 0.0, 0.01)[..4])] };
        let b = sfv(vec![z]);
        let e = read_bytes(&b[..b.len() - 4], "x".into()).unwrap_err();
        assert!(e.contains("damaged"), "{e}");
    }

    // ---------------------------------------------------------------------
    // Field files: set BONCONVERTER_SAMPLES to a folder with sample files and
    // run with `-- --ignored`.

    /// Reads the file, prints a summary and checks the reconstruction is a
    /// coverage: each point of a grid over the field falls in at most one
    /// piece, and it is the piece of the first zone in the file that contains
    /// it (the monitor's rule).
    fn check_sample(path: &Path, seeds: (f64, f64), kg: (f64, f64)) {
        let b = std::fs::read(path).unwrap();
        let map = read(path).unwrap();
        let (_, zones, _) = decode(&b).unwrap();
        assert!(!zones.is_empty());
        println!("{} zones in the file, {} rows, {:.2} ha", zones.len(), map.features.len(), area_ha(&map));
        println!("  columns {:?}", map.columns);
        for f in &map.features {
            let holes: usize = f.polygons.iter().map(|p| p.holes.len()).sum();
            println!(
                "  {:?}: {} parts, {holes} holes, {:.2} ha",
                f.attrs.iter().filter_map(num).collect::<Vec<_>>(),
                f.polygons.len(),
                f.polygons.iter().map(polygon_area_ha).sum::<f64>()
            );
        }
        for w in &map.warnings {
            println!("  warning: {w}");
        }
        assert!(area_ha(&map) > 0.0);
        let n = map.columns.len() / 3;
        for f in &map.features {
            for (i, a) in f.attrs[..n].iter().enumerate() {
                let v = num(a).unwrap();
                let unit = f.attrs[2 * n + i].clone();
                let (lo, hi) = if unit == Attr::Text("sem/m".into()) { seeds } else { kg };
                assert!(v >= lo && v <= hi, "rate {v} outside [{lo}, {hi}]");
            }
        }

        // Coverage.
        let rings: Vec<&Ring> = zones.iter().flat_map(|z| z.rings.iter()).collect();
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for r in &rings {
            for &(x, y) in r.iter() {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
        }
        let pieces: Vec<(usize, &Polygon)> =
            map.features.iter().enumerate().flat_map(|(i, f)| f.polygons.iter().map(move |p| (i, p))).collect();
        let k = 120;
        let (mut inside, mut wrong) = (0, 0);
        for i in 0..k {
            for j in 0..k {
                let pt = (x0 + (x1 - x0) * (i as f64 + 0.37) / k as f64, y0 + (y1 - y0) * (j as f64 + 0.61) / k as f64);
                let hits: Vec<usize> = pieces.iter().filter(|(_, p)| polygon_contains(pt, p)).map(|(f, _)| *f).collect();
                let first = zones.iter().find(|z| z.rings.iter().any(|r| point_in_ring(pt, r)));
                match first {
                    None => assert!(hits.is_empty(), "{pt:?} is outside everything but inside a piece"),
                    Some(z) => {
                        inside += 1;
                        if hits.len() != 1 {
                            wrong += 1;
                            continue;
                        }
                        let f = &map.features[hits[0]];
                        let d: Vec<f64> = f.attrs[..n].iter().filter_map(num).collect();
                        let expected: Vec<f64> =
                            (0..4).filter(|&t| zones.iter().any(|z| z.rates[t] > 0)).map(|t| z.rates[t] as f64 / 10.0).collect();
                        if d != expected {
                            wrong += 1;
                        }
                    }
                }
            }
        }
        println!("  coverage: {inside} points inside, {wrong} wrongly assigned");
        // A few points may fall right on a shared edge.
        assert!(wrong * 1000 <= inside, "{wrong} of {inside}");
    }

    #[test]
    #[ignore]
    fn sfv_samples() {
        for path in super::super::sample_files("sfv") {
            check_sample(&path, (1.0, 10.0), (10.0, 500.0));
        }
    }
}
