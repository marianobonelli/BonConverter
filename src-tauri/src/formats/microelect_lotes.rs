//! Microelect format (Siembra/Máster line): "field" folders with
//! `Descripcion.txt` + `L0.txt` (+ `Info.txt`), as the device writes them to
//! USB.
//!
//! - `Descripcion.txt`: a single comma-separated line with the column names
//!   of `L0.txt` (empty names are padding and are skipped). It always has
//!   `Latitud`/`Longitud`, and usually `Hora`/`Minutos`/`Segundos`.
//! - `L0.txt`: one comma-separated row per logged point, in the same column
//!   order as `Descripcion.txt`.
//! - `Info.txt` (optional): job summary; the field start/end date and what
//!   each of the 4 outputs was used for are taken from it.
//!
//! Unlike Verion, the width/type of each DBF field is not fixed here: it is
//! inferred from the actual values of each column.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::fsindex::FileIndex;
use crate::model::{DetectedGroup, Feature, FieldKind, FieldSpec, FieldValue, Geometry, ParsedUnit};

use super::MonitorFormat;

pub struct MicroelectFields;

impl MonitorFormat for MicroelectFields {
    fn id(&self) -> &'static str {
        "microelect_lotes"
    }

    fn label(&self) -> &'static str {
        "Microelect fields"
    }

    fn output_suffix(&self) -> &'static str {
        "siembra"
    }

    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup> {
        // Folders with the Descripcion.txt + L0.txt pair (case-insensitive).
        // A field folder has no nested fields inside: anything under one
        // already detected is ignored.
        let mut by_dir: BTreeMap<PathBuf, [Option<PathBuf>; 3]> = BTreeMap::new();
        for f in &index.files {
            let slot = match f.name_lower.as_str() {
                "descripcion.txt" => 0,
                "l0.txt" => 1,
                "info.txt" => 2,
                _ => continue,
            };
            by_dir.entry(f.parent().to_path_buf()).or_default()[slot] = Some(f.path.clone());
        }

        let mut groups: Vec<DetectedGroup> = Vec::new();
        let mut lot_dirs: Vec<PathBuf> = Vec::new();
        for (dir, [description, l0, info]) in by_dir {
            let (Some(description), Some(l0)) = (description, l0) else { continue };
            if lot_dirs.iter().any(|lot| dir.starts_with(lot)) {
                continue;
            }
            let mut paths = vec![description, l0];
            paths.extend(info);
            groups.push(DetectedGroup {
                format_id: self.id(),
                format_label: self.label(),
                unit_name: super::relative_label(&index.root, &dir),
                paths,
                sub_unit: None,
            });
            lot_dirs.push(dir);
        }
        groups
    }

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String> {
        let find = |name: &str| {
            group.paths.iter().find(|p| {
                p.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case(name)).unwrap_or(false)
            })
        };
        let description = find("Descripcion.txt").ok_or_else(|| "Microelect group without Descripcion.txt".to_string())?;
        let l0 = find("L0.txt").ok_or_else(|| "Microelect group without L0.txt".to_string())?;

        let (planned_fields, rows) = parse_lot_files(description, l0, find("Info.txt").map(PathBuf::as_path))?;
        let (fields, feature_values) = build_dbf_fields_and_values(&planned_fields, &rows);

        let features = rows
            .into_iter()
            .zip(feature_values)
            .map(|(row, values)| Feature {
                geometry: Geometry::Point { x: row.lon, y: row.lat },
                values,
            })
            .collect();

        Ok(ParsedUnit { name: group.unit_name.clone(), fields, features, warnings: Vec::new(), layer: None })
    }

    fn empty_reason(&self) -> &'static str {
        "L0.txt has no row with valid latitude/longitude: the device never recorded the job with GPS."
    }
}

// ---------------------------------------------------------------------
// Header: truncated/disambiguated (first 10 characters, numeric suffix on
// collision).
// ---------------------------------------------------------------------

