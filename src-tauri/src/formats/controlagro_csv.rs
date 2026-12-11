//! ControlAgro CAS format: raw `LOG.CSV` (the same one MHS reads).
//!
//! Only seeding reports (`SIE.*`) are converted; everything else in the log
//! (alarms, warnings, field changes, etc.) is dropped. `#SIID_ID#` and
//! `#DATETIME#` exist for compatibility with the shapefiles MHS writes.
//!
//! Unlike the other formats in this folder, the convertible "unit" here is a
//! FOLDER that directly contains one or more `.csv` files (not each file on
//! its own): all the `.csv` files of a folder are concatenated and sorted by
//! date/time before being written, so a folder with several days of logging
//! becomes a single output.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::fsindex::{self, FileIndex};
use crate::model::{DetectedGroup, FieldSpec, FieldValue, Feature, Geometry, ParsedUnit};

use super::MonitorFormat;

const INFO_SIE_FIELD_COUNT: usize = 21;

pub struct ControlAgroCsv;

impl MonitorFormat for ControlAgroCsv {
    fn id(&self) -> &'static str {
        "controlagro_csv"
    }

    fn label(&self) -> &'static str {
        "ControlAgro (LOG.CSV)"
    }

    fn output_suffix(&self) -> &'static str {
        "siembra"
    }

    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup> {
        // Only the .csv files that are a CAS log: otherwise any .csv
        // (Precision Planting summaries, spreadsheets, ...) would show up in
        // the list as ControlAgro and then give an empty shapefile.
        let mut by_dir: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        for f in index.with_ext("csv") {
            if looks_like_cas_log(&f.path) {
                by_dir.entry(f.parent().to_path_buf()).or_default().push(f.path.clone());
            }
        }
        by_dir
            .into_iter()
            .map(|(dir, paths)| DetectedGroup {
                format_id: self.id(),
                format_label: self.label(),
                unit_name: super::relative_label(&index.root, &dir),
                paths,
                sub_unit: None,
            })
            .collect()
    }

    fn empty_reason(&self) -> &'static str {
        "the log has no seeding reports (SIE.*) with coordinates: it only has alarms, warnings or other events, or the monitor never seeded with GPS."
    }

    fn dose_fields(&self) -> &'static [(&'static str, &'static str)] {
        &[
            ("DS", "DS · seeding rate (thousand seeds/ha; kg/ha for small grains)"),
            ("DI", "DI · seeds per meter"),
            ("DF", "DF · fertilizer rate (kg/ha)"),
        ]
    }

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String> {
        let mut records = Vec::new();
        for path in &group.paths {
            let recs = parse_csv_file(path).map_err(|e| format!("{}: {e}", path.display()))?;
            records.extend(recs);
        }
        records.sort_by_key(|r| r.ticks);

        let fields = field_specs();
        let features = records
            .into_iter()
            .map(|r| Feature {
                geometry: Geometry::Point { x: r.lon, y: r.lat },
                values: build_values(&r),
            })
            .collect();

        Ok(ParsedUnit { name: group.unit_name.clone(), fields, features, warnings: Vec::new(), layer: None })
    }
}

// ---------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------

struct Record {
    ticks: i128,
    date_text: String,
    time_text: String,
    lat: f64,
    lon: f64,
    c_gps: String,
    s_gps: String,
    a_gps: String,
    vel_trac: String,
    dist_r_trac: String,
    rpm_trac: String,
    comb_trac: String,
    v_bat: String,
    march_trac: String,
    lot: String,
    report: String,
    description: String,
    info: Option<[String; INFO_SIE_FIELD_COUNT]>,
    siid_id: String,
}

fn read_latin1(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(bytes.into_iter().map(|b| b as char).collect())
}

