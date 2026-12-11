//! `.pre` prescriptions for D&E (Terra 5100/5200, Aqua 6100/6200, Nitro
//! 7200), the file Visual Map (2.6.x) produces.
//!
//! It is a north-up **grid** of square cells `trocha` metres wide (the
//! "ancho de trocha" Visual Map asks for), with a 96-byte header of text
//! labels followed, per row (north to south) and per column (west to east),
//! by one little-endian `i16` per channel. No compression, no encryption
//! and no checksum.
//!
//! ```text
//! off  len   content
//!   0   12    "[LATITUD] = "
//!  12    4    f32: latitude of the north edge, -lat as DDMM.mmm × 1000 (south > 0)
//!  16   13    "[LONGITUD] = "
//!  29    4    f32: longitude of the west edge, -lon as DDMM.mmm × 1000 (west > 0)
//!  33   10    "[ANCHO] = "
//!  43    2    i16: columns (west → east)
//!  45    9    "[ALTO] = "
//!  54    2    i16: rows (north → south)
//!  56   13    "[CUADRADO] = "
//!  69    2    i16: cell side in metres (the trocha)
//!  71    8    "[LAT] = "
//!  79    2    i16: metres per minute of latitude = 1855
//!  81    9    "[LONG] = "
//!  90    2    i16: metres per minute of longitude at the field's north edge
//!  92    3    0, 0, 0
//!  95    1    u8: channels (0 if there is only one)
//!  96    …    rows × columns × channels × i16 (integer rate; 0 = no rate)
//! ```
//!
//! Grid geometry: 111 320 m per degree of latitude; metres per degree of
//! longitude = round(cos(north edge) × 111 320); rows and columns =
//! floor(side / trocha) + 4 (two margin cells on every side). Each cell
//! takes the rate of the zone that contains its centre.
//!
//! Units this writer expects (rates arrive already converted by the profile
//! and are rounded to integers because the file only holds integers):
//! - Seed (Terra, channel 1): **thousands of seeds/ha** (70,000 seeds/ha → 70).
//!   If it still arrives in "sem/ha", it is divided by 1000 with a warning.
//! - Fertilizer (Terra channel 2, Nitro): kg/ha. Spraying (Aqua): l/ha.

use super::api::*;

/// Metres per degree of latitude.
const M_PER_DEGREE: f64 = 111_320.0;
/// Margin cells around the field (2 per side: rows and columns =
/// Int(side / trocha) + 4).
const MARGIN: i64 = 2;
/// Above 480 rows or columns the grid is too large for some consoles.
const MAX_CONSOLE_CELLS: i64 = 480;

pub const PARAMS: &[Param] = &[
    Param {
        id: "trocha",
        label: "Swath width (cell side)",
        unit: "m",
        default: "20",
        choices: &[],
        help: "Whole metres. It is the \"ancho de trocha\" Visual Map asks for: use the machine's \
               working width. The map is stored as a grid of cells of that side; for large \
               fields raise it so the grid stays within 480 cells per side.",
    },
    Param {
        id: "fuera",
        label: "Rate outside the zones",
        unit: "",
        default: "promedio",
        choices: &[("promedio", "Field average"), ("cero", "Zero (do not apply)")],
        help: "Visual Map calls it \"dosis de reguardo\": the rate left in the grid cells that \
               fall in no zone (around the field and in the holes).",
    },
];

/// Computed header (the tests use it too).
#[derive(Clone, Debug, PartialEq)]
struct Grid {
    /// North and west edges of the grid, in degrees (lat < 0 in the south).
    lat0: f64,
    lon0: f64,
    rows: i64,
    cols: i64,
    trocha: i64,
    /// Metres per degree of longitude, integer.
    m_per_deg_lon: i64,
}

pub fn write(rx: &NativeRx) -> Result<NativeOutput, String> {
    write_opts(rx, true)
}