fn truncate_column_names(names: &[String]) -> Vec<String> {
    let mut counts: HashMap<String, u32> = HashMap::new();
    names
        .iter()
        .map(|raw_name| {
            let base: String = if raw_name.chars().count() > 10 {
                raw_name.chars().take(10).collect()
            } else {
                raw_name.clone()
            };
            let entry = counts.entry(base.clone()).or_insert(0);
            *entry += 1;
            let n = *entry;
            if n == 1 {
                base
            } else {
                let suffix = n.to_string();
                let base_len = base.chars().count();
                let cut = base_len.saturating_sub(suffix.chars().count());
                let truncated: String = base.chars().take(cut).collect();
                truncated + &suffix
            }
        })
        .collect()
}

/// Clear names for the columns that can't be told apart once cut to 10
/// characters ("Corrimient"/"Corrimien2"..., "pulverizac"/"pulveriza2" for
/// actual and target, "Siembra->S"/"Siembra->2" for the counters). The rest
/// are cut as usual.
fn clear_name(name: &str, counter_words: &HashMap<String, String>) -> Option<String> {
    let fixed = match name {
        "Corrimiento Antena X" => "CORR_ANT_X",
        "Corrimiento Antena Y" => "CORR_ANT_Y",
        "Corrimiento Antena V" => "CORR_ANT_V",
        "Corrimiento Antena H" => "CORR_ANT_H",
        "Rendimiento Instantaneo Forraje" => "REND_INST",
        "Acumulador Rendimiento Forraje" => "REND_ACUM",
        "pulverizacion_real" => "PULV_REAL",
        "pulverizacion_target" => "PULV_OBJ",
        _ => "",
    };
    if !fixed.is_empty() {
        return Some(fixed.to_string());
    }
    // "Siembra->Semilla Metros/Parcela->Contador [3]" -> "SIEMBRA_3"
    let (prefix, n) = match_body_column(name)?;
    let word = counter_words.get(&prefix)?;
    let digits = n.to_string();
    let keep = 10usize.saturating_sub(1 + digits.len());
    Some(format!("{}_{digits}", word.chars().take(keep).collect::<String>()))
}

/// Word used to name the counters of each "per row unit" group (the first
/// part of the name: "Siembra" -> "SIEMBRA"), only if it isn't repeated
/// across groups.
fn counter_words(valid_names: &[String], groups: &[BodyGroup]) -> HashMap<String, String> {
    let words: Vec<(String, String)> = groups
        .iter()
        .filter_map(|g| {
            let (prefix, _) = match_body_column(&valid_names[*g.positions.first()?])?;
            let word: String = prefix
                .split("->")
                .next()
                .unwrap_or("")
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_ascii_uppercase();
            (!word.is_empty()).then_some((prefix, word))
        })
        .collect();
    words
        .iter()
        .filter(|(_, w)| words.iter().filter(|(_, o)| o == w).count() == 1)
        .cloned()
        .collect()
}

#[derive(Clone, Debug)]
struct BodyGroup {
    name: String,
    /// Positions within the valid column space (`valid_names`), sorted by
    /// the "[N]" number of each column.
    positions: Vec<usize>,
}

/// Same as `^(.*)->Contador \[(\d+)\]$` (greedy): finds the LAST occurrence
/// of "->Contador [" and requires the rest to end in "<digits>]".
fn match_body_column(name: &str) -> Option<(String, u32)> {
    let marker = "->Contador [";
    let marker_start = name.rfind(marker)?;
    let rest = &name[marker_start + marker.len()..];
    if !rest.ends_with(']') {
        return None;
    }
    let num_str = &rest[..rest.len() - 1];
    if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u32 = num_str.parse().ok()?;
    Some((name[..marker_start].to_string(), num))
}