/// Simple split by comma, honoring fields in double quotes (the quotes are
/// consumed, they don't stay in the field value).
fn split_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    for c in line.chars() {
        if c == '"' {
            in_quotes = !in_quotes;
        } else if c == ',' && !in_quotes {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

fn is_date_format(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b'/'
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[5] == b'/'
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
        && b[8].is_ascii_digit()
        && b[9].is_ascii_digit()
}

/// CAS report code in column 15: `SIE.IN`, `AL.MGPS.FA.IN`, `AV.SS01.DI.IN`,
/// ... (two or more uppercase letters, a dot and the rest).
fn is_report_code(s: &str) -> bool {
    let Some((kind, rest)) = s.split_once('.') else { return false };
    kind.len() >= 2
        && kind.bytes().all(|b| b.is_ascii_uppercase())
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'.')
}

fn is_report_row(line: &str) -> bool {
    let cols = split_csv_line(line.trim_end_matches('\r'));
    cols.len() >= 15 && is_date_format(&cols[0]) && is_report_code(cols[14].trim())
}

/// Is it a raw CAS log? The first line is the device signature
/// (`ControlAgro CAS4500 V1.13 SN:00001234`); if someone trimmed it, a row
/// shaped like a CAS report near the start is enough.
fn looks_like_cas_log(path: &Path) -> bool {
    let Ok(head) = fsindex::read_head(path, 64 * 1024) else { return false };
    let text: String = head.iter().map(|&b| b as char).collect();
    let first_line = text.split('\n').next().unwrap_or("");
    first_line.to_ascii_lowercase().contains("controlagro") || text.split('\n').any(is_report_row)
}

fn parse_csv_file(path: &Path) -> std::io::Result<Vec<Record>> {
    let text = read_latin1(path)?;
    let mut out = Vec::new();

    for raw_line in text.split('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let cols = split_csv_line(line);
        if cols.len() < 15 || !is_date_format(&cols[0]) {
            continue; // not a data row
        }

        let report = cols[14].trim().to_string();
        if !report.starts_with("SIE.") {
            continue; // seeding reports only
        }

        let date_parts: Vec<i64> = cols[0].split('/').map(|s| s.parse::<i64>().unwrap_or(0)).collect();
        let time_parts: Vec<i64> = cols[1].split(':').map(|s| s.parse::<i64>().unwrap_or(0)).collect();
        let d = *date_parts.first().unwrap_or(&0);
        let m = *date_parts.get(1).unwrap_or(&0);
        let y = *date_parts.get(2).unwrap_or(&0);
        let hh = *time_parts.first().unwrap_or(&0);
        let mi = *time_parts.get(1).unwrap_or(&0);
        let ss = *time_parts.get(2).unwrap_or(&0);

        let (lat, lon) = match (parse_float_loose(&cols[2]), parse_float_loose(&cols[3])) {
            (Some(la), Some(lo)) if la.is_finite() && lo.is_finite() => (la, lo),
            _ => continue,
        };

        let description = cols.get(15).map(|s| s.trim().to_string()).unwrap_or_default();

        let info = if report == "SIE.IS" && description == "INFO.SIE" {
            let mut arr: [String; INFO_SIE_FIELD_COUNT] = std::array::from_fn(|_| String::new());
            for (i, slot) in arr.iter_mut().enumerate() {
                *slot = cols.get(16 + i).map(|s| s.trim().to_string()).unwrap_or_default();
            }
            Some(arr)
        } else {
            None
        };

        let ticks = dotnet_ticks(y, m, d, hh, mi, ss);

        out.push(Record {
            ticks,
            date_text: cols[0].clone(),
            time_text: cols[1].clone(),
            lat,
            lon,
            c_gps: cols[4].clone(),
            s_gps: cols[5].clone(),
            a_gps: cols[6].clone(),
            vel_trac: cols[7].clone(),
            dist_r_trac: cols[8].clone(),
            rpm_trac: cols[9].clone(),
            comb_trac: cols[10].clone(),
            v_bat: cols[11].clone(),
            march_trac: cols[12].clone(),
            lot: cols[13].clone(),
            report,
            description,
            info,
            siid_id: random_uuid_v4(),
        });
    }

    Ok(out)
}

/// Equivalent to JS `parseFloat` (same rule as the Verion converter): takes
/// the longest numeric prefix of the string.
fn parse_float_loose(s: &str) -> Option<f64> {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let digits_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    let mut mantissa_end = i;
    if mantissa_end < bytes.len() && bytes[mantissa_end] == b'.' {
        let mut j = mantissa_end + 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        mantissa_end = j;
    }
    let had_digits = (digits_start..mantissa_end).any(|k| bytes[k].is_ascii_digit());
    if !had_digits {
        return None;
    }

    let mut end = mantissa_end;
    if end < bytes.len() && (bytes[end] == b'e' || bytes[end] == b'E') {
        let mut k = end + 1;
        if k < bytes.len() && (bytes[k] == b'+' || bytes[k] == b'-') {
            k += 1;
        }
        let exp_digits_start = k;
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        if k > exp_digits_start {
            end = k;
        }
    }

    s[..end].parse::<f64>().ok()
}

fn num_or_null(raw: &str) -> Option<f64> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    parse_float_loose(t).filter(|v| v.is_finite())
}

