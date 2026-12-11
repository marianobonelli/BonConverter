//! Leaf Agrotronics (Crucianelli) format: raw `.log` files, the same ones
//! LeafView+ reads. The layout below was validated against LeafView+ exports
//! of field files. This converter exports every GPS fix in the file (about
//! 5x more points than LeafView+, which keeps only one fix out of five).
//!
//! File layout: a sequence of 32-byte slots. Each slot is either a block
//! header (see [`header_at`]) or a point record (see [`record_at`]); a block
//! header is followed by up to 5 point records, one every 3 seconds.
//! Anything else is skipped byte by byte until the next valid slot.
//!
//! Each job folder has a master file `<FieldName>.log` and one or more
//! session files `Lote<NNN>_<NNNN>.log`; they all share the same binary
//! layout and are concatenated and sorted by time before writing the output.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::fsindex::{FileEntry, FileIndex};
use crate::model::{DetectedGroup, FieldSpec, FieldValue, Feature, Geometry, ParsedUnit};

use super::MonitorFormat;

const RECORD_LEN: usize = 32;
const MIN_TS: u32 = 1_000_000_000; // ~2001, deliberately wide bound (as in tim_gbd)
const MAX_TS: u32 = 2_000_000_000; // ~2033
const MAX_BLOCK_SPAN: u32 = 120; // seconds
const RAD2DEG: f64 = 180.0 / std::f64::consts::PI;

/// `lote001_0001.log`: name the monitor gives to session files (lowercased).
fn is_session_name(name_lower: &str) -> bool {
    let b = name_lower.as_bytes();
    b.len() == 16
        && name_lower.starts_with("lote")
        && b[4..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'_'
        && b[8..12].iter().all(u8::is_ascii_digit)
        && name_lower.ends_with(".log")
}

pub struct LeafAgrotronicsLog;

impl MonitorFormat for LeafAgrotronicsLog {
    fn id(&self) -> &'static str {
        "leaf_agrotronics_log"
    }

    fn label(&self) -> &'static str {
        "Leaf Agrotronics (.log)"
    }

    fn output_suffix(&self) -> &'static str {
        "siembra"
    }

    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup> {
        let mut by_dir: BTreeMap<PathBuf, Vec<&FileEntry>> = BTreeMap::new();
        for f in index.with_ext("log") {
            by_dir.entry(f.parent().to_path_buf()).or_default().push(f);
        }

        let mut groups = Vec::new();
        for (dir, files) in by_dir {
            // The extension is not enough (any program uses .log): the
            // folder must have some valid point record, or session files
            // with the name the monitor gives them (`Lote001_0001.log`). In
            // the latter case, if they are damaged, `check` shows the folder
            // as not convertible with the reason, instead of ignoring it.
            let has_session_names = files.iter().any(|f| is_session_name(&f.name_lower));
            let has_valid = has_session_names
                || files.iter().any(|f| {
                    std::fs::read(&f.path).map(|buf| !parse_log_bytes(&buf).is_empty()).unwrap_or(false)
                });
            if !has_valid {
                continue;
            }
            groups.push(DetectedGroup {
                format_id: self.id(),
                format_label: self.label(),
                unit_name: super::relative_label(&index.root, &dir),
                paths: files.iter().map(|f| f.path.clone()).collect(),
                sub_unit: None,
            });
        }
        groups
    }

    fn empty_reason(&self) -> &'static str {
        "the .log files have no valid point record: they are empty or damaged, or the monitor never recorded with GPS."
    }

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String> {
        let mut rows = Vec::new();
        for path in &group.paths {
            let buf = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            rows.extend(parse_log_bytes(&buf));
        }
        // The records of all the .log files of the folder (master +
        // sessions) are concatenated and sorted by time, without assuming
        // that the file reading order is already chronological.
        rows.sort_by_key(|r| r.epoch);

        // Working width: each block's own; stopped blocks (no speed) take
        // the median of the others.
        let mut widths: Vec<f64> = rows.iter().filter_map(|r| r.width).collect();
        widths.sort_by(f64::total_cmp);
        let median = widths.get(widths.len() / 2).copied();

        let fields = vec![
            FieldSpec::numeric("X", 12, 6),
            FieldSpec::numeric("Y", 11, 6),
            FieldSpec::numeric("VELOCIDAD", 8, 3),
            FieldSpec::numeric("DENSIDAD", 8, 3),
            FieldSpec::numeric("ALTITUD", 6, 0),
            FieldSpec::numeric("ANCHO", 6, 2),
            FieldSpec::text("FECHA_HORA", 19),
        ];

        let features = rows
            .into_iter()
            .map(|r| Feature {
                geometry: Geometry::Point { x: r.lon, y: r.lat },
                values: vec![
                    FieldValue::Number(r.lon),
                    FieldValue::Number(r.lat),
                    FieldValue::Number(r.speed),
                    FieldValue::Number(r.density),
                    FieldValue::Number(r.alt as f64),
                    r.width.or(median).map(|w| FieldValue::Number((w * 100.0).round() / 100.0)).unwrap_or(FieldValue::Null),
                    FieldValue::Text(format_date_time(r.epoch)),
                ],
            })
            .collect();

        Ok(ParsedUnit { name: group.unit_name.clone(), fields, features, warnings: Vec::new(), layer: None })
    }
}

