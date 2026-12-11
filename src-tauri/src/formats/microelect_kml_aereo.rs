//! Microelect Profesional ME-950S format: aerial application `.kml` (the
//! file the monitor writes to be opened in Google Earth/QGIS).
//!
//! It is not a "real" KML: there is one `<Placemark><Polygon>` per cell, with
//! the job data stuffed as text into `<name>` (rates per outlet, fertilizer
//! rate and total) and `<description>` (speed and time). There is no date
//! column: the file only has the time of day (`HORA`), without seconds. The
//! style name of each placemark (`#Poly_<color>`) is the rate color.
//!
//! This format emits polygons instead of points. The vertex order of each
//! ring is NOT fixed here (the KML doesn't follow the ESRI winding
//! convention): `crate::shapefile::write_shp_shx` already normalizes the
//! orientation of any ring before writing it, so the ring is passed as it
//! comes (already closed: first vertex == last).

use std::path::Path;

use crate::fsindex::{self, FileIndex};
use crate::model::{DetectedGroup, FieldSpec, FieldValue, Feature, Geometry, ParsedUnit};

use super::MonitorFormat;

const SIGNATURE: &str = "Microelect ME-950S";

const NUMERIC_FIELD_NAMES: [&str; 7] = [
    "DOSIS_S1", "DOSIS_S2", "DOSIS_S3", "DOSIS_S4", "REND_INST", "ACUM_FJE", "VELOCIDAD",
];

pub struct MicroelectKmlAerial;

impl MonitorFormat for MicroelectKmlAerial {
    fn id(&self) -> &'static str {
        "microelect_kml_aereo"
    }

    fn label(&self) -> &'static str {
        "Microelect (aerial .kml)"
    }

    fn output_suffix(&self) -> &'static str {
        "aplicacion"
    }

    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup> {
        index
            .with_ext("kml")
            .filter(|f| has_signature(&f.path))
            .map(|f| DetectedGroup {
                format_id: self.id(),
                format_label: self.label(),
                // Per file, not per folder: with the folder name, two .kml
                // files of the same flight would get the same output name
                // and one would overwrite the other.
                unit_name: super::relative_label(&index.root, &f.path.with_extension("")),
                paths: vec![f.path.clone()],
                sub_unit: None,
            })
            .collect()
    }

    fn empty_reason(&self) -> &'static str {
        "the .kml has no application cell with valid coordinates."
    }

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String> {
        let path = group
            .paths
            .first()
            .ok_or_else(|| "Microelect .kml group without a file".to_string())?;
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let text = latin1_to_string(&bytes);

        let rows = parse_kml(&text);

        let numeric_columns: [Vec<Option<&str>>; 7] = [
            rows.iter().map(|r| r.rate1.as_deref()).collect(),
            rows.iter().map(|r| r.rate2.as_deref()).collect(),
            rows.iter().map(|r| r.rate3.as_deref()).collect(),
            rows.iter().map(|r| r.rate4.as_deref()).collect(),
            rows.iter().map(|r| r.inst_fert_rate.as_deref()).collect(),
            rows.iter().map(|r| r.total_fert.as_deref()).collect(),
            rows.iter().map(|r| r.speed.as_deref()).collect(),
        ];

        let mut fields = Vec::with_capacity(9);
        for (name, col) in NUMERIC_FIELD_NAMES.iter().zip(numeric_columns.iter()) {
            let (width, dec) = analyze_column(col);
            fields.push(FieldSpec::numeric(*name, width, dec));
        }
        fields.push(FieldSpec::text("HORA", 5));
        fields.push(FieldSpec::text("COLOR", 12));

        let features = rows
            .into_iter()
            .map(|row| {
                let mut values = Vec::with_capacity(9);
                for raw in [
                    row.rate1,
                    row.rate2,
                    row.rate3,
                    row.rate4,
                    row.inst_fert_rate,
                    row.total_fert,
                    row.speed,
                ] {
                    values.push(match raw {
                        Some(s) if !s.is_empty() => FieldValue::Number(s.parse::<f64>().unwrap_or(0.0)),
                        _ => FieldValue::Null,
                    });
                }
                values.push(FieldValue::Text(row.time.unwrap_or_default()));
                values.push(FieldValue::Text(row.color));

                Feature {
                    geometry: Geometry::Polygon { rings: vec![row.ring] },
                    values,
                }
            })
            .collect();

        Ok(ParsedUnit { name: group.unit_name.clone(), fields, features, warnings: Vec::new(), layer: None })
    }
}

