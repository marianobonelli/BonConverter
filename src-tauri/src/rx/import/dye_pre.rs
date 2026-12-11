//! Reader for the D&E `.pre` prescription (Terra 5100/5200, Aqua 6100/6200,
//! Nitro 7200): the inverse of [`crate::rx::native::dye_pre`].
//!
//! It is a north-up grid of square cells of `trocha` (track width) meters.
//! The header (96 bytes, with text labels) stores the north and west edges of
//! the grid as `DDMM.mmm × 1000` with the sign flipped (south and west
//! positive, `f32`), columns, rows, the cell side, the meters per minute of
//! latitude and of longitude (integers) and the channel count (0 = a single
//! one). Then, per row (north to south), per column (west to east) and per
//! channel, a little-endian `i16` with the integer rate; 0 = no rate. The
//! byte-level layout is documented in the writer.
//!
//! Cell placement: meters are converted to degrees the same way as the
//! writer and D&E Visual Map: 111 320 m per degree of latitude and
//! `round(cos(lat) × 111 320)` per degree of longitude, with the latitude of
//! the field's north edge (the grid's minus the 2 margin cells). The
//! header's `[LAT]`/`[LONG]` fields hold those same values but rounded to
//! whole meters per minute (1855 instead of 1855.33): using them would shift
//! the grid by up to 0.03 % (a couple of meters at the edge of a large
//! field), so they are only used as a check.
//!
//! What is lost or assumed when reading:
//! - The file stores no name, products, units or machine type. With two
//!   channels the Terra is assumed (channel 1 seed in thousand seeds/ha,
//!   channel 2 fertilizer in kg/ha: it is the only one with two channels).
//!   With a single channel, kg/ha (Nitro; Terra files always have both
//!   channels): if it was for an Aqua the number is the same but in l/ha, and
//!   a warning says so.
//! - Cells that fall in no zone carry the "fallback rate", which may be
//!   non-zero (Visual Map asks for one per channel; BonConverter defaults to
//!   the average). If the whole grid border (always margin) has the same
//!   non-zero rate, it is taken as the fallback rate and the cells with that
//!   rate connected to the border are removed as "outside the field". The
//!   enclosed ones (holes, or a zone with the same rate) cannot be told apart
//!   and keep that rate, with a warning.
//! - The outline is stair-stepped by one cell (rasterized by the writer),
//!   and rates are integers.

use std::path::Path;

use super::raster::{self, RateGrid};
use super::{build_map, ImportProduct};
use crate::rx::read::RxMap;

/// Meters per degree of latitude used by Visual Map and the writer.
const M_PER_DEGREE: f64 = 111_320.0;
/// Margin cells the writer leaves around the field.
const MARGIN: usize = 2;
const HEADER_LEN: usize = 96;

/// Header labels with their offsets.
const LABELS: [(usize, &[u8]); 7] = [
    (0, b"[LATITUD] = "),
    (16, b"[LONGITUD] = "),
    (33, b"[ANCHO] = "),
    (45, b"[ALTO] = "),
    (56, b"[CUADRADO] = "),
    (71, b"[LAT] = "),
    (81, b"[LONG] = "),
];

/// The decoded file.
struct Pre {
    /// North and west edges of the grid, in degrees (lat < 0 in the south).
    lat0: f64,
    lon0: f64,
    columns: usize,
    rows: usize,
    track: f64,
    m_lat_min: i16,
    m_lon_min: i16,
    channels: usize,
    /// Row (north → south), column (west → east), channel.
    cells: Vec<i16>,
    /// Extra bytes after the grid.
    extra: usize,
}

pub fn read(path: &Path) -> Result<RxMap, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let name = path.file_stem().map(|s| s.to_string_lossy().trim().to_string()).unwrap_or_default();
    read_bytes(&bytes, name)
}