fn detect_body_groups(valid_names: &[String]) -> Vec<BodyGroup> {
    let mut order: Vec<String> = Vec::new();
    let mut by_prefix: HashMap<String, Vec<(usize, u32)>> = HashMap::new();
    for (pos, name) in valid_names.iter().enumerate() {
        if let Some((prefix, num)) = match_body_column(name) {
            if !by_prefix.contains_key(&prefix) {
                order.push(prefix.clone());
            }
            by_prefix.entry(prefix).or_default().push((pos, num));
        }
    }

    let mut groups = Vec::new();
    let mut used_names: HashSet<String> = HashSet::new();
    for prefix in order {
        let mut items = by_prefix.remove(&prefix).unwrap_or_default();
        if items.len() < 2 {
            continue; // a single column is not "several per row unit"
        }
        items.sort_by_key(|&(_, num)| num);

        let keyword_src = prefix.split("->").next().unwrap_or("").trim();
        let keyword_base: String = keyword_src.chars().take(5).collect();
        let keyword = if keyword_base.is_empty() { "CUERP".to_string() } else { keyword_base.to_uppercase() };

        let base_name = format!("PROM_{keyword}");
        let mut name = base_name.clone();
        let mut suffix_n = 2u32;
        while used_names.contains(&name) {
            let suffix = suffix_n.to_string();
            let cut = base_name.chars().count().saturating_sub(suffix.chars().count());
            name = base_name.chars().take(cut).collect::<String>() + &suffix;
            suffix_n += 1;
        }
        used_names.insert(name.clone());

        groups.push(BodyGroup { name, positions: items.iter().map(|&(pos, _)| pos).collect() });
    }
    groups
}

// ---------------------------------------------------------------------
// Field plan from Descripcion.txt
// ---------------------------------------------------------------------

#[derive(Clone, Debug)]
enum PlannedField {
    Value { name: String, pos: usize },
    DateTime,
    Average { name: String, positions: Vec<usize> },
    /// What goes out through output `slot` (0..3) according to Info.txt.
    Output { name: String, slot: usize },
}

struct FieldPlan {
    fields: Vec<PlannedField>,
    body_groups: Vec<BodyGroup>,
    /// Original positions (in each L0.txt row) of the valid columns, in the
    /// same order as `valid_names`.
    valid_idx: Vec<usize>,
    hour_pos: usize,
    min_pos: usize,
    sec_pos: usize,
    lat_pos: usize,
    lon_pos: usize,
}

fn strip_trailing_newlines(s: &str) -> &str {
    s.trim_end_matches(['\n', '\r'])
}

fn build_field_plan(header_text: &str) -> Result<FieldPlan, String> {
    let header_line = strip_trailing_newlines(header_text);
    let raw_names: Vec<&str> = header_line.split(',').collect();

    let mut valid_idx = Vec::new();
    let mut valid_names: Vec<String> = Vec::new();
    for (i, n) in raw_names.iter().enumerate() {
        let trimmed = n.trim();
        if !trimmed.is_empty() {
            valid_idx.push(i);
            valid_names.push(trimmed.to_string());
        }
    }

    let body_groups = detect_body_groups(&valid_names);
    let words = counter_words(&valid_names, &body_groups);
    let dbf_names: Vec<String> =
        valid_names.iter().map(|n| clear_name(n, &words).unwrap_or_else(|| n.clone())).collect();
    let mut truncated = truncate_column_names(&dbf_names);
    for t in truncated.iter_mut() {
        if t == "1=es cabec" {
            *t = "CABECERA".to_string();
        }
    }

    let hour_pos = valid_names.iter().position(|n| n == "Hora");
    let min_pos = valid_names.iter().position(|n| n == "Minutos");
    let sec_pos = valid_names.iter().position(|n| n == "Segundos");
    let lat_pos = valid_names.iter().position(|n| n == "Latitud");
    let lon_pos = valid_names.iter().position(|n| n == "Longitud");
    let has_time = hour_pos.is_some() && min_pos.is_some() && sec_pos.is_some();

    let (lat_pos, lon_pos) = match (lat_pos, lon_pos) {
        (Some(la), Some(lo)) => (la, lo),
        _ => return Err("Descripcion.txt has no \"Latitud\"/\"Longitud\" columns".to_string()),
    };

    let mut avg_field_by_last_pos: HashMap<usize, BodyGroup> = HashMap::new();
    for g in &body_groups {
        if let Some(&last) = g.positions.last() {
            avg_field_by_last_pos.insert(last, g.clone());
        }
    }

    let mut fields = Vec::new();
    let mut outputs_added = [false; 4];
    for k in 0..valid_names.len() {
        if has_time && (min_pos == Some(k) || sec_pos == Some(k)) {
            continue;
        }
        if has_time && hour_pos == Some(k) {
            fields.push(PlannedField::DateTime);
            continue;
        }
        fields.push(PlannedField::Value { name: truncated[k].clone(), pos: k });
        if let Some(slot) = (1..=4).position(|n| valid_names[k] == format!("Dosis S{n}")) {
            if !outputs_added[slot] {
                outputs_added[slot] = true;
                fields.push(PlannedField::Output { name: format!("SAL_S{}", slot + 1), slot });
            }
        }
        if let Some(g) = avg_field_by_last_pos.get(&k) {
            fields.push(PlannedField::Average { name: g.name.clone(), positions: g.positions.clone() });
        }
    }

    Ok(FieldPlan {
        fields,
        body_groups,
        valid_idx,
        hour_pos: hour_pos.unwrap_or(usize::MAX),
        min_pos: min_pos.unwrap_or(usize::MAX),
        sec_pos: sec_pos.unwrap_or(usize::MAX),
        lat_pos,
        lon_pos,
    })
}