struct RawRecord {
    alt: i16,
    lat: f64,
    lon: f64,
    speed: f64,
    density: f64,
}

struct RawRow {
    epoch: i64,
    /// Working width of the block, in meters (see [`header_at`]).
    width: Option<f64>,
    alt: i16,
    lat: f64,
    lon: f64,
    speed: f64,
    density: f64,
}

/// Block header (32 bytes): two unix timestamps (u32 LE) close to each other
/// (0 to 120 s apart). They bound the stretch of up to 5 records that
/// follows. Then come block averages (f32): rate (offset 8), speed in km/h
/// (12), work rate in ha/h (16) and hectares (20). The working width is not
/// stored, but it follows from those: ha/h × 10 / km/h.
fn header_at(buf: &[u8], off: usize) -> Option<(u32, u32, Option<f64>)> {
    if off + RECORD_LEN > buf.len() {
        return None;
    }
    let t1 = u32::from_le_bytes(buf[off..off + 4].try_into().unwrap());
    let t2 = u32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap());
    if !(MIN_TS..=MAX_TS).contains(&t1) || !(MIN_TS..=MAX_TS).contains(&t2) {
        return None;
    }
    if t2 < t1 || (t2 - t1) > MAX_BLOCK_SPAN {
        return None;
    }
    let f32_at = |p: usize| f64::from(f32::from_le_bytes(buf[off + p..off + p + 4].try_into().unwrap()));
    let (vel, rend) = (f32_at(12), f32_at(16));
    let width = (vel.is_finite() && rend.is_finite() && vel > 1.0 && rend > 0.0)
        .then(|| rend * 10.0 / vel)
        .filter(|w| (0.5..=60.0).contains(w));
    Some((t1, t2, width))
}