/// The device signature is in the document footer (`Fin: ... Microelect
/// ME-950S v:7.76.51`): reading the end is enough, not the whole file. The
/// start is checked too, just in case.
fn has_signature(path: &Path) -> bool {
    const PROBE: usize = 16 * 1024;
    let found = |bytes: std::io::Result<Vec<u8>>| bytes.map(|b| latin1_to_string(&b).contains(SIGNATURE)).unwrap_or(false);
    found(fsindex::read_tail(path, PROBE)) || found(fsindex::read_head(path, PROBE))
}

/// Latin-1, like the rest of the converters in this folder.
fn latin1_to_string(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}

struct RawPlacemark {
    style: String,
    coords_text: String,
    name_text: String,
    desc_text: String,
}

/// Hand-written scanner (no regex crate): looks, in order, for
/// `<Placemark>` … `<styleUrl>#…</styleUrl>` … `<Polygon>` …
/// `<coordinates>…</coordinates>` … `</Polygon>` `<name><![CDATA[…]]></name>`
/// `<description>…</description>`. It doesn't require `</name>` and
/// `<description>` to be adjacent, it just takes the next `<description>`
/// that follows (in the files the monitor writes they are always adjacent).
fn parse_placemarks(text: &str) -> Vec<RawPlacemark> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    while let Some(rel) = text[pos..].find("<Placemark>") {
        let pm_start = pos + rel + "<Placemark>".len();

        let Some(r) = text[pm_start..].find("<styleUrl>#") else {
            pos = pm_start;
            continue;
        };
        let style_start = pm_start + r + "<styleUrl>#".len();
        let Some(r2) = text[style_start..].find("</styleUrl>") else {
            pos = pm_start;
            continue;
        };
        let style = &text[style_start..style_start + r2];
        let after_style = style_start + r2 + "</styleUrl>".len();

        let Some(r3) = text[after_style..].find("<coordinates>") else {
            pos = after_style;
            continue;
        };
        let coords_start = after_style + r3 + "<coordinates>".len();
        let Some(r4) = text[coords_start..].find("</coordinates>") else {
            pos = coords_start;
            continue;
        };
        let coords_text = &text[coords_start..coords_start + r4];
        let after_coords = coords_start + r4 + "</coordinates>".len();

        let Some(r5) = text[after_coords..].find("<name><![CDATA[") else {
            pos = after_coords;
            continue;
        };
        let name_start = after_coords + r5 + "<name><![CDATA[".len();
        let Some(r6) = text[name_start..].find("]]></name>") else {
            pos = name_start;
            continue;
        };
        let name_text = &text[name_start..name_start + r6];
        let after_name = name_start + r6 + "]]></name>".len();

        let Some(r7) = text[after_name..].find("<description>") else {
            pos = after_name;
            continue;
        };
        let desc_start = after_name + r7 + "<description>".len();
        let Some(r8) = text[desc_start..].find("</description>") else {
            pos = desc_start;
            continue;
        };
        let desc_text = &text[desc_start..desc_start + r8];
        let after_desc = desc_start + r8 + "</description>".len();

        out.push(RawPlacemark {
            style: style.to_string(),
            coords_text: coords_text.to_string(),
            name_text: name_text.to_string(),
            desc_text: desc_text.to_string(),
        });
        pos = after_desc;
    }

    out
}

struct KmlRow {
    ring: Vec<(f64, f64)>,
    rate1: Option<String>,
    rate2: Option<String>,
    rate3: Option<String>,
    rate4: Option<String>,
    inst_fert_rate: Option<String>,
    total_fert: Option<String>,
    speed: Option<String>,
    time: Option<String>,
    color: String,
}

fn parse_kml(text: &str) -> Vec<KmlRow> {
    let mut rows = Vec::new();
    for pm in parse_placemarks(text) {
        let ring = parse_coordinates(&pm.coords_text);
        if ring.len() < 4 || ring.iter().any(|(x, y)| !x.is_finite() || !y.is_finite()) {
            continue;
        }

        let rates: Vec<Option<String>> = (1..=4)
            .map(|i| capture_with_prefix(&pm.name_text, &format!("Dosis Salida{i}:")))
            .collect();
        let inst_fert_rate = capture_with_prefix_suffix(&pm.name_text, "Rend. Instantaneo Fje:", "Kg/Ha");
        let total_fert = capture_with_prefix_suffix(&pm.name_text, "Acumulado Fje:", "Kg");
        let (speed, time) = parse_description(&pm.desc_text);
        let color = pm.style.strip_prefix("Poly_").unwrap_or(&pm.style).to_string();

        rows.push(KmlRow {
            ring,
            rate1: rates[0].clone(),
            rate2: rates[1].clone(),
            rate3: rates[2].clone(),
            rate4: rates[3].clone(),
            inst_fert_rate,
            total_fert,
            speed,
            time,
            color,
        });
    }
    rows
}

