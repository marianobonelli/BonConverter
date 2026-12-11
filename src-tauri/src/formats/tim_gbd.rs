//! TIM/CS-ORO format (the one proMAP-Siembra reads): raw seeding log `.gbd`.
//!
//! The file holds 48-byte position records mixed with other record types,
//! not at a fixed stride: records are found by scanning byte by byte for the
//! `0x18` marker plus a valid checksum (see [`find_record_offsets`]). Layout
//! of a position record (multi-byte values little endian):
//!
//! | byte   | field                                                      |
//! |--------|------------------------------------------------------------|
//! | 0      | record type, `0x18`                                        |
//! | 1      | latitude, whole degrees (south)                            |
//! | 2      | latitude, arc minutes + 128                                |
//! | 3..5   | latitude, u16 in 1/3,600,000 of a degree                   |
//! | 5      | longitude, whole degrees (west)                            |
//! | 6      | longitude, arc minutes + 128                               |
//! | 7..9   | longitude, u16 in 1/3,600,000 of a degree                  |
//! | 9      | speed, tenths of km/h                                      |
//! | 13..19 | year - 2000, month, day, hour, minute, second (UTC)        |
//! | 26..28 | plants per meter, tenths (see [`density`])                 |
//! | 47     | checksum: the 48 bytes add up to 0 mod 256                 |
//!
//! Each `.gbd` file is its own convertible unit: merging several files is
//! handled by the app's "merged" mode.
//!
//! The device records in UTC: `FECHA_HORA` is converted to the local time of
//! the time zone where the field is, according to its coordinates (see
//! `super::FieldClock`).

use crate::fsindex::FileIndex;
use crate::model::{DetectedGroup, FieldSpec, FieldValue, Feature, Geometry, ParsedUnit};

use super::MonitorFormat;

const RECORD_LEN: usize = 48;
const ARCMIN_BIAS: i32 = 128;
const FINE_SCALE: f64 = 3_600_000.0;

pub struct TimGbd;

impl MonitorFormat for TimGbd {
    fn id(&self) -> &'static str {
        "tim_gbd"
    }

    fn label(&self) -> &'static str {
        "TIM (.gbd)"
    }

    fn output_suffix(&self) -> &'static str {
        "siembra"
    }

    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup> {
        // The .gbd extension is TIM's own: every .gbd is a candidate, and if
        // it has no valid record `check` shows it as not convertible (rather
        // than silently dropping it, leaving the user wondering why it
        // doesn't show up).
        //
        // The unit is the FILE, not the folder (unlike Verion): there can be
        // several .gbd files in the same folder (e.g. LOTE0001.GBD,
        // LOTE0002.GBD, Lote2.gbd side by side). The file name without
        // extension is the base of the label so it is unique even across
        // files with the same name in different folders.
        index
            .with_ext("gbd")
            .map(|f| DetectedGroup {
                format_id: self.id(),
                format_label: self.label(),
                unit_name: super::relative_label(&index.root, &f.path.with_extension("")),
                paths: vec![f.path.clone()],
                sub_unit: None,
            })
            .collect()
    }

    fn empty_reason(&self) -> &'static str {
        "has no valid seeding record: the file is empty or damaged (or it wasn't recorded by a TIM monitor)."
    }

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String> {
        let path = group
            .paths
            .first()
            .ok_or_else(|| "TIM group without a .gbd file".to_string())?;
        let buf = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let rows = parse_records(&buf, None);

        // Output columns, in this order.
        let fields = vec![
            FieldSpec::numeric("DENSIDAD", 5, 1),
            FieldSpec::numeric("VELOCIDAD", 5, 1),
            FieldSpec::text("FECHA_HORA", 19),
        ];

        let features = rows
            .into_iter()
            .map(|r| Feature {
                geometry: Geometry::Point { x: r.lon, y: r.lat },
                values: vec![
                    FieldValue::Number(r.density),
                    FieldValue::Number(r.speed),
                    FieldValue::Text(r.date_time),
                ],
            })
            .collect();

        Ok(ParsedUnit { name: group.unit_name.clone(), fields, features, warnings: Vec::new(), layer: None })
    }
}