// ---------------------------------------------------------------------
// Info.txt: the field date and what each output was used for.
// ---------------------------------------------------------------------

fn find_date_ddmmyyyy(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    if n < 10 {
        return None;
    }
    for i in 0..=(n - 10) {
        if bytes[i].is_ascii_digit()
            && bytes[i + 1].is_ascii_digit()
            && bytes[i + 2] == b'/'
            && bytes[i + 3].is_ascii_digit()
            && bytes[i + 4].is_ascii_digit()
            && bytes[i + 5] == b'/'
            && bytes[i + 6].is_ascii_digit()
            && bytes[i + 7].is_ascii_digit()
            && bytes[i + 8].is_ascii_digit()
            && bytes[i + 9].is_ascii_digit()
        {
            return Some(s[i..i + 10].to_string());
        }
    }
    None
}

/// "Salida 1: Siembra" ... "Salida 4: Fertilizante 2" -> "SIEMBRA", "FERT2"
/// (empty if the output is not used).
fn extract_outputs(info_text: &str) -> [String; 4] {
    let mut out: [String; 4] = Default::default();
    for line in info_text.split('\n').map(|l| l.trim_end_matches('\r')) {
        let Some((n, value)) = line.strip_prefix("Salida ").and_then(|r| r.split_once(':')) else { continue };
        let Ok(n) = n.trim().parse::<usize>() else { continue };
        if (1..=4).contains(&n) {
            out[n - 1] = output_code(value.trim());
        }
    }
    out
}

fn output_code(text: &str) -> String {
    let l = text.to_lowercase();
    if l.is_empty() {
        String::new()
    } else if l.contains("siembra") {
        "SIEMBRA".into()
    } else if l.contains("fertilizante") {
        format!("FERT{}", l.chars().filter(char::is_ascii_digit).collect::<String>())
    } else {
        text.to_uppercase().chars().take(10).collect()
    }
}

fn extract_date(info_text: &str) -> Option<String> {
    let lines: Vec<&str> = info_text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let start = lines.iter().find(|l| l.starts_with("Fecha y Hora de inicio lote:"));
    let end = lines.iter().find(|l| l.starts_with("Fecha y Hora de fin lote:"));
    for line in [start, end].into_iter().flatten() {
        if let Some(date) = find_date_ddmmyyyy(line) {
            return Some(date);
        }
    }
    None
}

// ---------------------------------------------------------------------
// Number parsing: two variants.
//   - "loose" (like JS parseFloat/parseInt): used for lat/lon, Hora/
//     Minutos/Segundos, and to sum/average the "per row unit" columns.
//   - "strict" (anchored patterns, plain or scientific): used ONLY to decide
//     whether a column is numeric or text when inferring its width.
// ---------------------------------------------------------------------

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