/// Point record (32 bytes, little endian):
///
/// | offset | type | field                                        |
/// |--------|------|----------------------------------------------|
/// | 0      | i16  | record code (never 0; zeros are padding)     |
/// | 2      | i16  | altitude (m)                                 |
/// | 4      | i32  | reserved, always 0                           |
/// | 8      | f64  | latitude (radians)                           |
/// | 16     | f64  | longitude (radians)                          |
/// | 24     | f32  | speed (km/h)                                 |
/// | 28     | f32  | seeding rate                                 |
///
/// Records with implausible values are rejected, which also keeps random
/// bytes from being taken as a record while resynchronizing.
fn record_at(buf: &[u8], off: usize) -> Option<RawRecord> {
    if off + RECORD_LEN > buf.len() {
        return None;
    }
    let reserved = i32::from_le_bytes(buf[off + 4..off + 8].try_into().unwrap());
    if reserved != 0 {
        return None;
    }
    let code = i16::from_le_bytes(buf[off..off + 2].try_into().unwrap());
    if code == 0 {
        return None; // skip zero padding
    }
    let alt = i16::from_le_bytes(buf[off + 2..off + 4].try_into().unwrap());
    let lat = f64::from_le_bytes(buf[off + 8..off + 16].try_into().unwrap()) * RAD2DEG;
    let lon = f64::from_le_bytes(buf[off + 16..off + 24].try_into().unwrap()) * RAD2DEG;
    let speed = f32::from_le_bytes(buf[off + 24..off + 28].try_into().unwrap()) as f64;
    let density = f32::from_le_bytes(buf[off + 28..off + 32].try_into().unwrap()) as f64;

    if !lat.is_finite() || !lon.is_finite() {
        return None;
    }
    if lat.abs() <= 1.0 || lat.abs() > 90.0 {
        return None;
    }
    if lon.abs() <= 1.0 || lon.abs() > 180.0 {
        return None;
    }
    if !speed.is_finite() || !density.is_finite() {
        return None;
    }
    if speed.abs() >= 200.0 || density < 0.0 || density >= 1000.0 {
        return None;
    }
    if alt <= -500 || alt >= 6000 {
        return None;
    }

    Some(RawRecord { alt, lat, lon, speed, density })
}

fn parse_log_bytes(buf: &[u8]) -> Vec<RawRow> {
    let mut rows = Vec::new();
    let mut off = 0usize;
    let mut block_t1: Option<i64> = None;
    let mut block_width: Option<f64> = None;
    let mut sub_idx: i64 = 0;

    while off + RECORD_LEN <= buf.len() {
        if let Some((t1, _t2, width)) = header_at(buf, off) {
            block_t1 = Some(t1 as i64);
            block_width = width;
            sub_idx = 0;
            off += RECORD_LEN;
            continue;
        }
        if let Some(rec) = record_at(buf, off) {
            let epoch = block_t1.map(|t1| t1 + sub_idx * 3);
            sub_idx += 1;
            off += RECORD_LEN;
            if let Some(epoch) = epoch {
                rows.push(RawRow {
                    epoch,
                    width: block_width,
                    alt: rec.alt,
                    lat: rec.lat,
                    lon: rec.lon,
                    speed: rec.speed,
                    density: rec.density,
                });
            }
            continue;
        }
        off += 1; // resync byte by byte, as in tim_gbd
    }

    rows
}

// ---------------------------------------------------------------------
// unix epoch -> "DD/MM/YYYY HH:MM:SS", without applying any time zone (the
// timestamps are already in local time, unlike TIM) and without external
// dependencies.
// ---------------------------------------------------------------------

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    // Howard Hinnant's algorithm (civil_from_days), public domain.
    let z = z + 719468;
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

