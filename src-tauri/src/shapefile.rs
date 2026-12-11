//! Generic shapefile writer (.shp/.shx/.dbf/.prj) for points, polygons and
//! polylines, with a dynamic list of DBF fields.
//!
//! The binary layout is the standard ESRI one: dBase III DBF (Latin-1 text,
//! numbers right-aligned and formatted with a fixed number of decimals) and
//! SHP/SHX with the usual 100-byte header.

use std::fs;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::model::{Feature, FieldKind, FieldSpec, Geometry, GeometryKind};

pub const WGS84_WKT: &str = "GEOGCS[\"GCS_WGS_1984\",DATUM[\"D_WGS_1984\",SPHEROID[\"WGS_1984\",6378137.0,298.257223563]],PRIMEM[\"Greenwich\",0.0],UNIT[\"Degree\",0.0174532925199433]]";

#[derive(Debug)]
pub enum ShapeError {
    Io(io::Error),
    MixedGeometry,
    EmptyPart,
    /// The .shp would exceed the 2 GB the format allows.
    TooLarge,
}

impl std::fmt::Display for ShapeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ShapeError::Io(e) => write!(f, "I/O error: {e}"),
            ShapeError::MixedGeometry => {
                write!(f, "cannot write a shapefile with mixed geometries (points, lines and polygons)")
            }
            ShapeError::EmptyPart => write!(f, "polygon or line without vertices"),
            ShapeError::TooLarge => write!(
                f,
                "the shape would exceed the 2 GB the format allows: convert in individual mode or in smaller batches"
            ),
        }
    }
}

impl std::error::Error for ShapeError {}

impl From<io::Error> for ShapeError {
    fn from(e: io::Error) -> Self {
        ShapeError::Io(e)
    }
}

pub fn write_prj(path: &Path) -> Result<(), ShapeError> {
    fs::write(path, WGS84_WKT)?;
    Ok(())
}

// ---------------------------------------------------------------------
// Today's date (for the DBF header), without external dependencies.
// ---------------------------------------------------------------------

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    // Howard Hinnant's algorithm (civil_from_days), public domain.
    let z = days_since_epoch + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

fn today_ymd() -> (i64, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    civil_from_days(secs / 86400)
}

// ---------------------------------------------------------------------
// Latin-1: the DBF text is written as ISO-8859-1. The first 256 Unicode code
// points match ISO-8859-1 byte for byte, so truncating is enough; a character
// outside that range (unlikely in this data: field names, units) is replaced
// with '?'.
// ---------------------------------------------------------------------

fn to_latin1(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| if (c as u32) <= 0xFF { c as u8 } else { b'?' })
        .collect()
}

fn pad_start(bytes: &mut Vec<u8>, width: u8) {
    while bytes.len() < width as usize {
        bytes.insert(0, b' ');
    }
}

fn pad_end(bytes: &mut Vec<u8>, width: u8) {
    while bytes.len() < width as usize {
        bytes.push(b' ');
    }
}