// ---------------------------------------------------------------------
// Date/time -> .NET ticks (100 ns since 0001-01-01). Internal plumbing with
// no geographic meaning, only so that `#DATETIME#` gets the same value MHS
// would write.
// ---------------------------------------------------------------------

fn floor_div(a: i64, b: i64) -> i64 {
    let q = a / b;
    let r = a % b;
    if r != 0 && (r < 0) != (b < 0) {
        q - 1
    } else {
        q
    }
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = floor_div(if y >= 0 { y } else { y - 399 }, 400);
    let yoe = y - era * 400;
    let doy = floor_div(153 * (m + if m > 2 { -3 } else { 9 }) + 2, 5) + d - 1;
    let doe = yoe * 365 + floor_div(yoe, 4) - floor_div(yoe, 100) + doy;
    era * 146097 + doe - 719468
}

fn dotnet_ticks(y: i64, m: i64, d: i64, hh: i64, mi: i64, ss: i64) -> i128 {
    let days_since_0001 = (days_from_civil(y, m, d) + 719162) as i128;
    let ticks_at_midnight = days_since_0001 * 864_000_000_000i128;
    let ticks_of_day = (hh * 3600 + mi * 60 + ss) as i128 * 10_000_000i128;
    ticks_at_midnight + ticks_of_day
}

/// `#SIID_ID#` is a UUID generated at conversion time (it has no geographic
/// meaning and is not reproducible across runs, it is just a row
/// identifier). It is built from an entropy source already available in std
/// (no new dependency just for this).
fn random_u64() -> u64 {
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    RandomState::new().build_hasher().finish()
}

fn random_uuid_v4() -> String {
    let a = random_u64();
    let b = random_u64();
    let mut bytes = [0u8; 16];
    bytes[0..8].copy_from_slice(&a.to_be_bytes());
    bytes[8..16].copy_from_slice(&b.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0F) | 0x40; // version 4
    bytes[8] = (bytes[8] & 0x3F) | 0x80; // RFC 4122 variant
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
    )
}

// ---------------------------------------------------------------------
// DBF fields: same names/widths/decimals MHS uses, in the same order, so any
// existing process that reads these shapefiles by column name keeps working.
// ---------------------------------------------------------------------