fn parse_coordinates(coords_text: &str) -> Vec<(f64, f64)> {
    coords_text
        .split_whitespace()
        .map(|triplet| {
            let mut parts = triplet.split(',');
            let lon = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(f64::NAN);
            let lat = parts.next().and_then(|s| s.parse::<f64>().ok()).unwrap_or(f64::NAN);
            (lon, lat)
        })
        .collect()
}

/// Equivalent to the regex capture `(-?\d+\.?\d*)`: takes the longest
/// numeric prefix (optional sign, one or more digits, optional dot followed
/// by zero or more digits).
fn scan_number_literal(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let digit_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digit_start {
        return None;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    Some(&s[..i])
}

fn scan_digits_upto(s: &str, max: usize) -> Option<&str> {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < max && i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == 0 {
        None
    } else {
        Some(&s[..i])
    }
}

fn capture_with_prefix(text: &str, prefix: &str) -> Option<String> {
    let pos = text.find(prefix)?;
    let after = &text[pos + prefix.len()..];
    scan_number_literal(after).map(|s| s.to_string())
}

/// Like `capture_with_prefix`, but the whole pattern (including the literal
/// suffix right after the number) must match, as in
/// `Rend\. Instantaneo Fje:(-?\d+\.?\d*)Kg\/Ha` / `Acumulado Fje:(-?\d+\.?\d*)Kg`:
/// if the suffix doesn't come right after the number, the whole match fails
/// (no partial value is returned).
fn capture_with_prefix_suffix(text: &str, prefix: &str, suffix: &str) -> Option<String> {
    let pos = text.find(prefix)?;
    let after = &text[pos + prefix.len()..];
    let num = scan_number_literal(after)?;
    let rest = &after[num.len()..];
    if rest.starts_with(suffix) {
        Some(num.to_string())
    } else {
        None
    }
}

/// Parses the description: `Vel:(-?\d+\.?\d*)Km\/h-(\d{1,2}):(\d{1,2})`.
/// It is an atomic match: if any part fails, both speed AND time are left
/// empty for the whole row.
fn parse_description(desc_text: &str) -> (Option<String>, Option<String>) {
    fn inner(desc_text: &str) -> Option<(String, String)> {
        let vel_pos = desc_text.find("Vel:")?;
        let after_vel = &desc_text[vel_pos + "Vel:".len()..];
        let vel_str = scan_number_literal(after_vel)?;
        let rest = &after_vel[vel_str.len()..];
        let rest2 = rest.strip_prefix("Km/h-")?;
        let hh_str = scan_digits_upto(rest2, 2)?;
        let rest3 = &rest2[hh_str.len()..];
        let rest4 = rest3.strip_prefix(':')?;
        let mm_str = scan_digits_upto(rest4, 2)?;
        let hh: u32 = hh_str.parse().ok()?;
        let mm: u32 = mm_str.parse().ok()?;
        Some((vel_str.to_string(), format!("{hh:02}:{mm:02}")))
    }

    match inner(desc_text) {
        Some((v, h)) => (Some(v), Some(h)),
        None => (None, None),
    }
}

/// Width/decimals of a numeric field from the actual values in the file
/// (not a fixed width as in Verion), ignoring values that are empty or don't
/// match `^-?\d+(\.\d+)?$`.
fn analyze_column(values: &[Option<&str>]) -> (u8, u8) {
    let mut max_int_digits: i32 = 1;
    let mut max_decimals: i32 = 0;
    let mut negative = false;

    for v in values.iter().flatten() {
        if v.is_empty() || !is_plain_number(v) {
            continue;
        }
        let is_negative = v.starts_with('-');
        if is_negative {
            negative = true;
        }
        let unsigned = if is_negative { &v[1..] } else { *v };
        let (int_len, dec_len) = match unsigned.find('.') {
            Some(dot) => (dot as i32, (unsigned.len() - dot - 1) as i32),
            None => (unsigned.len() as i32, 0),
        };
        if int_len > max_int_digits {
            max_int_digits = int_len;
        }
        if dec_len > max_decimals {
            max_decimals = dec_len;
        }
    }

    let width = (if negative { 1 } else { 0 }) + max_int_digits + (if max_decimals > 0 { 1 + max_decimals } else { 0 });
    (width.max(1) as u8, max_decimals as u8)
}

/// `^-?\d+(\.\d+)?$`
fn is_plain_number(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
    }
    let digit_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == digit_start {
        return false;
    }
    if i == bytes.len() {
        return true;
    }
    if bytes[i] != b'.' {
        return false;
    }
    i += 1;
    let dec_start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    i == bytes.len() && i > dec_start
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_kml() -> String {
        format!(
            "<kml><Document><Folder><name>Mapa 13:25:51</name>\
             <Placemark><styleUrl>#Poly_Verde</styleUrl><Polygon><outerBoundaryIs><LinearRing><coordinates>\
             -60.100000,-33.500000,100 -60.100100,-33.500000,100 -60.100100,-33.500100,100 -60.100000,-33.500100,100 -60.100000,-33.500000,100\
             </coordinates></LinearRing></outerBoundaryIs></Polygon><name><![CDATA[Dosis Salida1:0<br>Dosis Salida2:0<br>Dosis Salida3:0<br>Dosis Salida4:0<br>Rend. Instantaneo Fje:-1Kg/Ha<br>Acumulado Fje:-1Kg]]></name><description>Vel:6.3Km/h-18:8</description></Placemark>\
             </Folder></Document></kml>\
             <!--file footer, device signature-->\
             Fin: 18:08:33 ...Has </Br>Microelect ME-950S v:7.76.51"
        )
    }

    #[test]
    fn detects_signature_and_parses_one_polygon() {
        let dir = std::env::temp_dir().join(format!("bonconverter-kml-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("lot1.kml");
        std::fs::write(&file, sample_kml()).unwrap();

        let format = MicroelectKmlAerial;
        let groups = format.detect(&FileIndex::build(&dir));
        assert_eq!(groups.len(), 1);

        let unit = format.parse(&groups[0]).unwrap();
        assert_eq!(unit.features.len(), 1);

        let feature = &unit.features[0];
        match &feature.geometry {
            Geometry::Polygon { rings } => {
                assert_eq!(rings.len(), 1);
                assert_eq!(rings[0].len(), 5);
                assert_eq!(rings[0][0], rings[0][4]); // closed ring
            }
            _ => panic!("expected a polygon"),
        }

        let field_names: Vec<&str> = unit.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            field_names,
            vec!["DOSIS_S1", "DOSIS_S2", "DOSIS_S3", "DOSIS_S4", "REND_INST", "ACUM_FJE", "VELOCIDAD", "HORA", "COLOR"]
        );

        // VELOCIDAD = 6.3 -> column with 1 decimal
        let vel_field = &unit.fields[6];
        assert_eq!(vel_field.width, 3); // "6.3"
        match vel_field.kind {
            crate::model::FieldKind::Numeric { decimals } => assert_eq!(decimals, 1),
            _ => panic!("VELOCIDAD should be numeric"),
        }

        match &feature.values[7] {
            FieldValue::Text(h) => assert_eq!(h, "18:08"),
            _ => panic!("HORA should be text"),
        }
        match &feature.values[8] {
            FieldValue::Text(c) => assert_eq!(c, "Verde"),
            _ => panic!("COLOR should be text"),
        }
        match &feature.values[0] {
            FieldValue::Number(n) => assert_eq!(*n, 0.0),
            _ => panic!("DOSIS_S1 should be numeric"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    /// The unit name is per file, not per folder: two .kml files in the
    /// same folder must not get the same output file.
    #[test]
    fn two_kml_in_the_same_folder_get_different_names() {
        let dir = std::env::temp_dir().join(format!("bonconverter-kml-names-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("flight")).unwrap();
        std::fs::write(dir.join("flight").join("field1.kml"), sample_kml()).unwrap();
        std::fs::write(dir.join("flight").join("field2.KML"), sample_kml()).unwrap();

        let groups = MicroelectKmlAerial.detect(&FileIndex::build(&dir));
        let mut names: Vec<&str> = groups.iter().map(|g| g.unit_name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["flight - field1", "flight - field2"]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ignores_kml_without_signature() {
        let dir = std::env::temp_dir().join(format!("bonconverter-kml-nosig-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("other.kml"), "<kml>not from microelect</kml>").unwrap();

        let format = MicroelectKmlAerial;
        assert!(format.detect(&FileIndex::build(&dir)).is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }
}