struct ParsedRow {
    lat: f64,
    lon: f64,
    speed: f64,
    density: f64,
    date_time: String,
}

fn checksum_ok(buf: &[u8], off: usize) -> bool {
    if off + RECORD_LEN > buf.len() {
        return false;
    }
    if buf[off] != 0x18 {
        return false;
    }
    let mut sum: u32 = 0;
    for b in 0..RECORD_LEN {
        sum = (sum + buf[off + b] as u32) & 0xFF;
    }
    sum == 0
}

/// The 8-bit checksum alone is not enough to rule out false positives in
/// large files (binary noise that happens to add up to 0 mod 256): the
/// date/time/position must also fall in a plausible range. The year can be
/// 2000 (device clock not set), so the range is deliberately wide: it
/// doesn't filter on how plausible the date itself is, it only drops values
/// that aren't even a valid calendar value for 1 byte.
fn plausible(buf: &[u8], off: usize) -> bool {
    let year = 2000 + buf[off + 13] as i32;
    let month = buf[off + 14];
    let day = buf[off + 15];
    let hour = buf[off + 16];
    let minute = buf[off + 17];
    let second = buf[off + 18];
    if !(2000..=2099).contains(&year) {
        return false;
    }
    if !(1..=12).contains(&month) {
        return false;
    }
    if !(1..=31).contains(&day) {
        return false;
    }
    if hour > 23 || minute > 59 || second > 59 {
        return false;
    }
    let lat_deg = buf[off + 1];
    let lon_deg = buf[off + 5];
    !(lat_deg > 90 || lon_deg > 180)
}

/// Position records of the file, in order. A piece of another record type
/// can pass the checksum and plausibility checks by chance (e.g. a year 2089
/// position in the South Atlantic, which would also swallow the real record
/// starting 2 bytes later). So all candidates are gathered first, even if
/// they overlap; the ones far from the rest (more than 2 years or more than
/// 1 degree from the file's median) are dropped, and only then are they
/// picked in order without overlapping.
fn find_record_offsets(buf: &[u8]) -> Vec<usize> {
    let candidates: Vec<usize> = (0..=buf.len().saturating_sub(RECORD_LEN))
        .filter(|&off| buf[off] == 0x18 && checksum_ok(buf, off) && plausible(buf, off))
        .collect();
    let median = |byte: usize| -> i32 {
        let mut v: Vec<i32> = candidates.iter().map(|&o| i32::from(buf[o + byte])).collect();
        v.sort_unstable();
        v.get(v.len() / 2).copied().unwrap_or(0)
    };
    let (year, lat_deg, lon_deg) = (median(13), median(1), median(5));
    let consistent = |o: usize| {
        (i32::from(buf[o + 13]) - year).abs() <= 2
            && (i32::from(buf[o + 1]) - lat_deg).abs() <= 1
            && (i32::from(buf[o + 5]) - lon_deg).abs() <= 1
    };
    let mut positions = Vec::new();
    let mut next = 0usize;
    for off in candidates {
        if off >= next && consistent(off) {
            positions.push(off);
            next = off + RECORD_LEN;
        }
    }
    positions
}

fn decode_coord(deg: u8, arcmin_biased: u8, fine_lo: u8, fine_hi: u8) -> f64 {
    let arcmin = arcmin_biased as i32 - ARCMIN_BIAS;
    let fine = fine_lo as i32 + fine_hi as i32 * 256;
    deg as f64 + arcmin as f64 / 60.0 + fine as f64 / FINE_SCALE
}

// Howard Hinnant: days since 1970-01-01 <-> civil date. Local copy,
// independent from the one in `shapefile.rs` (private there): this one also
// needs the civil->days direction, which `shapefile.rs` doesn't.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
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