fn field_specs() -> Vec<FieldSpec> {
    vec![
        FieldSpec::text("#SIID_ID#", 36),
        FieldSpec::text("#DATETIME#", 20),
        FieldSpec::text("FECHA_HORA", 19),
        FieldSpec::numeric("LAT", 11, 6),
        FieldSpec::numeric("LONG", 12, 6),
        FieldSpec::numeric("C_GPS", 6, 2),
        FieldSpec::text("S_GPS", 10),
        FieldSpec::text("A_GPS", 10),
        FieldSpec::numeric("VEL_TRAC", 6, 2),
        FieldSpec::numeric("DIST_R_TR", 10, 3),
        FieldSpec::numeric("RPM_TRAC", 6, 0),
        FieldSpec::numeric("COMB_TRAC", 6, 2),
        FieldSpec::numeric("V_BAT", 5, 2),
        FieldSpec::text("MARCH_TRAC", 10),
        FieldSpec::text("LOT", 10),
        FieldSpec::text("REPORT", 15),
        FieldSpec::text("DESCRIPTI", 15),
        FieldSpec::text("MS", 10),
        FieldSpec::numeric("AS", 7, 3),
        FieldSpec::numeric("SSA", 6, 2),
        FieldSpec::numeric("SFA", 6, 2),
        FieldSpec::numeric("VS", 6, 2),
        FieldSpec::numeric("VP", 6, 2),
        FieldSpec::numeric("HH", 9, 2),
        FieldSpec::numeric("DS", 10, 2),
        FieldSpec::numeric("DI", 7, 2),
        FieldSpec::numeric("SE", 7, 2),
        FieldSpec::numeric("DF", 12, 2),
        FieldSpec::text("TP", 10),
        FieldSpec::numeric("RS1", 7, 2),
        FieldSpec::numeric("RS2", 7, 2),
        FieldSpec::numeric("RS3", 7, 2),
        FieldSpec::numeric("RS4", 7, 2),
        FieldSpec::numeric("RF1", 7, 2),
        FieldSpec::numeric("RF2", 7, 2),
        FieldSpec::numeric("RF3", 7, 2),
        FieldSpec::numeric("RF4", 7, 2),
        FieldSpec::numeric("RT", 7, 2),
    ]
}

