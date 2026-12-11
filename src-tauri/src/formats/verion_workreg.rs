//! Verion format (Vcom 7.0/10.0): `WorkReg.txt`, the same one Agromapas reads.
//!
//! A comma-separated text file. The first line is the header
//! (`1:WGS84-File,Latitud,Longitud,Fecha,<channel>[<unit>],...`); each
//! following row starts with a two-letter row type, then latitude, longitude
//! and date, then one value per channel. Only the `WK` and `SP` rows (work
//! records) are converted; the other row types (e.g. `AL` alarms) are
//! dropped.
//!
//! Output: `FECHA_HORA` as `DD/MM/YYYY HH:MM:SS` (the device writes it as
//! `MM/DD/YYYY hh:mm:ss AM/PM`), columns with clean names
//! (`Velocidad[Km/h]` -> `VELOCIDAD`, `P1-DT[Kg/Ha]` -> `P1_DT`), `ANCHO` (m)
//! from the folder's `machine.cfg`, and the "labor" suffix because both
//! planters and fertilizer spreaders use the same format.

use std::path::Path;

use crate::fsindex::FileIndex;
use crate::model::{DetectedGroup, FieldSpec, FieldValue, Feature, Geometry, ParsedUnit};

use super::MonitorFormat;

const ROW_TYPES_INCLUDED: [&str; 2] = ["WK", "SP"];

pub struct VerionWorkReg;

impl MonitorFormat for VerionWorkReg {
    fn id(&self) -> &'static str {
        "verion_workreg"
    }

    fn label(&self) -> &'static str {
        "Verion (WorkReg.txt)"
    }

    fn output_suffix(&self) -> &'static str {
        "labor"
    }

    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup> {
        index
            .named("workreg.txt")
            .map(|f| DetectedGroup {
                format_id: self.id(),
                format_label: self.label(),
                // The unit is the field folder (the file is always WorkReg.txt).
                unit_name: super::relative_label(&index.root, f.parent()),
                paths: vec![f.path.clone()],
                sub_unit: None,
            })
            .collect()
    }

    fn empty_reason(&self) -> &'static str {
        "has no work rows (WK/SP) with valid coordinates: the monitor never recorded the job or the file is empty."
    }

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String> {
        let path = group
            .paths
            .first()
            .ok_or_else(|| "Verion group without a WorkReg.txt file".to_string())?;
        let (field_names, rows) = parse_workreg(path)
            .map_err(|e| format!("{}: {e}", path.display()))?;

        let width = path.parent().and_then(machine_width);
        let mut fields = vec![FieldSpec::text("FECHA_HORA", 19)];
        fields.extend(clean_field_names(&field_names).into_iter().map(|n| FieldSpec::numeric(n, 14, 2)));
        fields.push(FieldSpec::numeric("ANCHO", 6, 2));

        let features = rows
            .into_iter()
            .map(|row| {
                let mut values = Vec::with_capacity(fields.len());
                values.push(FieldValue::Text(date_24h(&row.date)));
                for v in row.values {
                    values.push(match v {
                        Some(n) => FieldValue::Number(n),
                        None => FieldValue::Null,
                    });
                }
                values.push(width.map(FieldValue::Number).unwrap_or(FieldValue::Null));
                Feature { geometry: Geometry::Point { x: row.lon, y: row.lat }, values }
            })
            .collect();

        Ok(ParsedUnit { name: group.unit_name.clone(), fields, features, warnings: Vec::new(), layer: None })
    }
}