/// `fixed_offset`: fixed offset from UTC, in seconds (tests only). With
/// `None`, local time is that of the time zone where the field is,
/// according to its coordinates (`FieldClock`).
fn parse_records(buf: &[u8], fixed_offset: Option<i64>) -> Vec<ParsedRow> {
    // Everything in UTC first, so the time zone can be picked from the
    // coordinates before building the dates.
    let decoded: Vec<(f64, f64, &[u8], i64)> = find_record_offsets(buf)
        .into_iter()
        .map(|off| {
            let rec = &buf[off..off + RECORD_LEN];
            let lat = -decode_coord(rec[1], rec[2], rec[3], rec[4]); // South
            let lon = -decode_coord(rec[5], rec[6], rec[7], rec[8]); // West

            let year = 2000 + rec[13] as i64;
            let month = rec[14] as i64;
            let day = rec[15] as i64;
            let hour_utc = rec[16] as i64;
            let minute = rec[17] as i64;
            let second = rec[18] as i64;
            let utc_secs = days_from_civil(year, month, day) * 86400
                + hour_utc * 3600
                + minute * 60
                + second;
            (lat, lon, rec, utc_secs)
        })
        .collect();

    let mut clock = match fixed_offset {
        Some(offset) => super::FieldClock::fixed(offset),
        None => super::FieldClock::for_points(decoded.iter().map(|&(lat, lon, _, _)| (lon, lat))),
    };

    decoded
        .into_iter()
        .map(|(lat, lon, rec, utc_secs)| {
            // Shifted to local time by adding seconds: the day changes on
            // its own if the offset crosses midnight.
            let local_secs = utc_secs + clock.offset_seconds(utc_secs);

            let local_days = local_secs.div_euclid(86400);
            let secs_of_day = local_secs.rem_euclid(86400);
            let (ly, lm, ld) = civil_from_days(local_days);
            let lh = secs_of_day / 3600;
            let lmin = (secs_of_day % 3600) / 60;
            let lsec = secs_of_day % 60;

            let date = format!("{ld:02}/{lm:02}/{ly}");
            let time = format!("{lh:02}:{lmin:02}:{lsec:02}");

            ParsedRow {
                lat,
                lon,
                speed: rec[9] as f64 / 10.0,
                density: density(rec),
                date_time: format!("{date} {time}"),
            }
        })
        .collect()
}