fn build_values(r: &Record) -> Vec<FieldValue> {
    let info_text = |i: usize| -> FieldValue {
        FieldValue::Text(r.info.as_ref().map(|a| a[i].clone()).unwrap_or_default())
    };
    let info_num = |i: usize| -> FieldValue {
        match r.info.as_ref().and_then(|a| num_or_null(&a[i])) {
            Some(n) => FieldValue::Number(n),
            None => FieldValue::Null,
        }
    };
    let opt_num = |raw: &str| -> FieldValue {
        match num_or_null(raw) {
            Some(n) => FieldValue::Number(n),
            None => FieldValue::Null,
        }
    };

    vec![
        FieldValue::Text(r.siid_id.clone()),
        FieldValue::Text(r.ticks.to_string()),
        FieldValue::Text(format!("{} {}", r.date_text, r.time_text)),
        FieldValue::Number(r.lat),
        FieldValue::Number(r.lon),
        opt_num(&r.c_gps),
        FieldValue::Text(r.s_gps.clone()),
        FieldValue::Text(r.a_gps.clone()),
        opt_num(&r.vel_trac),
        opt_num(&r.dist_r_trac),
        opt_num(&r.rpm_trac),
        opt_num(&r.comb_trac),
        opt_num(&r.v_bat),
        FieldValue::Text(r.march_trac.clone()),
        FieldValue::Text(r.lot.clone()),
        FieldValue::Text(r.report.clone()),
        FieldValue::Text(r.description.clone()),
        info_text(0),  // MS
        info_num(1),   // AS
        info_num(2),   // SSA
        info_num(3),   // SFA
        info_num(4),   // VS
        info_num(5),   // VP
        info_num(6),   // HH
        info_num(7),   // DS
        info_num(8),   // DI
        info_num(9),   // SE
        info_num(10),  // DF
        info_text(11), // TP
        info_num(12),  // RS1
        info_num(13),  // RS2
        info_num(14),  // RS3
        info_num(15),  // RS4
        info_num(16),  // RF1
        info_num(17),  // RF2
        info_num(18),  // RF3
        info_num(19),  // RF4
        info_num(20),  // RT
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sample_csv_filtering_non_sie_and_reading_info_sie() {
        let dir = std::env::temp_dir().join(format!("bonconverter-controlagro-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("20261030.CSV");
        std::fs::write(
            &file,
            "30/10/2026,10:15:00,-33.500000,-60.100000,1.00,G1,A1,12.50,100.000,2100,80.00,12.50,D1,LOTE1,SIE.IN,\r\n\
             30/10/2026,10:16:00,-33.500000,-60.100000,,,,,,,,,,,ALM.XX,Alarma\r\n\
             31/10/2026,11:00:00,-33.600000,-60.200000,2.00,G2,A2,15.00,200.000,2200,85.00,13.00,D2,LOTE2,SIE.IS,INFO.SIE,M1,2.5,10.0,11.0,5.0,6.0,1.5,20.0,3.0,4.0,50.0,T1,1.1,1.2,1.3,1.4,2.1,2.2,2.3,2.4,9.9\r\n",
        )
        .unwrap();

        let records = parse_csv_file(&file).unwrap();
        assert_eq!(records.len(), 2); // the ALM.XX row is dropped

        assert_eq!(records[0].report, "SIE.IN");
        assert!(records[0].info.is_none());
        assert_eq!(records[0].lat, -33.5);
        assert_eq!(records[0].lon, -60.1);

        assert_eq!(records[1].report, "SIE.IS");
        let info = records[1].info.as_ref().unwrap();
        assert_eq!(info[0], "M1"); // MS
        assert_eq!(info[11], "T1"); // TP
        assert_eq!(info[20], "9.9"); // RT

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detects_csv_folders_recursively_and_groups_by_directory() {
        let dir = std::env::temp_dir().join(format!("bonconverter-controlagro-detect-{}", std::process::id()));
        let job_dir = dir.join("jobs").join("00001234");
        std::fs::create_dir_all(&job_dir).unwrap();
        std::fs::write(
            job_dir.join("20261030.CSV"),
            "30/10/2026,10:15:00,-33.5,-60.1,,,,,,,,,,,SIE.IN,\r\n",
        )
        .unwrap();
        std::fs::write(
            job_dir.join("20261031.CSV"),
            "31/10/2026,10:15:00,-33.5,-60.1,,,,,,,,,,,SIE.IN,\r\n",
        )
        .unwrap();

        let format = ControlAgroCsv;
        let groups = format.detect(&FileIndex::build(&dir));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].paths.len(), 2);
        assert_eq!(groups[0].unit_name, "jobs - 00001234");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A folder tree with files from several brands: the Precision Planting
    /// .csv files (event log, seeding summary) must not show up as
    /// "ControlAgro (LOG.CSV)" and give an empty shapefile.
    #[test]
    fn ignores_csv_that_are_not_cas_logs_and_keeps_only_cas_files_of_a_folder() {
        let dir = std::env::temp_dir().join(format!("bonconverter-controlagro-sniff-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let pp = dir.join("DisplayUnit_1234567");
        std::fs::create_dir_all(&pp).unwrap();
        std::fs::write(
            pp.join("SeedSense_SystemLog.csv"),
            "Event Code,Start Time,End Time,System,Component,Description,Details\r\n\
             1305,sep 14 2026 00:57:45,sep 14 2026 01:04:22,vApply,vApply Module,\"Row Failure\",\"\"\r\n",
        )
        .unwrap();
        let cas = dir.join("00001234");
        std::fs::create_dir_all(&cas).unwrap();
        // With the header signature, even if there are no rows yet.
        std::fs::write(cas.join("20261030.CSV"), "ControlAgro CAS4500 V1.13 SN:00001234\r\nLOG:20261030\r\n").unwrap();
        std::fs::write(cas.join("notes.csv"), "field,rate\r\n1,2\r\n").unwrap();

        let groups = ControlAgroCsv.detect(&FileIndex::build(&dir));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].unit_name, "00001234");
        assert_eq!(groups[0].paths, vec![cas.join("20261030.CSV")]);

        // No seeding reports: not convertible, with the reason.
        let err = ControlAgroCsv.check(&groups[0]).unwrap_err();
        assert!(err.contains("SIE"), "{err}");

        std::fs::remove_dir_all(&dir).ok();
    }
}