fn parse_int_loose(s: &str) -> Option<i64> {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    s[..i].parse::<i64>().ok()
}

fn pad2(s: &str) -> String {
    match parse_int_loose(s) {
        Some(n) => format!("{n:02}"),
        None => "00".to_string(),
    }
}

/// `^-?\d+(\.\d+)?$`
fn is_plain_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == int_start {
        return false;
    }
    if i == bytes.len() {
        return true;
    }
    if bytes[i] != b'.' {
        return false;
    }
    i += 1;
    let frac_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i != frac_start && i == bytes.len()
}

/// `^-?\d+(\.\d+)?[eE][-+]?\d+$`
fn is_scientific_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let int_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == int_start {
        return false;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return false;
        }
    }
    if i >= bytes.len() || (bytes[i] != b'e' && bytes[i] != b'E') {
        return false;
    }
    i += 1;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    let exp_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i != exp_start && i == bytes.len()
}

enum ColumnStat {
    Char { width: u8 },
    Numeric { width: u8, dec: u8 },
}

/// Decides whether a column is numeric or text, and its width/decimals, from
/// the actual values.
fn analyze_column(raw_values: &[String]) -> ColumnStat {
    let mut max_int_digits: usize = 1;
    let mut max_decimals: usize = 0;
    let mut negative = false;
    let mut numeric = true;

    for v in raw_values {
        if v.is_empty() {
            continue;
        }
        if is_scientific_number(v) {
            if v.starts_with('-') {
                negative = true;
            }
            continue;
        }
        if !is_plain_number(v) {
            numeric = false;
            break;
        }
        if v.starts_with('-') {
            negative = true;
        }
        let unsigned = v.strip_prefix('-').unwrap_or(v);
        match unsigned.find('.') {
            None => {
                let int_len = unsigned.chars().count();
                if int_len > max_int_digits {
                    max_int_digits = int_len;
                }
            }
            Some(dot) => {
                let int_len = unsigned[..dot].chars().count();
                let dec_len = unsigned[dot + 1..].chars().count();
                if int_len > max_int_digits {
                    max_int_digits = int_len;
                }
                if dec_len > max_decimals {
                    max_decimals = dec_len;
                }
            }
        }
    }

    if !numeric {
        let mut max_len = 1usize;
        for v in raw_values {
            max_len = max_len.max(v.chars().count());
        }
        return ColumnStat::Char { width: max_len.min(254) as u8 };
    }

    let width = (if negative { 1 } else { 0 }) + max_int_digits + if max_decimals > 0 { 1 + max_decimals } else { 0 };
    ColumnStat::Numeric { width: width.max(1) as u8, dec: max_decimals as u8 }
}

// ---------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------

struct RowRaw {
    lat: f64,
    lon: f64,
    /// Final field name -> raw text value (includes the already built
    /// FECHA_HORA and, after `fill_body_averages`, also the "per row unit
    /// average" columns).
    values: HashMap<String, String>,
    /// Name of the "per row unit average" column -> raw values of its
    /// component columns in THIS row. Consumed and cleared in
    /// `fill_body_averages`.
    body_raw: HashMap<String, Vec<String>>,
}

fn read_latin1(path: &Path) -> std::io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(bytes.into_iter().map(|b| b as char).collect())
}

#[cfg(test)]
fn parse_lot_folder(dir: &Path) -> Result<(Vec<PlannedField>, Vec<RowRaw>), String> {
    let info = dir.join("Info.txt");
    parse_lot_files(&dir.join("Descripcion.txt"), &dir.join("L0.txt"), info.is_file().then_some(info.as_path()))
}