fn decode(b: &[u8]) -> Result<Pre, String> {
    if b.len() < HEADER_LEN {
        return Err("the .pre is incomplete (it does not even hold the header).".into());
    }
    for (off, label) in LABELS {
        if &b[off..off + label.len()] != label {
            let text = String::from_utf8_lossy(label);
            return Err(format!("this does not look like a D&E .pre: \"{}\" is missing from the header.", text.trim()));
        }
    }
    let f32_at = |o: usize| f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
    let i16_at = |o: usize| i16::from_le_bytes([b[o], b[o + 1]]);

    let (lat_raw, lon_raw) = (f32_at(12), f32_at(29));
    if !lat_raw.is_finite() || !lon_raw.is_finite() {
        return Err("the .pre has invalid coordinates in the header.".into());
    }
    let (lat0, lon0) = (pre_degrees(lat_raw), pre_degrees(lon_raw));
    if !(-90.0..=90.0).contains(&lat0) || !(-180.0..=180.0).contains(&lon0) {
        return Err(format!("the .pre has coordinates out of range (lat {lat0:.5}, lon {lon0:.5})."));
    }
    let (columns, rows, track) = (i16_at(43), i16_at(54), i16_at(69));
    if columns <= 0 || rows <= 0 {
        return Err(format!("the .pre says the grid is {columns} × {rows} cells."));
    }
    if track <= 0 {
        return Err(format!("the .pre says the cells are {track} m wide."));
    }
    let channels = if b[95] == 0 { 1 } else { b[95] as usize };
    let (columns, rows) = (columns as usize, rows as usize);
    let n = rows * columns * channels;
    let data = &b[HEADER_LEN..];
    if data.len() < n * 2 {
        return Err(format!(
            "the .pre is incomplete: the grid of {columns} × {rows} cells and {channels} channel(s) \
             needs {} bytes and there are {}.",
            n * 2,
            data.len()
        ));
    }
    let cells = data[..n * 2].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    Ok(Pre {
        lat0,
        lon0,
        columns,
        rows,
        track: track as f64,
        m_lat_min: i16_at(79),
        m_lon_min: i16_at(90),
        channels,
        cells,
        extra: data.len() - n * 2,
    })
}

/// `DDMM.mmm × 1000` with the sign flipped → degrees.
fn pre_degrees(v: f32) -> f64 {
    let ddmm = v as f64 / 1000.0;
    let dd = (ddmm / 100.0).floor();
    -(dd + (ddmm - dd * 100.0) / 60.0)
}

fn rates_text(v: &[i16]) -> String {
    v.iter().map(i16::to_string).collect::<Vec<_>>().join(" / ")
}