/// `extend_edges`: cells whose centre is outside every zone but that touch
/// one (centre closer than half a diagonal) take the rate of the nearest
/// zone. Visual Map does not do this (it only looks at the cell centre), so
/// along the field's edges it leaves a strip of up to half a trocha with the
/// outside rate; tests turn it off to check the centre-only assignment.
fn write_opts(rx: &NativeRx, extend_edges: bool) -> Result<NativeOutput, String> {
    let mut warnings = Vec::new();

    let channels = rx.products.len();
    if channels == 0 {
        return Err("the prescription has no products".into());
    }
    if channels > 2 {
        return Err(format!(
            "the D&E .pre supports up to 2 channels (Terra: seed and fertilizer) and the \
             prescription has {channels} products"
        ));
    }

    let trocha_raw = param_f64(rx, "trocha")?;
    if !trocha_raw.is_finite() || !(1.0..=1000.0).contains(&trocha_raw) {
        return Err(format!("the swath width must be between 1 and 1000 m (got {trocha_raw})"));
    }
    let trocha = trocha_raw.round() as i64;
    if (trocha_raw - trocha as f64).abs() > 1e-9 {
        warnings.push(format!(
            "The .pre stores the swath width in whole metres: {trocha} m was used instead of {trocha_raw} m."
        ));
    }
    let outside_average = match rx.params.get("fuera").map(|s| s.trim()).unwrap_or("promedio") {
        "" | "promedio" => true,
        "cero" => false,
        other => return Err(format!("unknown \"rate outside the zones\" option: \"{other}\"")),
    };

    // Factor per product to bring the rate to the channel's unit.
    let mut factor = vec![1.0; channels];
    for (i, p) in rx.products.iter().enumerate() {
        let u = p.unit.trim().to_lowercase();
        if p.kind == NativeKind::Seed {
            if u == "sem/ha" {
                factor[i] = 0.001;
                warnings.push(format!(
                    "\"{}\": the monitor expects thousands of seeds/ha; the rate was divided by 1000.",
                    product_name(p)
                ));
            } else if u != "miles sem/ha" {
                warnings.push(format!(
                    "\"{}\": the Terra's seed channel is in thousands of seeds/ha and the rate \
                     came in \"{}\"; check the profile.",
                    product_name(p),
                    p.unit
                ));
            }
        }
    }

    // Polygons with their bounding box, so not every one is checked for
    // every cell.
    let mut polys: Vec<ZonePoly> = Vec::new();
    for (zi, z) in rx.zones.iter().enumerate() {
        for p in &z.polygons {
            if p.outer.len() < 3 {
                continue;
            }
            let mut rings = vec![p.outer.clone()];
            rings.extend(p.holes.iter().filter(|h| h.len() >= 3).cloned());
            let mut bbox = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for &(x, y) in &p.outer {
                bbox.0 = bbox.0.min(x);
                bbox.1 = bbox.1.min(y);
                bbox.2 = bbox.2.max(x);
                bbox.3 = bbox.3.max(y);
            }
            polys.push(ZonePoly { zone: zi, rings, bbox });
        }
    }
    if polys.is_empty() {
        return Err("the prescription has no polygons".into());
    }
    let bbox = polys.iter().fold((f64::MAX, f64::MAX, f64::MIN, f64::MIN), |c, p| {
        (c.0.min(p.bbox.0), c.1.min(p.bbox.1), c.2.max(p.bbox.2), c.3.max(p.bbox.3))
    });
    if !(-90.0..=90.0).contains(&bbox.1) || !(-90.0..=90.0).contains(&bbox.3) {
        return Err("the coordinates do not look like WGS84 (latitude out of range)".into());
    }

    let g = grid(bbox, trocha);
    if g.rows > i16::MAX as i64 || g.cols > i16::MAX as i64 {
        return Err(format!(
            "the grid would be {} × {} cells, more than the file can hold: raise the swath width",
            g.cols, g.rows
        ));
    }
    if g.rows > MAX_CONSOLE_CELLS || g.cols > MAX_CONSOLE_CELLS {
        // Suggested width: max(width, height) / 476 (480 minus the margin).
        let (width_m, height_m) = sides_m(bbox);
        let suggested = (width_m.max(height_m) / (MAX_CONSOLE_CELLS - 2 * MARGIN) as f64).ceil();
        warnings.push(format!(
            "The grid is {} × {} cells: more than 480 per side is too large for some consoles. \
             Use a swath width of at least {suggested} m.",
            g.cols, g.rows
        ));
    }

    // Zone of each cell (by its centre).
    let (rows, cols) = (g.rows as usize, g.cols as usize);
    let mut cell_zone: Vec<Option<usize>> = vec![None; rows * cols];
    for f in 0..rows {
        let y = centre_lat(&g, f as i64);
        let xs: Vec<f64> = (0..cols).map(|c| centre_lon(&g, c as i64)).collect();
        for p in polys.iter().filter(|p| y >= p.bbox.1 && y <= p.bbox.3) {
            let crossings = p.crossings(y);
            if crossings.is_empty() {
                continue;
            }
            for (c, &x) in xs.iter().enumerate() {
                let cell = &mut cell_zone[f * cols + c];
                if cell.is_none() && x >= p.bbox.0 && x <= p.bbox.2 {
                    // Even-odd rule with all rings: holes stay outside.
                    let left = crossings.partition_point(|&cx| cx < x);
                    if left % 2 == 1 {
                        *cell = Some(p.zone);
                    }
                }
            }
        }
    }

    if extend_edges {
        let half_diag = trocha as f64 * std::f64::consts::FRAC_1_SQRT_2;
        let m_lon = g.m_per_deg_lon as f64;
        let mut extra = Vec::new();
        for f in 0..rows {
            for c in 0..cols {
                if cell_zone[f * cols + c].is_some() {
                    continue;
                }
                let neighbour_inside = (f.saturating_sub(1)..=(f + 1).min(rows - 1)).any(|ff| {
                    (c.saturating_sub(1)..=(c + 1).min(cols - 1)).any(|cc| cell_zone[ff * cols + cc].is_some())
                });
                if !neighbour_inside {
                    continue;
                }
                let (x, y) = (centre_lon(&g, c as i64), centre_lat(&g, f as i64));
                let mut best: Option<(f64, usize)> = None;
                for p in &polys {
                    let margin_x = half_diag / m_lon;
                    let margin_y = half_diag / M_PER_DEGREE;
                    if x < p.bbox.0 - margin_x || x > p.bbox.2 + margin_x || y < p.bbox.1 - margin_y || y > p.bbox.3 + margin_y {
                        continue;
                    }
                    let d = p.distance_m((x, y), m_lon);
                    if d <= half_diag && best.is_none_or(|(dm, _)| d < dm) {
                        best = Some((d, p.zone));
                    }
                }
                if let Some((_, z)) = best {
                    extra.push((f * cols + c, z));
                }
            }
        }
        for (i, z) in extra {
            cell_zone[i] = Some(z);
        }
    }

    // Rate per zone and channel, already as integers (rounded half to even).
    let mut clipped = 0usize;
    let mut to_int = |v: f64| -> i16 {
        let r = v.round_ties_even();
        if r < 0.0 {
            clipped += 1;
            0
        } else if r > i16::MAX as f64 {
            clipped += 1;
            i16::MAX
        } else {
            r as i16
        }
    };
    let zone_rates: Vec<Vec<i16>> = rx
        .zones
        .iter()
        .map(|z| (0..channels).map(|k| to_int(z.rates.get(k).copied().flatten().unwrap_or(0.0) * factor[k])).collect())
        .collect();

    // Outside rate: average of the cells with a zone (or zero).
    let outside: Vec<i16> = (0..channels)
        .map(|k| {
            if !outside_average {
                return 0;
            }
            let (sum, n) =
                cell_zone.iter().flatten().fold((0.0, 0usize), |(s, n), &z| (s + zone_rates[z][k] as f64, n + 1));
            if n == 0 {
                0
            } else {
                (sum / n as f64).round_ties_even() as i16
            }
        })
        .collect();
    drop(to_int);
    if clipped > 0 {
        warnings.push(format!("{clipped} rates were out of range (0 to 32767) and were clipped: check the unit."));
    }

    for k in 0..channels {
        let mut distinct: Vec<i16> = zone_rates.iter().map(|d| d[k]).collect();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() > 16 {
            warnings.push(format!(
                "\"{}\" has {} distinct rates: with more than 16 some consoles may not display \
                 them correctly.",
                product_name(&rx.products[k]),
                distinct.len()
            ));
        }
        let fractional = rx.zones.iter().any(|z| {
            z.rates.get(k).copied().flatten().is_some_and(|v| ((v * factor[k]) - (v * factor[k]).round()).abs() > 1e-6)
        });
        if fractional {
            warnings.push(format!(
                "\"{}\": the .pre only stores whole-number rates; they were rounded.",
                product_name(&rx.products[k])
            ));
        }
    }

    let mut bytes = header(&g, channels);
    bytes.reserve(rows * cols * channels * 2);
    for cell in &cell_zone {
        for k in 0..channels {
            let v = match cell {
                Some(z) => zone_rates[*z][k],
                None => outside[k],
            };
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }

    if rx.name.chars().count() > 8 {
        warnings.push(format!(
            "The name \"{}\" is long: D&E's guide asks for short names (up to 8 characters) on the \
             Compact Flash card.",
            rx.name
        ));
    }
    warnings.push(format!(
        "Grid of {} × {} cells of {} m (rate outside the zones: {}).",
        g.cols,
        g.rows,
        g.trocha,
        outside.iter().map(i16::to_string).collect::<Vec<_>>().join(" / ")
    ));

    Ok(NativeOutput { files: vec![OutFile { rel_path: format!("{}.pre", rx.name), bytes }], warnings })
}

fn product_name(p: &NativeProduct) -> &str {
    let n = p.name.trim();
    if n.is_empty() {
        "product"
    } else {
        n
    }
}

struct ZonePoly {
    zone: usize,
    rings: Vec<Ring>,
    /// (min lon, min lat, max lon, max lat) of the outer ring.
    bbox: (f64, f64, f64, f64),
}

impl ZonePoly {
    /// Longitudes where the horizontal line `y` crosses the edges of all
    /// rings, sorted (even-odd rule).
    fn crossings(&self, y: f64) -> Vec<f64> {
        let mut xs = Vec::new();
        for a in &self.rings {
            let n = a.len();
            for i in 0..n {
                let (x1, y1) = a[i];
                let (x2, y2) = a[(i + 1) % n];
                if (y1 > y) != (y2 > y) {
                    xs.push(x1 + (y - y1) * (x2 - x1) / (y2 - y1));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        xs
    }

    /// Distance in metres (local approximation) from the point to the
    /// nearest edge.
    fn distance_m(&self, p: (f64, f64), m_per_deg_lon: f64) -> f64 {
        let to_m = |q: (f64, f64)| ((q.0 - p.0) * m_per_deg_lon, (q.1 - p.1) * M_PER_DEGREE);
        let mut best = f64::MAX;
        for a in &self.rings {
            let n = a.len();
            for i in 0..n {
                let (ax, ay) = to_m(a[i]);
                let (bx, by) = to_m(a[(i + 1) % n]);
                let (dx, dy) = (bx - ax, by - ay);
                let l2 = dx * dx + dy * dy;
                let t = if l2 > 0.0 { (-(ax * dx + ay * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
                let (cx, cy) = (ax + t * dx, ay + t * dy);
                best = best.min((cx * cx + cy * cy).sqrt());
            }
        }
        best
    }
}

/// Field width and height in metres: height = Δlat × 111320 and width =
/// Δlon × 111320 × cos(lat). The southernmost latitude is used for the
/// cosine (other choices differ by centimetres).
fn sides_m(bbox: (f64, f64, f64, f64)) -> (f64, f64) {
    let (min_x, min_y, max_x, max_y) = bbox;
    let width = (max_x - min_x) * M_PER_DEGREE * (std::f64::consts::PI / 180.0 * min_y).cos();
    let height = (max_y - min_y) * M_PER_DEGREE;
    (width, height)
}

/// Grid layout for the field's bounding box.
fn grid(bbox: (f64, f64, f64, f64), trocha: i64) -> Grid {
    let (min_x, _, _, max_y) = bbox;
    let t = trocha as f64;
    let m_per_deg_lon = ((std::f64::consts::PI / 180.0 * max_y).cos() * M_PER_DEGREE).round_ties_even() as i64;
    let (width, height) = sides_m(bbox);
    let rows = (height / t).floor() as i64 + 2 * MARGIN;
    let cols = (width / t).floor() as i64 + 2 * MARGIN;
    let lat0 = max_y + (MARGIN as f64 * t) / M_PER_DEGREE;
    let lon0 = min_x - (MARGIN as f64 * t) / m_per_deg_lon as f64;
    Grid { lat0, lon0, rows, cols, trocha, m_per_deg_lon }
}

/// Cell centre.
fn centre_lon(g: &Grid, c: i64) -> f64 {
    let t = g.trocha as f64;
    g.lon0 + (t * c as f64 + t / 2.0) / g.m_per_deg_lon as f64
}

fn centre_lat(g: &Grid, f: i64) -> f64 {
    let t = g.trocha as f64;
    g.lat0 - (t * f as f64 + t / 2.0) / M_PER_DEGREE
}

/// Coordinate as stored in the file: sign flipped (south and west
/// positive), in degrees and minutes `DDMM.mmm` with the minutes rounded to
/// 3 decimals, × 1000, as `f32`. The intermediate `f32` steps are kept so
/// the value matches field files exactly.
fn coord_pre(degrees: f64) -> f32 {
    let x = -degrees;
    let whole = x.floor();
    let frac = (x - whole) as f32;
    let minutes = (frac * 60.0f32) as f64;
    let minutes = ((minutes * 1000.0).round_ties_even() / 1000.0) as f32;
    let ddmm = (whole * 100.0 + minutes as f64) as f32;
    (ddmm as f64 * 1000.0) as f32
}

/// Inverse: DDMM.mmm × 1000 → degrees, with the sign already flipped back.
#[cfg(test)]
fn degrees_pre(v: f32) -> f64 {
    let ddmm = v as f64 / 1000.0;
    let dd = (ddmm / 100.0).floor();
    -(dd + (ddmm - dd * 100.0) / 60.0)
}

fn header(g: &Grid, channels: usize) -> Vec<u8> {
    let mut b = Vec::with_capacity(96);
    b.extend_from_slice(b"[LATITUD] = ");
    b.extend_from_slice(&coord_pre(g.lat0).to_le_bytes());
    b.extend_from_slice(b"[LONGITUD] = ");
    b.extend_from_slice(&coord_pre(g.lon0).to_le_bytes());
    b.extend_from_slice(b"[ANCHO] = ");
    b.extend_from_slice(&(g.cols as i16).to_le_bytes());
    b.extend_from_slice(b"[ALTO] = ");
    b.extend_from_slice(&(g.rows as i16).to_le_bytes());
    b.extend_from_slice(b"[CUADRADO] = ");
    // At offset 69, right after the label.
    b.extend_from_slice(&(g.trocha as i16).to_le_bytes());
    b.extend_from_slice(b"[LAT] = ");
    b.extend_from_slice(&((M_PER_DEGREE / 60.0).round_ties_even() as i16).to_le_bytes());
    b.extend_from_slice(b"[LONG] = ");
    b.extend_from_slice(&((g.m_per_deg_lon as f64 / 60.0).round_ties_even() as i16).to_le_bytes());
    b.extend_from_slice(&[0, 0, 0]);
    b.push(if channels == 1 { 0 } else { channels as u8 });
    debug_assert_eq!(b.len(), 96);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn square(x0: f64, y0: f64, side: f64) -> Polygon {
        Polygon {
            outer: vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side)],
            holes: vec![],
        }
    }

    fn params(trocha: &str, outside: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("trocha".to_string(), trocha.to_string()), ("fuera".to_string(), outside.to_string())])
    }

    /// Minimal reader.
    struct Parsed {
        lat0: f64,
        lon0: f64,
        cols: usize,
        rows: usize,
        trocha: i16,
        m_lat: i16,
        m_lon: i16,
        channels: usize,
        cells: Vec<i16>,
    }

    fn parse(b: &[u8]) -> Parsed {
        let f32_at = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let i16_at = |o: usize| i16::from_le_bytes(b[o..o + 2].try_into().unwrap());
        assert_eq!(&b[0..12], b"[LATITUD] = ");
        assert_eq!(&b[16..29], b"[LONGITUD] = ");
        assert_eq!(&b[33..43], b"[ANCHO] = ");
        assert_eq!(&b[45..54], b"[ALTO] = ");
        assert_eq!(&b[56..69], b"[CUADRADO] = ");
        assert_eq!(&b[71..79], b"[LAT] = ");
        assert_eq!(&b[81..90], b"[LONG] = ");
        let channels = if b[95] == 0 { 1 } else { b[95] as usize };
        let (cols, rows) = (i16_at(43) as usize, i16_at(54) as usize);
        let cells: Vec<i16> = b[96..].as_chunks::<2>().0.iter().map(|c| i16::from_le_bytes(*c)).collect();
        assert_eq!(cells.len(), cols * rows * channels, "data length");
        Parsed {
            lat0: degrees_pre(f32_at(12)),
            lon0: degrees_pre(f32_at(29)),
            cols,
            rows,
            trocha: i16_at(69),
            m_lat: i16_at(79),
            m_lon: i16_at(90),
            channels,
            cells,
        }
    }

    #[test]
    fn ddmm_coordinate() {
        // 38°22.5' S → 3822.5 × 1000
        assert_eq!(coord_pre(-38.375), 3_822_500.0);
        assert_eq!(coord_pre(-58.5), 5_830_000.0);
        let v = coord_pre(-38.123456);
        assert!((degrees_pre(v) - -38.123456).abs() < 1e-5);
    }

    #[test]
    fn simple_square_one_channel() {
        // Square of ~111 m per side at 30° S with an 80 l/ha rate and a 10 m swath.
        let products = [NativeProduct { name: "Spray mix".into(), unit: "l/ha".into(), kind: NativeKind::Other }];
        let zones = [NativeZone { polygons: vec![square(-60.0, -30.001, 0.001)], rates: vec![Some(80.0)] }];
        let p = params("10", "cero");
        let rx = NativeRx { name: "TEST", products: &products, zones: &zones, params: &p };
        let out = write_opts(&rx, false).unwrap();
        assert_eq!(out.files[0].rel_path, "TEST.pre");
        let l = parse(&out.files[0].bytes);
        assert_eq!(l.channels, 1);
        assert_eq!(out.files[0].bytes[95], 0, "a single channel is marked with 0");
        assert_eq!(l.trocha, 10);
        assert_eq!(l.m_lat, 1855);
        // cos(30°) × 111320 = 96406 m/° → 1607 m/min
        assert_eq!(l.m_lon, 1607);
        // 111.32 m high → Int(11.13) + 4 = 15 rows
        assert_eq!(l.rows, 15);
        // North edge: -30 + 2 cells of 10 m
        assert!((l.lat0 - (-30.0 + 20.0 / M_PER_DEGREE)).abs() < 2e-5);
        // The first two rows and columns are margin (0); the centre, 80.
        assert_eq!(l.cells[0], 0);
        assert_eq!(l.cells[7 * l.cols + 7], 80);
        let with_rate = l.cells.iter().filter(|&&v| v == 80).count();
        // 11 × 11 cells (Int(111.32 / 10) per side, ±1 at the edge)
        assert!((100..=144).contains(&with_rate), "{with_rate}");
    }

    #[test]
    fn two_channels_hole_and_seed_in_thousands() {
        let products = [
            NativeProduct { name: "Seed".into(), unit: "sem/ha".into(), kind: NativeKind::Seed },
            NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let mut with_hole = square(-60.0, -35.002, 0.002);
        with_hole.holes.push(vec![(-59.9995, -35.0015), (-59.9985, -35.0015), (-59.9985, -35.0005), (-59.9995, -35.0005)]);
        let zones = [NativeZone { polygons: vec![with_hole], rates: vec![Some(72_500.0), Some(150.0)] }];
        let p = params("10", "cero");
        let rx = NativeRx { name: "L1", products: &products, zones: &zones, params: &p };
        let out = write_opts(&rx, false).unwrap();
        let l = parse(&out.files[0].bytes);
        assert_eq!(l.channels, 2);
        assert_eq!(out.files[0].bytes[95], 2);
        // 72.5 → 72 (rounded half to even)
        let seeds: Vec<i16> = l.cells.iter().step_by(2).copied().collect();
        let fert: Vec<i16> = l.cells.iter().skip(1).step_by(2).copied().collect();
        assert!(seeds.contains(&72) && !seeds.iter().any(|&v| v != 0 && v != 72));
        assert!(fert.contains(&150));
        // The middle cell falls in the hole → 0 on both channels.
        let (f, c) = (l.rows / 2, l.cols / 2);
        assert_eq!(l.cells[(f * l.cols + c) * 2], 0);
        assert_eq!(l.cells[(f * l.cols + c) * 2 + 1], 0);
        assert!(out.warnings.iter().any(|w| w.contains("thousands")));
    }

    #[test]
    fn average_outside_and_extended_edges() {
        let products = [NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let zones = [
            NativeZone { polygons: vec![square(-60.0, -35.001, 0.001)], rates: vec![Some(100.0)] },
            NativeZone { polygons: vec![square(-59.999, -35.001, 0.001)], rates: vec![Some(200.0)] },
        ];
        let p = params("10", "promedio");
        let rx = NativeRx { name: "L2", products: &products, zones: &zones, params: &p };
        let centre = parse(&write_opts(&rx, false).unwrap().files[0].bytes);
        let ext = parse(&write(&rx).unwrap().files[0].bytes);
        // Outside gets the average (150), not 0.
        assert_eq!(centre.cells[0], 150);
        let n_centre = centre.cells.iter().filter(|&&v| v != 150).count();
        let n_ext = ext.cells.iter().filter(|&&v| v != 150).count();
        assert!(n_ext >= n_centre);
    }

    #[test]
    fn errors() {
        let products = [NativeProduct { name: "x".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let zones = [NativeZone { polygons: vec![square(-60.0, -35.001, 0.001)], rates: vec![Some(1.0)] }];
        let p = params("0", "cero");
        assert!(write(&NativeRx { name: "E", products: &products, zones: &zones, params: &p }).is_err());
        let p = params("10", "otra");
        assert!(write(&NativeRx { name: "E", products: &products, zones: &zones, params: &p }).is_err());
        let three = [products[0].clone(), products[0].clone(), products[0].clone()];
        let zones3 = [NativeZone { polygons: zones[0].polygons.clone(), rates: vec![Some(1.0); 3] }];
        let p = params("10", "cero");
        assert!(write(&NativeRx { name: "E", products: &three, zones: &zones3, params: &p }).is_err());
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

    /// Every `.pre` under `BONCONVERTER_SAMPLES` has the expected header and
    /// data length, and plausible grid values. Run with
    /// `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn sample_pre_files_have_valid_layout() {
        let Some(dir) = std::env::var_os("BONCONVERTER_SAMPLES").map(PathBuf::from) else { return };
        let mut files = Vec::new();
        find_by_ext(&dir, "pre", &mut files);
        for path in &files {
            let b = std::fs::read(path).unwrap();
            let l = parse(&b);
            assert_eq!(&b[92..95], &[0, 0, 0], "bytes 92–94");
            assert!((1..=2).contains(&l.channels), "channels {}", l.channels);
            assert!(l.trocha > 0, "cell side {}", l.trocha);
            assert_eq!(l.m_lat, 1855);
            assert!(l.m_lon > 0 && l.m_lon <= 1855, "metres per minute of longitude {}", l.m_lon);
            assert!(l.rows > 2 * MARGIN as usize && l.cols > 2 * MARGIN as usize);
            assert!((-90.0..=90.0).contains(&l.lat0) && (-180.0..=180.0).contains(&l.lon0));
            for k in 0..l.channels {
                let vals: Vec<i16> = l.cells.iter().skip(k).step_by(l.channels).copied().collect();
                let (min, max) = (vals.iter().min().unwrap(), vals.iter().max().unwrap());
                assert!(*min >= 0, "negative rate on channel {}", k + 1);
                eprintln!("pre: {} × {} cells of {} m, channel {}: {min}..{max}", l.cols, l.rows, l.trocha, k + 1);
            }
        }
        eprintln!("{} .pre files checked", files.len());
    }
}