fn parse_lot_files(
    description: &Path,
    l0: &Path,
    info: Option<&Path>,
) -> Result<(Vec<PlannedField>, Vec<RowRaw>), String> {
    let header_text = read_latin1(description).map_err(|e| format!("{}: {e}", description.display()))?;
    let plan = build_field_plan(&header_text)?;

    let info_text = info.and_then(|p| read_latin1(p).ok());
    let date = info_text.as_deref().and_then(extract_date);
    let outputs = info_text.as_deref().map(extract_outputs).unwrap_or_default();

    let data_text = read_latin1(l0).map_err(|e| format!("{}: {e}", l0.display()))?;
    let data_lines: Vec<&str> = data_text
        .split('\n')
        .map(|l| l.trim_end_matches('\r'))
        .filter(|l| !l.is_empty())
        .collect();

    let mut rows = Vec::new();
    for line in data_lines {
        let cols: Vec<&str> = line.split(',').collect();
        let vals: Vec<String> = plan
            .valid_idx
            .iter()
            .map(|&i| cols.get(i).map(|s| s.trim().to_string()).unwrap_or_default())
            .collect();

        let lat = parse_float_loose(&vals[plan.lat_pos]);
        let lon = parse_float_loose(&vals[plan.lon_pos]);
        let (lat, lon) = match (lat, lon) {
            (Some(la), Some(lo)) if la.is_finite() && lo.is_finite() && la.abs() <= 90.0 && lo.abs() <= 180.0 => (la, lo),
            _ => continue,
        };

        let mut values: HashMap<String, String> = HashMap::new();
        let mut body_raw: HashMap<String, Vec<String>> = HashMap::new();
        for f in &plan.fields {
            match f {
                PlannedField::DateTime => {
                    let hh = pad2(&vals[plan.hour_pos]);
                    let mm = pad2(&vals[plan.min_pos]);
                    let ss = pad2(&vals[plan.sec_pos]);
                    // No valid date in Info.txt (old firmware): at least the
                    // time of each point.
                    let text = match &date {
                        Some(f) => format!("{f} {hh}:{mm}:{ss}"),
                        None => format!("{hh}:{mm}:{ss}"),
                    };
                    values.insert("FECHA_HORA".to_string(), text);
                }
                PlannedField::Value { name, pos } => {
                    values.insert(name.clone(), vals[*pos].clone());
                }
                PlannedField::Output { name, slot } => {
                    values.insert(name.clone(), outputs[*slot].clone());
                }
                PlannedField::Average { name, positions } => {
                    let raw: Vec<String> = positions.iter().map(|&p| vals[p].clone()).collect();
                    body_raw.insert(name.clone(), raw);
                }
            }
        }
        rows.push(RowRaw { lat, lon, values, body_raw });
    }

    fill_body_averages(&plan.body_groups, &mut rows);

    Ok((plan.fields, rows))
}

/// A row unit counts for the average only if it gave a finite, non-zero
/// value in SOME row (if it is zero in ALL rows, it is assumed not wired).
/// Active row units are averaged including their occasional zeros.
fn fill_body_averages(body_groups: &[BodyGroup], rows: &mut [RowRaw]) {
    for g in body_groups {
        let mut active = vec![false; g.positions.len()];
        for row in rows.iter() {
            if let Some(raw) = row.body_raw.get(&g.name) {
                for (i, v) in raw.iter().enumerate() {
                    if let Some(n) = parse_float_loose(v) {
                        if n.is_finite() && n != 0.0 {
                            active[i] = true;
                        }
                    }
                }
            }
        }
        for row in rows.iter_mut() {
            if let Some(raw) = row.body_raw.get(&g.name) {
                let mut sum = 0.0;
                let mut count = 0u32;
                for (i, v) in raw.iter().enumerate() {
                    if !active[i] {
                        continue;
                    }
                    if let Some(n) = parse_float_loose(v) {
                        if n.is_finite() {
                            sum += n;
                            count += 1;
                        }
                    }
                }
                let avg = if count > 0 { sum / count as f64 } else { 0.0 };
                // `crate::shapefile::to_fixed`, not `format!("{:.2}", avg)`: it needs
                // the same rounding as JS `Number.prototype.toFixed` (ties away from
                // zero), not the round-half-to-even of Rust float formatting.
                row.values.insert(g.name.clone(), crate::shapefile::to_fixed(avg, 2));
            }
        }
    }
    for row in rows.iter_mut() {
        row.body_raw.clear();
    }
}