/// DBF column name from the header: without the unit in brackets,
/// uppercased and with `_` instead of `-`, spaces or symbols, accents removed
/// ("Velocidad[Km/h]" -> "VELOCIDAD", "P1-DT[Kg/Ha]" -> "P1_DT"). The units
/// are documented in docs/log-formats.md.
fn clean_field_names(raw: &[String]) -> Vec<String> {
    let mut used: Vec<String> = vec!["FECHA_HORA".into(), "ANCHO".into()];
    raw.iter()
        .map(|name| {
            let base = name.split('[').next().unwrap_or(name).trim();
            let mut clean = String::new();
            for c in base.chars() {
                let c = match c {
                    'á' | 'Á' => 'A',
                    'é' | 'É' => 'E',
                    'í' | 'Í' => 'I',
                    'ó' | 'Ó' => 'O',
                    'ú' | 'Ú' | 'ü' | 'Ü' => 'U',
                    'ñ' | 'Ñ' => 'N',
                    c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase(),
                    _ => '_',
                };
                if !(c == '_' && (clean.is_empty() || clean.ends_with('_'))) {
                    clean.push(c);
                }
            }
            let clean: String = clean.trim_end_matches('_').chars().take(10).collect();
            let base = if clean.is_empty() { "CAMPO".to_string() } else { clean };
            let mut candidate = base.clone();
            let mut n = 2;
            while used.contains(&candidate) {
                let suffix = n.to_string();
                candidate = base.chars().take(10 - suffix.len()).collect::<String>() + &suffix;
                n += 1;
            }
            used.push(candidate.clone());
            candidate
        })
        .collect()
}

/// "10/20/2026 07:04:26 PM" (as the device writes it) -> "20/10/2026
/// 19:04:26". Without AM/PM it is left as is.
fn date_24h(raw: &str) -> String {
    let t = raw.trim();
    let upper = t.to_ascii_uppercase();
    let pm = upper.ends_with("PM");
    if !(pm || upper.ends_with("AM")) {
        return t.to_string();
    }
    let body = t[..t.len() - 2].trim();
    let Some((date, time)) = body.split_once(' ') else { return t.to_string() };
    let d: Vec<&str> = date.split('/').collect();
    let h: Vec<&str> = time.trim().split(':').collect();
    let num = |s: &str| s.trim().parse::<u32>().ok();
    match (d.as_slice(), h.as_slice()) {
        ([mm, dd, yyyy], [hh, mi, ss]) => match (num(mm), num(dd), num(yyyy), num(hh), num(mi), num(ss)) {
            (Some(mm), Some(dd), Some(yyyy), Some(hh), Some(mi), Some(ss)) if (1..=12).contains(&hh) => {
                let hh24 = match (pm, hh) {
                    (false, 12) => 0,
                    (true, 12) => 12,
                    (true, h) => h + 12,
                    (false, h) => h,
                };
                format!("{dd:02}/{mm:02}/{yyyy:04} {hh24:02}:{mi:02}:{ss:02}")
            }
            _ => t.to_string(),
        },
        _ => t.to_string(),
    }
}

/// `AnchoAplicacion` (m) from the `machine.cfg` the device writes next to
/// WorkReg.txt (the `HH-MM-SS_machine.cfg` files are old copies).
fn machine_width(dir: &Path) -> Option<f64> {
    let entry = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case("machine.cfg"))?;
    let text = read_latin1(&entry.path()).ok()?;
    text.lines()
        .find_map(|l| l.trim().strip_prefix("AnchoAplicacion=").map(str::trim).map(str::to_string))
        .and_then(|v| v.replace(',', ".").parse::<f64>().ok())
        .filter(|w| w.is_finite() && *w > 0.0)
}

struct ParsedRow {
    lat: f64,
    lon: f64,
    date: String,
    values: Vec<Option<f64>>,
}

fn read_latin1(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(bytes.into_iter().map(|b| b as char).collect())
}

fn split_csv_line(line: &str) -> Vec<&str> {
    line.split(',').collect()
}

fn parse_header(line: &str) -> Vec<String> {
    let after_colon = match line.find(':') {
        Some(i) => &line[i + 1..],
        None => line,
    };
    let cols = split_csv_line(after_colon.trim());
    cols.iter().skip(4).map(|s| s.to_string()).collect()
}