/// Plants per meter: 16 bits (byte 26 low, byte 27 high) in tenths. Values
/// above 25.5 plants/m (wheat, dense soybean) need the high byte. Bit 0x80
/// of byte 27 is set on some devices and is not part of the number.
fn density(rec: &[u8]) -> f64 {
    f64::from(u16::from(rec[26]) | (u16::from(rec[27] & 0x7F) << 8)) / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a valid 48-byte record (checksum + plausible) by hand, so the
    /// fast test doesn't depend on sample files.
    fn build_record(
        lat_deg: u8,
        lat_arcmin_biased: u8,
        lat_fine: u16,
        lon_deg: u8,
        lon_arcmin_biased: u8,
        lon_fine: u16,
        speed_x10: u8,
        year_off: u8,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        density_x10: u8,
    ) -> [u8; RECORD_LEN] {
        let mut rec = [0u8; RECORD_LEN];
        rec[0] = 0x18;
        rec[1] = lat_deg;
        rec[2] = lat_arcmin_biased;
        rec[3] = (lat_fine & 0xFF) as u8;
        rec[4] = (lat_fine >> 8) as u8;
        rec[5] = lon_deg;
        rec[6] = lon_arcmin_biased;
        rec[7] = (lon_fine & 0xFF) as u8;
        rec[8] = (lon_fine >> 8) as u8;
        rec[9] = speed_x10;
        rec[13] = year_off;
        rec[14] = month;
        rec[15] = day;
        rec[16] = hour;
        rec[17] = minute;
        rec[18] = second;
        rec[26] = density_x10;

        let mut sum: u32 = 0;
        for b in 0..RECORD_LEN - 1 {
            sum = (sum + rec[b] as u32) & 0xFF;
        }
        rec[47] = ((256 - sum) & 0xFF) as u8;
        rec
    }

    #[test]
    fn decodes_known_record() {
        // Lat -33 degrees, 30 arcmin (128+30=158), fine 0 -> -33.5
        // Lon -60 degrees, 6 arcmin (128+6=134), fine 0 -> -60.1
        let rec = build_record(33, 158, 0, 60, 134, 0, 123, 26, 11, 24, 13, 5, 9, 34);
        assert!(checksum_ok(&rec, 0));
        assert!(plausible(&rec, 0));

        let rows = parse_records(&rec, Some(-3 * 3600));
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert!((r.lat - (-33.5)).abs() < 1e-9);
        assert!((r.lon - (-60.1)).abs() < 1e-9);
        assert!((r.speed - 12.3).abs() < 1e-9);
        assert!((r.density - 3.4).abs() < 1e-9);
        // 2026-11-24 13:05:09 UTC - 3h = 2026-11-24 10:05:09 local
        assert_eq!(r.date_time, "24/11/2026 10:05:09");
    }

    /// Recomputes the checksum after editing bytes by hand.
    fn fix_checksum(rec: &mut [u8; RECORD_LEN]) {
        let sum = rec[..RECORD_LEN - 1].iter().map(|&b| u32::from(b)).sum::<u32>() & 0xFF;
        rec[RECORD_LEN - 1] = ((256 - sum) & 0xFF) as u8;
    }

    #[test]
    fn a_stray_record_far_away_does_not_hide_the_real_one() {
        // 2 stray bytes + the first 46 of a real record pass the checksum and
        // plausibility checks (year 2000 + byte 11 of the real one, somewhere
        // else on the map), and must not swallow the real record.
        let real = |s: u8, tweak: u8| {
            let mut r = build_record(33, 158, 0, 60, 134, 0, 50, 26, 10, 31, 17, 9, s, 29);
            r[12] = 1;
            r[40] = tweak;
            fix_checksum(&mut r);
            r
        };
        let (second, b1) = (0..=255u8)
            .map(|t| real(2, t))
            .map(|r| (r, r[RECORD_LEN - 1].wrapping_add(r[RECORD_LEN - 2]).wrapping_sub(0x18)))
            .find(|&(_, b1)| b1 <= 90)
            .unwrap();
        let mut buf = real(1, 0).to_vec();
        let stray_at = buf.len();
        buf.extend_from_slice(&[0x18, b1]);
        buf.extend_from_slice(&second);
        buf.extend_from_slice(&real(3, 0));
        assert!(checksum_ok(&buf, stray_at) && plausible(&buf, stray_at), "the false positive must pass the filters");
        let offs = find_record_offsets(&buf);
        assert_eq!(offs, vec![0, stray_at + 2, stray_at + 2 + RECORD_LEN]);
    }

    #[test]
    fn density_above_25_5_uses_the_high_byte() {
        // proMAP shows 34.7 plants/m; byte 26 = 91, byte 27 = 0x81.
        let mut rec = build_record(33, 158, 0, 60, 134, 0, 50, 26, 11, 24, 13, 5, 9, 91);
        rec[27] = 0x81;
        rec[47] = rec[47].wrapping_sub(0x81);
        assert!(checksum_ok(&rec, 0));
        let rows = parse_records(&rec, Some(0));
        assert!((rows[0].density - 34.7).abs() < 1e-9, "{}", rows[0].density);
        // Bit 0x80 alone doesn't change the value.
        assert!((density(&{ let mut r = rec; r[27] = 0x80; r }) - 9.1).abs() < 1e-9);
    }

    #[test]
    fn local_time_crosses_midnight_backwards() {
        // 2026-11-24 01:00:00 UTC - 3h = 2026-11-23 22:00:00 local
        let rec = build_record(33, 158, 0, 60, 134, 0, 0, 26, 11, 24, 1, 0, 0, 0);
        let rows = parse_records(&rec, Some(-3 * 3600));
        assert_eq!(rows[0].date_time, "23/11/2026 22:00:00");
    }

    #[test]
    fn find_record_offsets_scans_byte_by_byte_not_fixed_stride() {
        let rec = build_record(33, 158, 0, 60, 134, 0, 10, 26, 1, 1, 0, 0, 0, 0);
        // A junk byte misaligns the next record relative to a fixed stride of
        // 48: the scanner must still find it.
        let mut buf = vec![0xFFu8];
        buf.extend_from_slice(&rec);
        buf.push(0xFF);
        buf.extend_from_slice(&rec);

        let offsets = find_record_offsets(&buf);
        assert_eq!(offsets, vec![1, 50]);
    }
}