// ---------------------------------------------------------------------
// Final DBF fields + values per feature
// ---------------------------------------------------------------------

fn field_key(f: &PlannedField) -> &str {
    match f {
        PlannedField::DateTime => "FECHA_HORA",
        PlannedField::Value { name, .. } => name,
        PlannedField::Average { name, .. } => name,
        PlannedField::Output { name, .. } => name,
    }
}

fn build_dbf_fields_and_values(fields: &[PlannedField], rows: &[RowRaw]) -> (Vec<FieldSpec>, Vec<Vec<FieldValue>>) {
    let mut field_specs = Vec::with_capacity(fields.len());
    let mut keys = Vec::with_capacity(fields.len());

    for f in fields {
        let key = field_key(f).to_string();
        match f {
            PlannedField::DateTime => field_specs.push(FieldSpec::text("FECHA_HORA", 19)),
            PlannedField::Output { .. } => {
                let width = rows.iter().filter_map(|r| r.values.get(&key)).map(|v| v.chars().count()).max().unwrap_or(0);
                field_specs.push(FieldSpec::text(key.clone(), width.max(1) as u8));
            }
            _ => {
                let raw_values: Vec<String> =
                    rows.iter().map(|r| r.values.get(&key).cloned().unwrap_or_default()).collect();
                match analyze_column(&raw_values) {
                    ColumnStat::Char { width } => field_specs.push(FieldSpec::text(key.clone(), width)),
                    ColumnStat::Numeric { width, dec } => field_specs.push(FieldSpec::numeric(key.clone(), width, dec)),
                }
            }
        }
        keys.push(key);
    }

    let feature_values = rows
        .iter()
        .map(|row| {
            keys.iter()
                .zip(field_specs.iter())
                .map(|(key, spec)| {
                    let raw = row.values.get(key).cloned().unwrap_or_default();
                    match spec.kind {
                        FieldKind::Character => FieldValue::Text(raw),
                        FieldKind::Numeric { .. } => {
                            if raw.is_empty() {
                                FieldValue::Null
                            } else {
                                match raw.parse::<f64>() {
                                    Ok(n) => FieldValue::Number(n),
                                    Err(_) => FieldValue::Null,
                                }
                            }
                        }
                    }
                })
                .collect()
        })
        .collect();

    (field_specs, feature_values)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_lot(dir: &Path, description: &str, l0: &str, info: Option<&str>) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("Descripcion.txt"), description).unwrap();
        std::fs::write(dir.join("L0.txt"), l0).unwrap();
        if let Some(info) = info {
            std::fs::write(dir.join("Info.txt"), info).unwrap();
        }
    }

    #[test]
    fn parses_sample_lot_with_headland_flag_time_and_body_average() {
        let dir = std::env::temp_dir().join(format!("bonconverter-microelect-lotes-test-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();

        write_lot(
            &dir,
            "Latitud,Longitud,Hora,Minutos,Segundos,1=es cabecera/0=no es cambecera ,\
             Siembra->Semilla Metros/Parcela->Contador [1],\
             Siembra->Semilla Metros/Parcela->Contador [2],Nombre,",
            "-33.5,-60.1,10,15,30,0,5.00,0.00,ABC,\r\n\
             -33.6,-60.2,10,16,0,1,6.00,0.00,DEF,\r\n",
            Some("Fecha y Hora de inicio lote: 24/11/2026 09:00:00\r\nFecha y Hora de fin lote: 24/11/2026 09:05:00\r\n"),
        );

        let (fields, rows) = parse_lot_folder(&dir).unwrap();
        let names: Vec<&str> = fields.iter().map(field_key).collect();
        assert_eq!(
            names,
            vec!["Latitud", "Longitud", "FECHA_HORA", "CABECERA", "SIEMBRA_1", "SIEMBRA_2", "PROM_SIEMB", "Nombre"]
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].values["FECHA_HORA"], "24/11/2026 10:15:30");
        assert_eq!(rows[1].values["FECHA_HORA"], "24/11/2026 10:16:00");
        // column [2] is always 0 -> inactive -> left out of the average; column [1] is in.
        assert_eq!(rows[0].values["PROM_SIEMB"], "5.00");
        assert_eq!(rows[1].values["PROM_SIEMB"], "6.00");
        assert_eq!(rows[0].values["CABECERA"], "0");
        assert_eq!(rows[1].values["CABECERA"], "1");

        let (specs, values) = build_dbf_fields_and_values(&fields, &rows);
        let spec_by_name: HashMap<&str, &FieldSpec> = specs.iter().map(|s| (s.name.as_str(), s)).collect();
        assert!(matches!(spec_by_name["Nombre"].kind, FieldKind::Character));
        assert!(matches!(spec_by_name["PROM_SIEMB"].kind, FieldKind::Numeric { decimals: 2 }));
        assert!(matches!(spec_by_name["CABECERA"].kind, FieldKind::Numeric { decimals: 0 }));
        assert_eq!(spec_by_name["CABECERA"].width, 1);
        assert_eq!(values.len(), 2);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn time_without_date_outputs_and_clear_names() {
        let dir = std::env::temp_dir().join(format!("bonconverter-microelect-outputs-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        write_lot(
            &dir,
            "Latitud,Longitud,Dosis S1,Dosis S2,Dosis S3,Dosis S4,Hora,Minutos,Segundos,\
             Corrimiento Antena X,Corrimiento Antena Y,pulverizacion_real,pulverizacion_target,",
            "-33.5,-60.1,62,0,120,0,15,56,0,0,0,0,0\r\n",
            // Old firmware: repeats the time where the date should be.
            Some("lote 84\r\nFecha y Hora de inicio lote: 09/01/14 08:01:14\r\nSalida 1: Siembra\r\nSalida 2: \r\nSalida 3: Fertilizante 2\r\nSalida 4: \r\n"),
        );
        let (fields, rows) = parse_lot_folder(&dir).unwrap();
        let names: Vec<&str> = fields.iter().map(field_key).collect();
        assert_eq!(
            names,
            vec![
                "Latitud", "Longitud", "Dosis S1", "SAL_S1", "Dosis S2", "SAL_S2", "Dosis S3", "SAL_S3", "Dosis S4", "SAL_S4",
                "FECHA_HORA", "CORR_ANT_X", "CORR_ANT_Y", "PULV_REAL", "PULV_OBJ"
            ]
        );
        assert_eq!(rows[0].values["FECHA_HORA"], "15:56:00");
        assert_eq!(
            ["SAL_S1", "SAL_S2", "SAL_S3", "SAL_S4"].map(|k| rows[0].values[k].as_str()),
            ["SIEMBRA", "", "FERT2", ""]
        );
        let (specs, _) = build_dbf_fields_and_values(&fields, &rows);
        let sal = specs.iter().find(|s| s.name == "SAL_S2").unwrap();
        assert!(matches!(sal.kind, FieldKind::Character));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn detect_finds_nested_lot_folders_and_skips_descending_into_them() {
        let dir = std::env::temp_dir().join(format!("bonconverter-microelect-lotes-detect-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let field_dir = dir.join("Microelect fields").join("Field A");
        write_lot(&field_dir, "Latitud,Longitud,", "-33.5,-60.1,\r\n", None);

        let format = MicroelectFields;
        let groups = format.detect(&FileIndex::build(&dir));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].unit_name, "Microelect fields - Field A");
        assert_eq!(groups[0].paths.len(), 2); // Descripcion.txt + L0.txt, no Info.txt

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncate_column_names_disambiguates_collisions() {
        let names = vec![
            "Siembra->Semilla Metros/Parcela->Contador [1]".to_string(),
            "Siembra->Semilla Metros/Parcela->Contador [2]".to_string(),
        ];
        let truncated = truncate_column_names(&names);
        assert_eq!(truncated, vec!["Siembra->S", "Siembra->2"]);
    }
}