fn parse_workreg(path: &Path) -> std::io::Result<(Vec<String>, Vec<ParsedRow>)> {
    let text = read_latin1(path)?;
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
        .collect();

    if lines.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let field_names = parse_header(lines[0]);
    let mut rows = Vec::new();

    for line in &lines[1..] {
        let cols = split_csv_line(line);
        let row_type = cols[0];
        if !ROW_TYPES_INCLUDED.contains(&row_type) {
            continue;
        }
        if cols.len() != 4 + field_names.len() {
            continue;
        }

        let lat = match parse_float_loose(cols[1]) {
            Some(v) if v.is_finite() && v.abs() <= 90.0 => v,
            _ => continue,
        };
        let lon = match parse_float_loose(cols[2]) {
            Some(v) if v.is_finite() && v.abs() <= 180.0 => v,
            _ => continue,
        };

        let date = cols[3].to_string();
        let values = (0..field_names.len())
            .map(|f| parse_float_loose(cols[4 + f]).filter(|v| v.is_finite()))
            .collect();

        rows.push(ParsedRow { lat, lon, date, values });
    }

    Ok((field_names, rows))
}

/// Equivalent to JS `parseFloat`: takes the longest numeric prefix of the
/// string (without requiring the whole string to be a valid number, unlike
/// `str::parse`), to tolerate columns with trailing junk.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sample_workreg() {
        let dir = std::env::temp_dir().join(format!("bonconverter-verion-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("WorkReg.txt");
        std::fs::write(
            &file,
            "1:WGS84-File,Latitud,Longitud,Fecha,Velocidad[Km/h],P1-DT[Kg/Ha]\r\n\
             WK,-33.5,-60.1,24/11/2026 10:00:00,12.34,150.00\r\n\
             AL,-33.5,-60.1,24/11/2026 10:00:01,Alarm message\r\n\
             SP,-33.5001,-60.1001,24/11/2026 10:00:02,0.00,0.00\r\n",
        )
        .unwrap();

        let (field_names, rows) = parse_workreg(&file).unwrap();
        assert_eq!(field_names, vec!["Velocidad[Km/h]", "P1-DT[Kg/Ha]"]);
        assert_eq!(rows.len(), 2); // the AL row is dropped
        assert_eq!(rows[0].values, vec![Some(12.34), Some(150.0)]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn clean_names_24h_dates_and_width_from_machine_cfg() {
        let names: Vec<String> = ["Velocidad[Km/h]", "Altura[m]", "HDOP", "P1-DT[Kg/Ha]", "P1-DR[Kg/Ha]", "Presión [bar]"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(clean_field_names(&names), vec!["VELOCIDAD", "ALTURA", "HDOP", "P1_DT", "P1_DR", "PRESION"]);
        let repeated: Vec<String> = ["HDOP", "HDOP", "HDOP", "Velocidad[Km/h]", "Velocidad [m/s]"].iter().map(|s| s.to_string()).collect();
        assert_eq!(clean_field_names(&repeated), vec!["HDOP", "HDOP2", "HDOP3", "VELOCIDAD", "VELOCIDAD2"]);
        assert_eq!(date_24h("10/20/2026 07:04:26 PM"), "20/10/2026 19:04:26");
        assert_eq!(date_24h("10/21/2026 12:05:00 AM"), "21/10/2026 00:05:00");
        assert_eq!(date_24h("10/21/2026 12:05:00 PM"), "21/10/2026 12:05:00");
        assert_eq!(date_24h("24/11/2026 10:00:00"), "24/11/2026 10:00:00");

        let dir = std::env::temp_dir().join(format!("bonconverter-verion-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Machine.cfg"), "SoftwareVersion=FERTIL3P-9.0sg\r\nAnchoAplicacion=7.7\r\n").unwrap();
        assert_eq!(machine_width(&dir), Some(7.7));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detects_workreg_case_insensitive_recursively() {
        let dir = std::env::temp_dir().join(format!("bonconverter-verion-detect-{}", std::process::id()));
        let field_dir = dir.join("Farm A").join("15-10").join("Field 3");
        std::fs::create_dir_all(&field_dir).unwrap();
        std::fs::write(field_dir.join("workreg.txt"), "1:WGS84-File,Latitud,Longitud,Fecha\r\n").unwrap();

        let format = VerionWorkReg;
        let groups = format.detect(&FileIndex::build(&dir));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].unit_name, "Farm A - 15-10 - Field 3");

        std::fs::remove_dir_all(&dir).ok();
    }
}