/// Formats like JS `Number.prototype.toFixed`, which is how every numeric
/// DBF value is formatted.
///
/// JS rounds exact ties "away from zero" (e.g. 6.625 -> 6.63), while Rust's
/// floating-point formatting (`format!("{:.N}", x)`) rounds ties "to the
/// nearest even" (6.625 -> 6.62, because 2 is even). With real monitor data
/// this is not a lab case: it shows up as often as exact binary fractions do
/// (e.g. eighths like 0.625) in averages and unit conversions, and getting it
/// wrong produces values that differ by 0.01 in some rows.
///
/// It works on the EXACT decimal expansion of the f64 (every f64 has an exact
/// finite decimal representation, being a binary fraction) instead of
/// multiplying/rounding again in floating point, so as not to reintroduce
/// the same problem another way.
pub fn to_fixed(value: f64, decimals: u8) -> String {
    // Same as JS: `NaN.toFixed(2)` gives "NaN" (without this, the
    // digit-by-digit assembly below panics on a non-finite value).
    if value.is_nan() {
        return "NaN".to_string();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let negative = value.is_sign_negative() && value != 0.0;
    let abs = value.abs();
    let dec = decimals as usize;

    // Plenty of digits so that the tail after `dec` captures any real tie
    // (exact binary fraction) of the values handled here; far below the
    // ~1074 digits the exact expansion of an f64 can have in the theoretical
    // worst case, but those cases don't occur with the magnitudes of
    // agricultural monitor data.
    let exact = format!("{:.*}", dec + 40, abs);
    let (int_part, frac_part) = exact.split_once('.').unwrap_or((exact.as_str(), ""));

    let mut int_digits: Vec<u8> = int_part.bytes().map(|b| b - b'0').collect();
    let frac_bytes = frac_part.as_bytes();
    let mut frac_digits: Vec<u8> = (0..dec).map(|i| frac_bytes[i] - b'0').collect();
    let first_dropped = frac_bytes[dec] - b'0';

    if first_dropped >= 5 {
        let mut carry = 1u8;
        for d in frac_digits.iter_mut().rev() {
            let v = *d + carry;
            *d = v % 10;
            carry = v / 10;
            if carry == 0 {
                break;
            }
        }
        if carry > 0 {
            for d in int_digits.iter_mut().rev() {
                let v = *d + carry;
                *d = v % 10;
                carry = v / 10;
                if carry == 0 {
                    break;
                }
            }
            if carry > 0 {
                int_digits.insert(0, carry);
            }
        }
    }

    let mut out = String::new();
    if negative {
        out.push('-');
    }
    for d in &int_digits {
        out.push((d + b'0') as char);
    }
    if dec > 0 {
        out.push('.');
        for d in &frac_digits {
            out.push((d + b'0') as char);
        }
    }
    out
}

/// Values that did not fit in their numeric field when writing a DBF. Such a
/// value is left empty (null) and a warning is given, so as not to lose the
/// rest of the field over an out-of-range value (typically a sensor that
/// returned garbage).
#[derive(Debug, Default)]
pub struct DbfStats {
    /// (field, width, number of values, an example)
    pub overflows: Vec<(String, u8, usize, String)>,
    /// Non-numeric values (NaN, infinity) that were left empty.
    pub non_finite: usize,
}

impl DbfStats {
    pub fn warnings(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .overflows
            .iter()
            .map(|(field, width, count, example)| {
                format!(
                    "{count} value(s) of field {field} did not fit in its width ({width} characters, e.g. {example}) and were left empty: probably out-of-range sensor data."
                )
            })
            .collect();
        if self.non_finite > 0 {
            out.push(format!(
                "{} non-numeric value(s) (NaN or infinity) were left empty.",
                self.non_finite
            ));
        }
        out
    }
}

fn format_field(
    field: &FieldSpec,
    value: &crate::model::FieldValue,
    field_idx: usize,
    overflow_counts: &mut [(usize, Option<String>)],
    non_finite: &mut usize,
) -> Vec<u8> {
    use crate::model::FieldValue as V;

    match field.kind {
        FieldKind::Numeric { decimals } => {
            let text = match value {
                V::Number(n) if n.is_finite() => to_fixed(*n, decimals),
                V::Number(_) => {
                    *non_finite += 1;
                    String::new()
                }
                V::Text(_) | V::Null => String::new(),
            };
            let mut bytes = to_latin1(&text);
            if bytes.len() > field.width as usize {
                let slot = &mut overflow_counts[field_idx];
                slot.0 += 1;
                slot.1.get_or_insert(text);
                bytes.clear();
            }
            pad_start(&mut bytes, field.width);
            bytes
        }
        FieldKind::Character => {
            let text = match value {
                V::Text(s) => s.clone(),
                V::Number(n) => n.to_string(),
                V::Null => String::new(),
            };
            let mut bytes = to_latin1(&text);
            bytes.truncate(field.width as usize);
            pad_end(&mut bytes, field.width);
            bytes
        }
    }
}

/// DBF field name: at most 10 characters, truncated without disambiguation
/// (formats that need it, e.g. Microelect fields, disambiguate before
/// getting here).
fn dbf_field_name(name: &str) -> Vec<u8> {
    let truncated: String = name.chars().take(10).collect();
    to_latin1(&truncated)
}

pub fn write_dbf(path: &Path, fields: &[FieldSpec], features: &[Feature]) -> Result<DbfStats, ShapeError> {
    let record_len: usize = 1 + fields.iter().map(|f| f.width as usize).sum::<usize>();
    let header_len = 32 + fields.len() * 32 + 1;
    let (y, m, d) = today_ymd();

    let mut out = Vec::with_capacity(header_len + record_len * features.len() + 1);

    // Header (32 bytes)
    let mut header = vec![0u8; 32];
    header[0] = 0x03;
    header[1] = (y - 1900).max(0) as u8;
    header[2] = m as u8;
    header[3] = d as u8;
    header[4..8].copy_from_slice(&(features.len() as u32).to_le_bytes());
    header[8..10].copy_from_slice(&(header_len as u16).to_le_bytes());
    header[10..12].copy_from_slice(&(record_len as u16).to_le_bytes());
    header[29] = 0x03;
    out.extend_from_slice(&header);

    // Field descriptors (32 bytes each)
    for field in fields {
        let mut desc = vec![0u8; 32];
        let name_bytes = dbf_field_name(&field.name);
        desc[0..name_bytes.len()].copy_from_slice(&name_bytes);
        desc[11] = match field.kind {
            FieldKind::Character => b'C',
            FieldKind::Numeric { .. } => b'N',
        };
        desc[16] = field.width;
        desc[17] = match field.kind {
            FieldKind::Numeric { decimals } => decimals,
            FieldKind::Character => 0,
        };
        out.extend_from_slice(&desc);
    }
    out.push(0x0D); // descriptor terminator

    let mut overflow_counts: Vec<(usize, Option<String>)> = vec![(0, None); fields.len()];
    let mut non_finite = 0usize;
    for feature in features {
        out.push(0x20); // "not deleted" flag
        for (i, (field, value)) in fields.iter().zip(feature.values.iter()).enumerate() {
            let formatted = format_field(field, value, i, &mut overflow_counts, &mut non_finite);
            out.extend_from_slice(&formatted);
        }
    }
    out.push(0x1A); // end of file

    fs::write(path, out)?;
    let overflows = fields
        .iter()
        .zip(overflow_counts)
        .filter(|(_, (count, _))| *count > 0)
        .map(|(f, (count, example))| (f.name.clone(), f.width, count, example.unwrap_or_default()))
        .collect();
    Ok(DbfStats { overflows, non_finite })
}

// ---------------------------------------------------------------------
// SHP + SHX
// ---------------------------------------------------------------------

fn ring_points(rings: &[Vec<(f64, f64)>]) -> impl Iterator<Item = &(f64, f64)> {
    rings.iter().flat_map(|r| r.iter())
}

fn signed_area(ring: &[(f64, f64)]) -> f64 {
    let mut sum = 0.0;
    for i in 0..ring.len() {
        let (x0, y0) = ring[i];
        let (x1, y1) = ring[(i + 1) % ring.len()];
        sum += x0 * y1 - x1 * y0;
    }
    sum * 0.5
}

/// Is the point inside the ring? (even-odd, horizontal ray)
fn point_in_ring(p: (f64, f64), ring: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = ring.len();
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (xi, yi) = ring[i];
        let (xj, yj) = ring[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// ESRI requires clockwise outer rings and counter-clockwise holes (seen with
/// X=east, Y=north growing upwards). The standard signed area is positive for
/// a counter-clockwise ring. A ring is a hole if it lies inside an odd number
/// of the other rings of the same record (so it also works for a record with
/// several parts). With a single ring (all monitor formats) nothing changes:
/// it is always clockwise.
fn orient_rings(rings: &[Vec<(f64, f64)>]) -> Vec<Vec<(f64, f64)>> {
    rings
        .iter()
        .enumerate()
        .map(|(i, ring)| {
            let depth = match ring.first() {
                Some(&p) if rings.len() > 1 => rings
                    .iter()
                    .enumerate()
                    .filter(|(j, other)| *j != i && other.len() >= 3 && point_in_ring(p, other))
                    .count(),
                _ => 0,
            };
            let want_clockwise = depth % 2 == 0;
            let is_clockwise = signed_area(ring) <= 0.0;
            if want_clockwise == is_clockwise {
                ring.clone()
            } else {
                ring.iter().rev().copied().collect()
            }
        })
        .collect()
}

pub fn write_shp_shx(shp_path: &Path, shx_path: &Path, features: &[Feature]) -> Result<(), ShapeError> {
    let kind = match features.first() {
        Some(f) => f.geometry.kind(),
        None => GeometryKind::Point, // empty file: arbitrary, there is no data to write
    };
    if features.iter().any(|f| f.geometry.kind() != kind) {
        return Err(ShapeError::MixedGeometry);
    }

    let mut xmin = f64::INFINITY;
    let mut ymin = f64::INFINITY;
    let mut xmax = f64::NEG_INFINITY;
    let mut ymax = f64::NEG_INFINITY;
    fn grow_bounds(xmin: &mut f64, ymin: &mut f64, xmax: &mut f64, ymax: &mut f64, x: f64, y: f64) {
        if x < *xmin { *xmin = x; }
        if x > *xmax { *xmax = x; }
        if y < *ymin { *ymin = y; }
        if y > *ymax { *ymax = y; }
    }
    for f in features {
        match &f.geometry {
            Geometry::Point { x, y } => grow_bounds(&mut xmin, &mut ymin, &mut xmax, &mut ymax, *x, *y),
            Geometry::Polygon { rings: parts } | Geometry::Polyline { parts } => {
                for p in ring_points(parts) {
                    grow_bounds(&mut xmin, &mut ymin, &mut xmax, &mut ymax, p.0, p.1);
                }
            }
        }
    }
    if features.is_empty() {
        xmin = 0.0; ymin = 0.0; xmax = 0.0; ymax = 0.0;
    }

    // Normalize polygon orientation before measuring content (polylines have
    // no orientation: they are written as is).
    let normalized: Vec<Geometry> = features
        .iter()
        .map(|f| match &f.geometry {
            Geometry::Point { x, y } => Geometry::Point { x: *x, y: *y },
            Geometry::Polyline { parts } => Geometry::Polyline { parts: parts.clone() },
            Geometry::Polygon { rings } => {
                if rings.iter().any(|r| r.is_empty()) {
                    Geometry::Polygon { rings: rings.clone() }
                } else {
                    Geometry::Polygon { rings: orient_rings(rings) }
                }
            }
        })
        .collect();

    let shape_type: i32 = match kind {
        GeometryKind::Point => 1,
        GeometryKind::Polyline => 3,
        GeometryKind::Polygon => 5,
    };

    fn content_words(geom: &Geometry) -> Result<usize, ShapeError> {
        Ok(match geom {
            Geometry::Point { .. } => 10,
            Geometry::Polygon { rings: parts } | Geometry::Polyline { parts } => {
                if parts.iter().any(|r| r.is_empty()) {
                    return Err(ShapeError::EmptyPart);
                }
                let num_parts = parts.len();
                let num_points: usize = parts.iter().map(|r| r.len()).sum();
                (4 + 32 + 4 + 4 + 4 * num_parts + 16 * num_points) / 2
            }
        })
    }

    let mut shp_file_words = 50usize; // header = 100 bytes = 50 words
    let mut shx_file_words = 50usize;
    let mut words_per_record = Vec::with_capacity(normalized.len());
    for geom in &normalized {
        let cw = content_words(geom)?;
        words_per_record.push(cw);
        shp_file_words += 4 + cw; // record header = 8 bytes = 4 words
        shx_file_words += 4;
    }
    // The file length is stored in 16-bit words in an i32: the format does
    // not allow more than 2 GB (otherwise a corrupt file would be written).
    if shp_file_words > (i32::MAX as usize) / 2 {
        return Err(ShapeError::TooLarge);
    }

    fn write_main_header(buf: &mut [u8], file_words: usize, shape_type: i32, bbox: (f64, f64, f64, f64)) {
        buf[0..4].copy_from_slice(&9994i32.to_be_bytes());
        buf[24..28].copy_from_slice(&(file_words as i32).to_be_bytes());
        buf[28..32].copy_from_slice(&1000i32.to_le_bytes());
        buf[32..36].copy_from_slice(&shape_type.to_le_bytes());
        buf[36..44].copy_from_slice(&bbox.0.to_le_bytes());
        buf[44..52].copy_from_slice(&bbox.1.to_le_bytes());
        buf[52..60].copy_from_slice(&bbox.2.to_le_bytes());
        buf[60..68].copy_from_slice(&bbox.3.to_le_bytes());
    }

    let mut shp = vec![0u8; shp_file_words * 2];
    write_main_header(&mut shp, shp_file_words, shape_type, (xmin, ymin, xmax, ymax));
    let mut shx = vec![0u8; shx_file_words * 2];
    write_main_header(&mut shx, shx_file_words, shape_type, (xmin, ymin, xmax, ymax));

    let mut shp_off = 100usize;
    let mut shx_off = 100usize;
    for (i, geom) in normalized.iter().enumerate() {
        let content_words = words_per_record[i];
        let record_offset_words = shp_off / 2;

        shp[shp_off..shp_off + 4].copy_from_slice(&((i + 1) as i32).to_be_bytes());
        shp[shp_off + 4..shp_off + 8].copy_from_slice(&(content_words as i32).to_be_bytes());
        let mut c = shp_off + 8;
        shp[c..c + 4].copy_from_slice(&shape_type.to_le_bytes());
        c += 4;

        match geom {
            Geometry::Point { x, y } => {
                shp[c..c + 8].copy_from_slice(&x.to_le_bytes());
                shp[c + 8..c + 16].copy_from_slice(&y.to_le_bytes());
            }
            // Polygon (5) and polyline (3) share the same record layout.
            Geometry::Polygon { rings } | Geometry::Polyline { parts: rings } => {
                let mut pxmin = f64::INFINITY;
                let mut pymin = f64::INFINITY;
                let mut pxmax = f64::NEG_INFINITY;
                let mut pymax = f64::NEG_INFINITY;
                for p in ring_points(rings) {
                    if p.0 < pxmin { pxmin = p.0; }
                    if p.0 > pxmax { pxmax = p.0; }
                    if p.1 < pymin { pymin = p.1; }
                    if p.1 > pymax { pymax = p.1; }
                }
                shp[c..c + 8].copy_from_slice(&pxmin.to_le_bytes());
                shp[c + 8..c + 16].copy_from_slice(&pymin.to_le_bytes());
                shp[c + 16..c + 24].copy_from_slice(&pxmax.to_le_bytes());
                shp[c + 24..c + 32].copy_from_slice(&pymax.to_le_bytes());
                c += 32;

                let num_parts = rings.len() as i32;
                let num_points = rings.iter().map(|r| r.len()).sum::<usize>() as i32;
                shp[c..c + 4].copy_from_slice(&num_parts.to_le_bytes());
                c += 4;
                shp[c..c + 4].copy_from_slice(&num_points.to_le_bytes());
                c += 4;

                let mut running = 0i32;
                for r in rings {
                    shp[c..c + 4].copy_from_slice(&running.to_le_bytes());
                    c += 4;
                    running += r.len() as i32;
                }
                for r in rings {
                    for (px, py) in r {
                        shp[c..c + 8].copy_from_slice(&px.to_le_bytes());
                        shp[c + 8..c + 16].copy_from_slice(&py.to_le_bytes());
                        c += 16;
                    }
                }
            }
        }

        shx[shx_off..shx_off + 4].copy_from_slice(&(record_offset_words as i32).to_be_bytes());
        shx[shx_off + 4..shx_off + 8].copy_from_slice(&(content_words as i32).to_be_bytes());
        shx_off += 8;

        shp_off += 8 + content_words * 2;
    }

    fs::write(shp_path, shp)?;
    fs::write(shx_path, shx)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::FieldValue;

    #[test]
    fn to_fixed_matches_js_tofixed_rounding() {
        // Values checked against Node (`v.toFixed(2)`), including exact
        // binary ties where Rust and JS round differently.
        assert_eq!(to_fixed(6.625, 2), "6.63");
        assert_eq!(to_fixed(-6.625, 2), "-6.63");
        assert_eq!(to_fixed(6.615, 2), "6.62");
        assert_eq!(to_fixed(0.005, 2), "0.01");
        assert_eq!(to_fixed(1.005, 2), "1.00");
        assert_eq!(to_fixed(-1.005, 2), "-1.00");
        assert_eq!(to_fixed(-0.005, 2), "-0.01");
        assert_eq!(to_fixed(-0.001, 2), "-0.00");
        assert_eq!(to_fixed(2.675, 2), "2.67");
        assert_eq!(to_fixed(6.635, 2), "6.63");
        assert_eq!(to_fixed(0.125, 2), "0.13");
        assert_eq!(to_fixed(12.0, 0), "12");
        assert_eq!(to_fixed(9.5, 0), "10"); // carry between digits (exact tie)
        assert_eq!(to_fixed(99.5, 0), "100"); // carry that adds a new digit
    }

    #[test]
    fn writes_point_shapefile_roundtrip_sizes() {
        let fields = vec![FieldSpec::numeric("VEL", 6, 2), FieldSpec::text("FECHA_HORA", 19)];
        let features = vec![Feature {
            geometry: Geometry::Point { x: -60.1, y: -33.5 },
            values: vec![FieldValue::Number(12.34), FieldValue::Text("24/11/2026 10:00:00".into())],
        }];

        let dir = std::env::temp_dir().join(format!("bonconverter-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let shp = dir.join("out.shp");
        let shx = dir.join("out.shx");
        let dbf = dir.join("out.dbf");

        write_shp_shx(&shp, &shx, &features).unwrap();
        write_dbf(&dbf, &fields, &features).unwrap();

        assert!(fs::metadata(&shp).unwrap().len() > 100);
        assert!(fs::metadata(&shx).unwrap().len() > 100);
        assert!(fs::metadata(&dbf).unwrap().len() > 32);

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn holes_are_counter_clockwise_and_outer_rings_clockwise() {
        // Counter-clockwise outer ring and clockwise hole (the opposite of what ESRI requires).
        let outer = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)];
        let hole = vec![(2.0, 2.0), (2.0, 4.0), (4.0, 4.0), (4.0, 2.0), (2.0, 2.0)];
        // A second part, outside the first one.
        let island = vec![(20.0, 0.0), (21.0, 0.0), (21.0, 1.0), (20.0, 0.0)];
        let oriented = orient_rings(&[outer, hole, island]);
        assert!(signed_area(&oriented[0]) < 0.0, "clockwise outer ring");
        assert!(signed_area(&oriented[1]) > 0.0, "counter-clockwise hole");
        assert!(signed_area(&oriented[2]) < 0.0, "clockwise second part");
    }

    #[test]
    fn numeric_overflow_is_blanked_and_reported() {
        let fields = vec![FieldSpec::numeric("X", 3, 0)];
        let features = vec![Feature {
            geometry: Geometry::Point { x: 0.0, y: 0.0 },
            values: vec![FieldValue::Number(12345.0)],
        }];
        let dir = std::env::temp_dir().join(format!("bonconverter-test-overflow-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let dbf = dir.join("out.dbf");
        let stats = write_dbf(&dbf, &fields, &features).unwrap();
        assert_eq!(stats.overflows, vec![("X".to_string(), 3, 1, "12345".to_string())]);
        assert_eq!(stats.warnings().len(), 1);
        // The value is left empty (3 spaces) instead of aborting the whole conversion.
        let bytes = fs::read(&dbf).unwrap();
        let header_len = u16::from_le_bytes([bytes[8], bytes[9]]) as usize;
        assert_eq!(&bytes[header_len + 1..header_len + 4], b"   ");
        fs::remove_dir_all(&dir).ok();
    }
}