fn format_date_time(epoch: i64) -> String {
    let days = epoch.div_euclid(86400);
    let secs_of_day = epoch.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    format!("{d:02}/{m:02}/{y:04} {hour:02}:{minute:02}:{second:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_header(buf: &mut Vec<u8>, t1: u32, t2: u32) {
        buf.extend_from_slice(&t1.to_le_bytes());
        buf.extend_from_slice(&t2.to_le_bytes());
        buf.extend_from_slice(&[0u8; 24]); // rest of the block, not interpreted
    }

    fn push_record(buf: &mut Vec<u8>, lat_deg: f64, lon_deg: f64, speed: f32, density: f32, alt: i16) {
        buf.extend_from_slice(&4i16.to_le_bytes()); // code
        buf.extend_from_slice(&alt.to_le_bytes());
        buf.extend_from_slice(&0i32.to_le_bytes()); // reserved
        buf.extend_from_slice(&lat_deg.to_radians().to_le_bytes());
        buf.extend_from_slice(&lon_deg.to_radians().to_le_bytes());
        buf.extend_from_slice(&speed.to_le_bytes());
        buf.extend_from_slice(&density.to_le_bytes());
    }

    #[test]
    fn parses_header_plus_two_records() {
        let mut buf = Vec::new();
        push_header(&mut buf, 1_000_000_000, 1_000_000_010);
        push_record(&mut buf, -33.5, -60.1, 12.5, 3.4, 50);
        push_record(&mut buf, -33.51, -60.11, 10.0, 3.1, 52);

        let rows = parse_log_bytes(&buf);
        assert_eq!(rows.len(), 2);

        assert_eq!(rows[0].epoch, 1_000_000_000);
        assert!((rows[0].lat - (-33.5)).abs() < 1e-9);
        assert!((rows[0].lon - (-60.1)).abs() < 1e-9);
        assert!((rows[0].speed - 12.5).abs() < 1e-4);
        assert!((rows[0].density - 3.4).abs() < 1e-4);
        assert_eq!(rows[0].alt, 50);
        assert_eq!(format_date_time(rows[0].epoch), "09/09/2001 01:46:40");

        assert_eq!(rows[1].epoch, 1_000_000_003); // block + sub_idx(1)*3
        assert_eq!(format_date_time(rows[1].epoch), "09/09/2001 01:46:43");
    }

    #[test]
    fn working_width_comes_from_the_block_header() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&1_000_000_000u32.to_le_bytes());
        buf.extend_from_slice(&1_000_000_015u32.to_le_bytes());
        buf.extend_from_slice(&3.4f32.to_le_bytes()); // density
        buf.extend_from_slice(&7.04f32.to_le_bytes()); // km/h
        buf.extend_from_slice(&5.6672f32.to_le_bytes()); // ha/h
        buf.extend_from_slice(&[0u8; 12]);
        push_record(&mut buf, -33.5, -60.1, 7.0, 3.4, 50);
        // Stopped block: no width of its own.
        push_header(&mut buf, 1_000_000_020, 1_000_000_030);
        push_record(&mut buf, -33.5, -60.1, 0.0, 0.0, 50);
        let rows = parse_log_bytes(&buf);
        assert_eq!(rows.len(), 2);
        assert!((rows[0].width.unwrap() - 8.05).abs() < 0.01, "{:?}", rows[0].width);
        assert_eq!(rows[1].width, None);
    }

    #[test]
    fn records_before_any_header_are_discarded() {
        let mut buf = Vec::new();
        push_record(&mut buf, -33.5, -60.1, 12.5, 3.4, 50); // no header before it: no time context
        push_header(&mut buf, 1_000_000_000, 1_000_000_010);
        push_record(&mut buf, -33.5, -60.1, 12.5, 3.4, 50);

        let rows = parse_log_bytes(&buf);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn junk_bytes_resync_byte_by_byte() {
        let mut buf = vec![0xFFu8; 17]; // junk before the first valid block
        push_header(&mut buf, 1_000_000_000, 1_000_000_010);
        push_record(&mut buf, -33.5, -60.1, 12.5, 3.4, 50);

        let rows = parse_log_bytes(&buf);
        assert_eq!(rows.len(), 1);
    }

    #[test]
    fn detects_log_folder_recursively_and_ignores_unrelated_logs() {
        let dir = std::env::temp_dir().join(format!("bonconverter-leaf-detect-{}", std::process::id()));
        let field_dir = dir.join("jobs").join("FIELD4");
        std::fs::create_dir_all(&field_dir).unwrap();

        let mut valid = Vec::new();
        push_header(&mut valid, 1_000_000_000, 1_000_000_010);
        push_record(&mut valid, -33.5, -60.1, 12.5, 3.4, 50);
        std::fs::write(field_dir.join("FIELD4.log"), &valid).unwrap();
        std::fs::write(field_dir.join("Lote001_0001.log"), &valid).unwrap();

        // Unrelated .log in another folder, with no valid record: must not match.
        let other_dir = dir.join("other_software");
        std::fs::create_dir_all(&other_dir).unwrap();
        std::fs::write(other_dir.join("install.log"), b"some random text, not a Leaf log").unwrap();

        let format = LeafAgrotronicsLog;
        let groups = format.detect(&FileIndex::build(&dir));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].unit_name, "jobs - FIELD4");
        assert_eq!(groups[0].paths.len(), 2);

        std::fs::remove_dir_all(&dir).ok();
    }
}