fn read_bytes(bytes: &[u8], name: String) -> Result<RxMap, String> {
    let pre = decode(bytes)?;
    let mut warnings = Vec::new();
    if pre.extra > 0 {
        warnings.push(format!("The .pre has {} extra bytes after the grid: they were ignored.", pre.extra));
    }

    let (rows, cols, k) = (pre.rows, pre.columns, pre.channels);
    let t = pre.track;

    // Meters per degree of longitude as the writer computes them: with the
    // latitude of the field's north edge (the grid's minus the margin).
    let field_north_lat = pre.lat0 - MARGIN as f64 * t / M_PER_DEGREE;
    let m_lon = ((field_north_lat.to_radians()).cos() * M_PER_DEGREE).round_ties_even();
    if m_lon < 1.0 {
        return Err("the .pre is too close to the pole to place the grid.".into());
    }
    let expected_m_lat = (M_PER_DEGREE / 60.0).round_ties_even() as i64;
    let expected_m_lon = (m_lon / 60.0).round_ties_even() as i64;
    if (pre.m_lat_min as i64 - expected_m_lat).abs() > 1 || (pre.m_lon_min as i64 - expected_m_lon).abs() > 1 {
        warnings.push(format!(
            "The header says {} × {} meters per minute (lat × lon) and the location gives {expected_m_lat} × \
             {expected_m_lon}: the location was used; check that the map falls on the field.",
            pre.m_lat_min, pre.m_lon_min
        ));
    }

    // Outside: 0 in every channel, plus the fallback rate if detected.
    let cell = |i: usize| &pre.cells[i * k..(i + 1) * k];
    let mut outside: Vec<bool> = (0..rows * cols).map(|i| cell(i).iter().all(|&v| v <= 0)).collect();
    let border: Vec<usize> = (0..rows * cols)
        .filter(|&i| {
            let (r, c) = (i / cols, i % cols);
            r == 0 || c == 0 || r == rows - 1 || c == cols - 1
        })
        .collect();
    let fallback = cell(border[0]).to_vec();
    let even_border = border.iter().all(|&i| cell(i) == fallback.as_slice());
    if even_border && fallback.iter().any(|&v| v > 0) {
        let is_fallback: Vec<bool> = (0..rows * cols).map(|i| cell(i) == fallback.as_slice()).collect();
        let total_fallback = is_fallback.iter().filter(|&&r| r).count();
        // Flood fill from the border (4-neighbors) through the fallback cells.
        let mut seen = vec![false; rows * cols];
        let mut stack: Vec<usize> = border.clone();
        for &i in &border {
            seen[i] = true;
        }
        let mut removed = 0usize;
        while let Some(i) = stack.pop() {
            outside[i] = true;
            removed += 1;
            let (r, c) = (i / cols, i % cols);
            let mut neighbor = |j: usize| {
                if !seen[j] && is_fallback[j] {
                    seen[j] = true;
                    stack.push(j);
                }
            };
            if r > 0 {
                neighbor(i - cols);
            }
            if r + 1 < rows {
                neighbor(i + cols);
            }
            if c > 0 {
                neighbor(i - 1);
            }
            if c + 1 < cols {
                neighbor(i + 1);
            }
        }
        if removed == rows * cols {
            // The whole grid has the same rate: a single-rate field with the
            // fallback at the average. There is no way to see the outline.
            for r in 0..rows {
                for c in 0..cols {
                    let inside = r >= MARGIN && c >= MARGIN && r + MARGIN < rows && c + MARGIN < cols;
                    outside[r * cols + c] = !inside;
                }
            }
            warnings.push(format!(
                "The whole grid has the same rate ({}): the .pre does not tell the field apart from its \
                 surroundings; the grid without the {MARGIN}-cell margin was used.",
                rates_text(&fallback)
            ));
        } else {
            warnings.push(format!(
                "The cells around the field have rate {} (the .pre's fallback rate): they were taken as \
                 outside the field.",
                rates_text(&fallback)
            ));
            let enclosed = total_fallback - removed;
            if enclosed > 0 {
                warnings.push(format!(
                    "{enclosed} cells ({:.2} ha) inside the field have the fallback rate: they may be holes \
                     (the .pre does not tell them apart) and were kept with that rate.",
                    enclosed as f64 * t * t / 10_000.0
                ));
            }
        }
    }

    let negative = pre.cells.iter().filter(|&&v| v < 0).count();
    if negative > 0 {
        warnings.push(format!("{negative} negative rates were taken as no rate."));
    }

    // Grid with row 0 = south (row 0 in the file is the northern one).
    let mut rates = vec![None; rows * cols * k];
    let mut used = vec![false; k];
    for f in 0..rows {
        let r = rows - 1 - f;
        for c in 0..cols {
            let i = f * cols + c;
            if outside[i] {
                continue;
            }
            for (p, &v) in cell(i).iter().enumerate() {
                if v > 0 {
                    rates[(r * cols + c) * k + p] = Some(v as f64);
                    used[p] = true;
                }
            }
        }
    }

    // Units: the file does not say which machine it is for (see the module
    // header).
    let units: Vec<&str> = match k {
        1 => {
            if used[0] {
                warnings.push(
                    "The .pre does not say which machine it is for: the rate was taken in kg/ha (Nitro); if it \
                     is for an Aqua, it is the same rate in l/ha."
                        .into(),
                );
            }
            vec!["kg/ha"]
        }
        2 => vec!["miles sem/ha", "kg/ha"],
        _ => {
            warnings.push(format!(
                "The .pre has {k} channels (D&E uses up to 2): the unit of each one is unknown, check it."
            ));
            vec![""; k]
        }
    };

    // Only the channels with some rate.
    let used_channels: Vec<usize> = (0..k).filter(|&p| used[p]).collect();
    if used_channels.is_empty() {
        return Err("the .pre has no cell with a rate.".into());
    }
    let products: Vec<ImportProduct> =
        used_channels.iter().map(|&p| ImportProduct { name: String::new(), unit: units[p].to_string() }).collect();
    let n = used_channels.len();
    let mut used_rates = Vec::with_capacity(rows * cols * n);
    for i in 0..rows * cols {
        used_rates.extend(used_channels.iter().map(|&p| rates[i * k + p]));
    }

    let cell_lat = t / M_PER_DEGREE;
    let cell_lon = t / m_lon;
    let grid = RateGrid {
        west: pre.lon0,
        south: pre.lat0 - rows as f64 * cell_lat,
        cell_lon,
        cell_lat,
        width: cols,
        height: rows,
        products: n,
        rates: used_rates,
    };
    let zones = raster::zones(&grid);
    warnings.push(format!("Grid of {cols} × {rows} cells of {} m.", pre.track));
    Ok(build_map(name, &products, zones, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rx::geom::{polygon_area_ha, polygon_contains, Polygon};
    use crate::rx::native::api::{NativeKind, NativeProduct, NativeRx, NativeZone};
    use crate::rx::read::Attr;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    fn square(x0: f64, y0: f64, side: f64) -> Polygon {
        Polygon { outer: vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side)], holes: vec![] }
    }

    fn params(track: &str, outside: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("trocha".to_string(), track.to_string()), ("fuera".to_string(), outside.to_string())])
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("bonconv_dye_pre_{name}_{}_{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes with the native writer and reads with this reader.
    fn round_trip(rx: &NativeRx, name: &str) -> RxMap {
        let out = crate::rx::native::dye_pre::write(rx).unwrap();
        let dir = temp_dir(name);
        let path = dir.join(&out.files[0].rel_path);
        std::fs::write(&path, &out.files[0].bytes).unwrap();
        let map = read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        map
    }

    fn rate(map: &RxMap, f: usize, p: usize) -> Option<f64> {
        map.features[f].attrs[p].as_f64()
    }

    fn feature_area(map: &RxMap, f: usize) -> f64 {
        map.features[f].polygons.iter().map(polygon_area_ha).sum()
    }

    fn total_area(map: &RxMap) -> f64 {
        (0..map.features.len()).map(|f| feature_area(map, f)).sum()
    }

    /// Feature with these rates (in product order).
    fn find(map: &RxMap, d: &[f64]) -> Option<usize> {
        let n = d.len();
        (0..map.features.len()).find(|&f| (0..n).all(|p| rate(map, f, p) == Some(d[p])))
    }

    fn contains(map: &RxMap, f: usize, pt: (f64, f64)) -> bool {
        map.features[f].polygons.iter().any(|p| polygon_contains(pt, p))
    }

    #[test]
    fn ddmm_coordinate() {
        assert!((pre_degrees(3_822_500.0) - -38.375).abs() < 1e-9);
        assert!((pre_degrees(5_830_000.0) - -58.5).abs() < 1e-9);
    }

    #[test]
    fn one_channel_with_hole_and_zero_outside() {
        let products = [NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let mut with_hole = square(-60.0, -35.002, 0.002);
        let hole = vec![(-59.9995, -35.0015), (-59.9985, -35.0015), (-59.9985, -35.0005), (-59.9995, -35.0005)];
        with_hole.holes.push(hole.clone());
        let zones = [
            NativeZone { polygons: vec![with_hole.clone()], rates: vec![Some(100.0)] },
            NativeZone { polygons: vec![square(-59.998, -35.002, 0.002)], rates: vec![Some(200.0)] },
        ];
        let p = params("2", "cero");
        let rx = NativeRx { name: "L1", products: &products, zones: &zones, params: &p };
        let map = round_trip(&rx, "one");

        assert_eq!(map.name, "L1");
        assert_eq!(map.columns, ["Dosis Prescrita 1", "Insumo 1", "Unidad 1"]);
        assert_eq!(map.features.len(), 2);
        assert_eq!(map.features[0].attrs[2], Attr::Text("kg/ha".into()));
        assert!(map.warnings.iter().any(|w| w.contains("Aqua")));
        assert!(!map.warnings.iter().any(|w| w.contains("fallback")));

        let a = find(&map, &[100.0]).expect("zone of 100");
        let b = find(&map, &[200.0]).expect("zone of 200");
        // Areas against the original (2 m cells on ~180 m sides). The writer
        // extends the zones to the border cells they touch (up to one cell
        // outwards and into the hole), so there is some excess: the zone with
        // the hole comes out ~5 % larger.
        let area_a = polygon_area_ha(&with_hole);
        let area_b = polygon_area_ha(&zones[1].polygons[0]);
        assert!((feature_area(&map, a) - area_a).abs() / area_a < 0.08, "{} vs {area_a}", feature_area(&map, a));
        assert!((feature_area(&map, b) - area_b).abs() / area_b < 0.05, "{} vs {area_b}", feature_area(&map, b));
        // The hole is still a hole.
        assert_eq!(map.features[a].polygons.iter().map(|p| p.holes.len()).sum::<usize>(), 1);
        // Placement: each zone's center falls in its zone and the hole's
        // center in none.
        assert!(contains(&map, a, (-59.9999, -35.0001)));
        assert!(contains(&map, b, (-59.997, -35.001)));
        assert!(!contains(&map, a, (-59.999, -35.001)) && !contains(&map, b, (-59.999, -35.001)));
        assert!(!contains(&map, a, (-60.0002, -35.001)), "the margin stays outside");
    }

    #[test]
    fn terra_two_channels_with_average_fallback() {
        let products = [
            NativeProduct { name: "Corn".into(), unit: "miles sem/ha".into(), kind: NativeKind::Seed },
            NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let mut with_hole = square(-60.0, -35.002, 0.002);
        let hole = vec![(-59.9995, -35.0015), (-59.9985, -35.0015), (-59.9985, -35.0005), (-59.9995, -35.0005)];
        with_hole.holes.push(hole.clone());
        let zones = [
            NativeZone { polygons: vec![with_hole.clone()], rates: vec![Some(70.0), Some(100.0)] },
            NativeZone { polygons: vec![square(-59.998, -35.002, 0.002)], rates: vec![Some(82.0), Some(160.0)] },
        ];
        let p = params("2", "promedio");
        let rx = NativeRx { name: "L2", products: &products, zones: &zones, params: &p };
        let map = round_trip(&rx, "two");

        assert_eq!(map.columns.len(), 6);
        assert_eq!(map.features[0].attrs[4], Attr::Text("miles sem/ha".into()));
        assert_eq!(map.features[0].attrs[5], Attr::Text("kg/ha".into()));
        assert!(map.warnings.iter().any(|w| w.contains("fallback rate")), "{:?}", map.warnings);
        assert!(map.warnings.iter().any(|w| w.contains("may be holes")), "{:?}", map.warnings);

        let a = find(&map, &[70.0, 100.0]).expect("zone A");
        let b = find(&map, &[82.0, 160.0]).expect("zone B");
        // The hole kept the fallback (the average): a third zone.
        assert_eq!(map.features.len(), 3);
        let h = (0..3).find(|&f| f != a && f != b).unwrap();
        assert!(contains(&map, h, (-59.999, -35.001)));
        let rh = (rate(&map, h, 0).unwrap(), rate(&map, h, 1).unwrap());
        assert!(rh.0 > 70.0 && rh.0 < 82.0 && rh.1 > 100.0 && rh.1 < 160.0, "{rh:?}");
        // The margin is not included: total area ≈ the two squares (hole
        // included).
        let total = polygon_area_ha(&square(-60.0, -35.002, 0.002)) * 2.0;
        assert!((total_area(&map) - total).abs() / total < 0.05, "{} vs {total}", total_area(&map));
        assert!(!contains(&map, a, (-60.0002, -35.001)));
    }

    #[test]
    fn terra_fertilizer_only_drops_the_empty_channel() {
        let products = [
            NativeProduct { name: "Seed".into(), unit: "miles sem/ha".into(), kind: NativeKind::Seed },
            NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let zones = [
            NativeZone { polygons: vec![square(-60.0, -35.001, 0.001)], rates: vec![None, Some(100.0)] },
            NativeZone { polygons: vec![square(-59.999, -35.001, 0.001)], rates: vec![None, Some(150.0)] },
        ];
        let p = params("5", "cero");
        let rx = NativeRx { name: "FERTONLY", products: &products, zones: &zones, params: &p };
        let map = round_trip(&rx, "fertonly");
        assert_eq!(map.columns, ["Dosis Prescrita 1", "Insumo 1", "Unidad 1"]);
        assert_eq!(map.features[0].attrs[2], Attr::Text("kg/ha".into()));
        assert!(find(&map, &[100.0]).is_some() && find(&map, &[150.0]).is_some());
    }

    #[test]
    fn single_rate_with_average_takes_the_grid_without_margin() {
        let products = [NativeProduct { name: "Spray".into(), unit: "l/ha".into(), kind: NativeKind::Other }];
        let zones = [NativeZone { polygons: vec![square(-60.0, -35.002, 0.002)], rates: vec![Some(80.0)] }];
        let p = params("4", "promedio");
        let rx = NativeRx { name: "U", products: &products, zones: &zones, params: &p };
        let map = round_trip(&rx, "single");
        assert_eq!(map.features.len(), 1);
        assert_eq!(rate(&map, 0, 0), Some(80.0));
        assert!(map.warnings.iter().any(|w| w.contains("same rate")));
        let total = polygon_area_ha(&zones[0].polygons[0]);
        assert!((total_area(&map) - total).abs() / total < 0.1, "{} vs {total}", total_area(&map));
    }

    #[test]
    fn errors() {
        assert!(read_bytes(b"[LATITUD] = ", "x".into()).is_err());
        let products = [NativeProduct { name: "x".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let zones = [NativeZone { polygons: vec![square(-60.0, -35.001, 0.001)], rates: vec![Some(1.0)] }];
        let p = params("10", "cero");
        let rx = NativeRx { name: "E", products: &products, zones: &zones, params: &p };
        let mut b = crate::rx::native::dye_pre::write(&rx).unwrap().files.remove(0).bytes;
        // Valid, with extra bytes: it is read with a warning.
        let mut long = b.clone();
        long.extend_from_slice(&[0, 0, 0]);
        let m = read_bytes(&long, "E".into()).unwrap();
        assert!(m.warnings.iter().any(|w| w.contains("extra bytes")));
        // Truncated.
        assert!(read_bytes(&b[..b.len() - 2], "E".into()).is_err());
        // Broken label.
        b[17] = b'X';
        assert!(read_bytes(&b, "E".into()).unwrap_err().contains("LONGITUD"));
    }
}
