//! Reading a prescription map: a loose shapefile (.shp + .dbf), a .zip with
//! the shapefile inside (how prescription platforms usually export it, maybe with a
//! `-metadata.json` next to it) or a GeoJSON. Everything ends up as an
//! [`RxMap`]: polygons (with holes) in WGS84 (UTM or Gauss-Krüger input is
//! converted, see [`super::crs`]) and an attribute table.

use std::io::Read;
use std::path::Path;

use serde_json::Value;

use super::crs::{self, Crs};
use super::geom::{self, Polygon, Ring};

#[derive(Clone, Debug, PartialEq)]
pub enum Attr {
    Num(f64),
    Text(String),
    Null,
}

impl Attr {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Attr::Num(n) if n.is_finite() => Some(*n),
            Attr::Text(t) => parse_number(t),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<String> {
        match self {
            Attr::Text(t) if !t.trim().is_empty() => Some(t.trim().to_string()),
            Attr::Num(n) => Some(n.to_string()),
            _ => None,
        }
    }
}

/// A number written as text: "46000", "46000.000" or with a decimal comma as
/// a Spanish-locale spreadsheet writes it ("120,5"). With both a point and a
/// comma ("46.000,5") it is ambiguous and is not accepted.
fn parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || t.starts_with('*') {
        return None;
    }
    let parsed = match t.parse::<f64>() {
        Ok(n) => Some(n),
        Err(_) if t.matches(',').count() == 1 && !t.contains('.') => t.replace(',', ".").parse::<f64>().ok(),
        Err(_) => None,
    };
    parsed.filter(|n| n.is_finite())
}

#[derive(Clone, Debug)]
pub struct RxFeature {
    /// One or more parts, each with its outer ring and its holes.
    pub polygons: Vec<Polygon>,
    pub attrs: Vec<Attr>,
}

#[derive(Clone, Debug)]
pub struct RxMap {
    /// Prescription name (the one in the `-metadata.json` if there is one,
    /// otherwise the file name).
    pub name: String,
    /// Column names exactly as they appear in the file.
    pub columns: Vec<String>,
    pub features: Vec<RxFeature>,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------

pub fn read_rx(path: &Path) -> Result<RxMap, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    // A monitor's proprietary format (file or folder).
    let native = super::import::detect(path);
    let mut map = match ext.as_str() {
        _ if native.is_some() => super::import::read(native.unwrap(), path)?,
        _ if path.is_dir() => {
            return Err("the folder has no prescription that can be read: choose the file (.zip, .shp, .geojson, .sfv, .srm, .pre, TASKDATA.XML, productN.map) or a .cn1 folder, a TASKDATA folder or a Vcom field folder.".into())
        }
        "zip" if zip_has_taskdata(path) => super::import::isoxml::read(path)?,
        "zip" => read_zip(path, &stem)?,
        "shp" | "dbf" | "shx" => {
            let shp = std::fs::read(path.with_extension("shp"))
                .map_err(|e| format!("cannot read {}: {e}", path.with_extension("shp").display()))?;
            let dbf = std::fs::read(path.with_extension("dbf")).map_err(|_| {
                "the shapefile's .dbf (the table with the rates) is missing: copy the .shp, .shx and .dbf files together, with the same name.".to_string()
            })?;
            let prj = std::fs::read(path.with_extension("prj")).ok().map(|b| String::from_utf8_lossy(&b).to_string());
            let cpg = std::fs::read(path.with_extension("cpg")).ok().map(|b| String::from_utf8_lossy(&b).to_string());
            read_shapefile(&shp, &dbf, prj.as_deref(), cpg.as_deref(), stem)?
        }
        "geojson" | "json" => {
            let text = std::fs::read(path).map_err(|e| format!("cannot read the file: {e}"))?;
            read_geojson(&text, stem)?
        }
        _ => {
            return Err("unsupported format: choose a .zip, .shp, .geojson, .sfv, .srm, .pre, TASKDATA.XML, productN.map or a .cn1 folder.".into())
        }
    };
    if map.features.is_empty() {
        return Err("the prescription has no polygons.".into());
    }
    check_coordinates(&mut map)?;
    Ok(map)
}

/// Is it an ISOXML `TASKDATA.zip` (with a `TASKDATA.XML` inside)?
fn zip_has_taskdata(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else { return false };
    let Ok(zip) = zip::ZipArchive::new(std::io::BufReader::new(file)) else { return false };
    let found = zip
        .file_names()
        .filter_map(Result::ok)
        .any(|n| n.rsplit('/').next().is_some_and(|f| f.eq_ignore_ascii_case("TASKDATA.XML")));
    found
}

fn read_zip(path: &Path, stem: &str) -> Result<RxMap, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("cannot open the .zip: {e}"))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|_| "the .zip is damaged or is not a .zip.".to_string())?;
    let names: Vec<String> = zip.file_names().filter_map(Result::ok).map(|n| n.into_owned()).collect();

    let mut read = |name: &str| -> Result<Vec<u8>, String> {
        let mut f = zip.by_name(name).map_err(|e| format!("cannot read {name} from the .zip: {e}"))?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| format!("cannot decompress {name}: {e}"))?;
        Ok(buf)
    };

    // A single shapefile inside (if there are several, the first one, with a warning).
    let shps: Vec<&String> = names.iter().filter(|n| n.to_ascii_lowercase().ends_with(".shp")).collect();
    let meta_name = names
        .iter()
        .find(|n| n.to_ascii_lowercase().ends_with("metadata.json"))
        .cloned()
        .and_then(|n| read(&n).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("name").and_then(Value::as_str).map(str::to_string));

    if let Some(shp_name) = shps.first() {
        let base = &shp_name[..shp_name.len() - 4];
        let sibling = |ext: &str| names.iter().find(|n| n.eq_ignore_ascii_case(&format!("{base}.{ext}"))).cloned();
        let shp = read(shp_name)?;
        let dbf = match sibling("dbf") {
            Some(n) => read(&n)?,
            None => return Err("the .zip has the .shp but not the .dbf (the table with the rates).".into()),
        };
        let prj = sibling("prj").and_then(|n| read(&n).ok()).map(|b| String::from_utf8_lossy(&b).to_string());
        let cpg = sibling("cpg").and_then(|n| read(&n).ok()).map(|b| String::from_utf8_lossy(&b).to_string());
        let mut map = read_shapefile(&shp, &dbf, prj.as_deref(), cpg.as_deref(), meta_name.unwrap_or_else(|| stem.to_string()))?;
        if shps.len() > 1 {
            map.warnings.push(format!("the .zip has {} shapefiles: {shp_name} was used.", shps.len()));
        }
        return Ok(map);
    }
    if let Some(gj) = names.iter().find(|n| {
        let l = n.to_ascii_lowercase();
        l.ends_with(".geojson") || (l.ends_with(".json") && !l.ends_with("metadata.json"))
    }) {
        let gj = gj.clone();
        return read_geojson(&read(&gj)?, meta_name.unwrap_or_else(|| stem.to_string()));
    }
    Err("the .zip has no shapefile (.shp + .dbf) or GeoJSON.".into())
}

// ---------------------------------------------------------------------
// Shapefile
// ---------------------------------------------------------------------

fn le_i32(b: &[u8], p: usize) -> i32 {
    i32::from_le_bytes(b[p..p + 4].try_into().unwrap())
}

fn be_i32(b: &[u8], p: usize) -> i32 {
    i32::from_be_bytes(b[p..p + 4].try_into().unwrap())
}

fn le_f64(b: &[u8], p: usize) -> f64 {
    f64::from_le_bytes(b[p..p + 8].try_into().unwrap())
}

/// Rings of each .shp record (`None` for a null record).
fn read_shp_records(shp: &[u8]) -> Result<Vec<Option<Vec<Ring>>>, String> {
    if shp.len() < 100 || be_i32(shp, 0) != 9994 {
        return Err("the .shp is damaged or is not a shapefile.".into());
    }
    let shape_type = le_i32(shp, 32);
    match shape_type {
        5 | 15 | 25 => {}
        1 | 11 | 21 | 8 | 18 | 28 => {
            return Err("the shapefile contains points: a prescription must be polygons (zones with their rate).".into())
        }
        3 | 13 | 23 => {
            return Err("the shapefile contains lines: a prescription must be polygons (zones with their rate).".into())
        }
        other => return Err(format!("unsupported shape type ({other}): polygons were expected.")),
    }

    let mut out = Vec::new();
    let mut p = 100usize;
    while p + 8 <= shp.len() {
        let content_len = be_i32(shp, p + 4).max(0) as usize * 2;
        let start = p + 8;
        let end = start + content_len;
        if end > shp.len() || content_len < 4 {
            break; // truncated record: use what was read so far
        }
        let rec = &shp[start..end];
        let rec_type = le_i32(rec, 0);
        if rec_type == 0 {
            out.push(None);
        } else {
            if rec.len() < 44 {
                return Err("the .shp has a damaged record.".into());
            }
            let num_parts = le_i32(rec, 36).max(0) as usize;
            let num_points = le_i32(rec, 40).max(0) as usize;
            let parts_at = 44;
            let points_at = parts_at + 4 * num_parts;
            if points_at + 16 * num_points > rec.len() {
                return Err("the .shp has a damaged record (vertices missing).".into());
            }
            let starts: Vec<usize> = (0..num_parts).map(|i| le_i32(rec, parts_at + 4 * i).max(0) as usize).collect();
            let mut rings = Vec::with_capacity(num_parts);
            for (i, &s) in starts.iter().enumerate() {
                let e = starts.get(i + 1).copied().unwrap_or(num_points).min(num_points);
                if s >= e {
                    continue;
                }
                let ring: Ring = (s..e)
                    .map(|k| (le_f64(rec, points_at + 16 * k), le_f64(rec, points_at + 16 * k + 8)))
                    .collect();
                rings.push(ring);
            }
            out.push(Some(rings));
        }
        p = end;
    }
    Ok(out)
}

/// Decodes DBF text. With a `.cpg` that says UTF-8, UTF-8; otherwise UTF-8
/// if valid, else Windows-1252/Latin-1 (what most exporters, ArcGIS and QGIS
/// write by default: the "Á" in "Área de ensayo" comes as 0xC1).
fn decode_text(bytes: &[u8], utf8: Option<bool>) -> String {
    match utf8 {
        Some(true) => String::from_utf8_lossy(bytes).to_string(),
        Some(false) => bytes.iter().map(|&b| b as char).collect(),
        None => match std::str::from_utf8(bytes) {
            Ok(s) => s.to_string(),
            Err(_) => bytes.iter().map(|&b| b as char).collect(),
        },
    }
}

struct DbfField {
    name: String,
    kind: u8,
    len: usize,
}

fn read_dbf(dbf: &[u8], cpg: Option<&str>) -> Result<(Vec<String>, Vec<Vec<Attr>>), String> {
    if dbf.len() < 33 {
        return Err("the .dbf is damaged.".into());
    }
    let n = u32::from_le_bytes(dbf[4..8].try_into().unwrap()) as usize;
    let header_len = u16::from_le_bytes([dbf[8], dbf[9]]) as usize;
    let record_len = u16::from_le_bytes([dbf[10], dbf[11]]) as usize;
    let utf8 = cpg.map(|c| c.trim().to_ascii_uppercase().replace('-', "") == "UTF8");

    let mut fields = Vec::new();
    let mut p = 32;
    while p + 32 <= dbf.len().min(header_len) && dbf[p] != 0x0D {
        let d = &dbf[p..p + 32];
        let raw_name = &d[..11];
        let name_end = raw_name.iter().position(|&b| b == 0).unwrap_or(11);
        fields.push(DbfField {
            name: decode_text(&raw_name[..name_end], utf8).trim().to_string(),
            kind: d[11],
            len: d[16] as usize,
        });
        p += 32;
    }

    let mut rows = Vec::with_capacity(n);
    for r in 0..n {
        let start = header_len + r * record_len;
        if start + record_len > dbf.len() {
            break;
        }
        let rec = &dbf[start..start + record_len];
        if rec[0] == b'*' {
            continue; // deleted record
        }
        let mut off = 1;
        let mut row = Vec::with_capacity(fields.len());
        for f in &fields {
            let raw = &rec[off.min(rec.len())..(off + f.len).min(rec.len())];
            off += f.len;
            let text = decode_text(raw, utf8);
            let t = text.trim();
            row.push(match f.kind {
                b'N' | b'F' | b'O' | b'I' => parse_number(t).map(Attr::Num).unwrap_or(Attr::Null),
                b'L' => match t {
                    "T" | "t" | "Y" | "y" => Attr::Num(1.0),
                    "F" | "f" | "N" | "n" => Attr::Num(0.0),
                    _ => Attr::Null,
                },
                _ if t.is_empty() => Attr::Null,
                _ => Attr::Text(t.to_string()),
            });
        }
        rows.push(row);
    }
    Ok((fields.into_iter().map(|f| f.name).collect(), rows))
}

fn read_shapefile(shp: &[u8], dbf: &[u8], prj: Option<&str>, cpg: Option<&str>, name: String) -> Result<RxMap, String> {
    let mut warnings = Vec::new();
    let crs = match prj.map(crs::from_wkt) {
        Some(Ok(c)) => Some(c),
        Some(Err(e)) if e == crs::PRJ_UNREADABLE => {
            warnings.push("cannot parse the .prj: assuming WGS84 in degrees.".into());
            None
        }
        Some(Err(e)) => return Err(e),
        None => None,
    };
    let records = read_shp_records(shp)?;
    let (columns, rows) = read_dbf(dbf, cpg)?;
    if records.len() != rows.len() {
        warnings.push(format!(
            "the .shp has {} polygons and the .dbf {} rows: the first {} are used.",
            records.len(),
            rows.len(),
            records.len().min(rows.len())
        ));
    }
    let mut features = Vec::new();
    let mut skipped = 0usize;
    for (rings, attrs) in records.into_iter().zip(rows) {
        let polygons = rings.map(geom::rings_to_polygons).unwrap_or_default();
        if polygons.is_empty() {
            skipped += 1;
            continue;
        }
        features.push(RxFeature { polygons, attrs });
    }
    if skipped > 0 {
        warnings.push(format!("{skipped} record(s) without geometry were ignored."));
    }
    if let Some(crs) = &crs {
        reproject(&mut features, crs, &mut warnings);
    }
    Ok(RxMap { name, columns, features, warnings })
}

/// Converts every vertex to WGS84 in degrees (if needed) and records what
/// system they were in.
fn reproject(features: &mut [RxFeature], crs: &Crs, warnings: &mut Vec<String>) {
    if !crs.is_wgs84() {
        for f in features.iter_mut() {
            for p in &mut f.polygons {
                for ring in std::iter::once(&mut p.outer).chain(p.holes.iter_mut()) {
                    for pt in ring.iter_mut() {
                        *pt = crs.to_wgs84(*pt);
                    }
                }
            }
        }
    }
    match &crs.note {
        Some(note) => warnings.push(note.clone()),
        None if crs.projection.is_some() => {
            warnings.push(format!("the coordinates were in {}: they were converted to WGS84 in degrees.", crs.name));
        }
        None => {}
    }
}

// ---------------------------------------------------------------------
// GeoJSON
// ---------------------------------------------------------------------

fn json_ring(v: &Value) -> Option<Ring> {
    v.as_array()?
        .iter()
        .map(|pt| {
            let a = pt.as_array()?;
            Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
        })
        .collect()
}

fn json_polygon(v: &Value) -> Option<Vec<Ring>> {
    v.as_array()?.iter().map(json_ring).collect()
}

fn read_geojson(bytes: &[u8], fallback_name: String) -> Result<RxMap, String> {
    let root: Value = serde_json::from_slice(bytes).map_err(|_| "the GeoJSON is not valid JSON.".to_string())?;
    let name = root
        .get("meta")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or(fallback_name);
    let items: Vec<&Value> = match root.get("type").and_then(Value::as_str) {
        Some("FeatureCollection") => root
            .get("features")
            .and_then(Value::as_array)
            .map(|a| a.iter().collect())
            .unwrap_or_default(),
        Some("Feature") => vec![&root],
        _ => return Err("the GeoJSON is not a FeatureCollection.".into()),
    };

    let mut columns: Vec<String> = Vec::new();
    for f in &items {
        if let Some(props) = f.get("properties").and_then(Value::as_object) {
            for k in props.keys() {
                if !columns.contains(k) {
                    columns.push(k.clone());
                }
            }
        }
    }

    let mut warnings = Vec::new();
    let mut features = Vec::new();
    let (mut points, mut lines) = (0usize, 0usize);
    for f in items {
        let geometry = f.get("geometry");
        let gtype = geometry.and_then(|g| g.get("type")).and_then(Value::as_str).unwrap_or("");
        let coords = geometry.and_then(|g| g.get("coordinates"));
        let polys: Vec<Vec<Ring>> = match (gtype, coords) {
            ("Polygon", Some(c)) => json_polygon(c).into_iter().collect(),
            ("MultiPolygon", Some(c)) => c.as_array().map(|a| a.iter().filter_map(json_polygon).collect()).unwrap_or_default(),
            ("Point" | "MultiPoint", _) => {
                points += 1;
                continue;
            }
            ("LineString" | "MultiLineString", _) => {
                lines += 1;
                continue;
            }
            _ => continue,
        };
        let polygons: Vec<Polygon> = polys
            .into_iter()
            .filter_map(|rings| {
                let mut rings = rings.into_iter().filter(|r| r.len() >= 3);
                let outer = rings.next()?;
                Some(Polygon { outer, holes: rings.collect() })
            })
            .collect();
        if polygons.is_empty() {
            continue;
        }
        let props = f.get("properties").and_then(Value::as_object);
        let attrs = columns
            .iter()
            .map(|c| match props.and_then(|p| p.get(c)) {
                Some(Value::Number(n)) => n.as_f64().map(Attr::Num).unwrap_or(Attr::Null),
                Some(Value::String(s)) if s.trim().is_empty() => Attr::Null,
                Some(Value::String(s)) => Attr::Text(s.clone()),
                Some(Value::Bool(b)) => Attr::Num(f64::from(u8::from(*b))),
                _ => Attr::Null,
            })
            .collect();
        features.push(RxFeature { polygons, attrs });
    }
    if features.is_empty() && (points > 0 || lines > 0) {
        return Err("the GeoJSON has no polygons: a prescription must be zones (polygons) with their rate.".into());
    }
    if points + lines > 0 {
        warnings.push(format!("{} features that are not polygons were ignored.", points + lines));
    }
    // Standard GeoJSON is WGS84, but QGIS and GDAL write "crs" when it isn't.
    let crs_name = root.get("crs").and_then(|c| c.get("properties")).and_then(|p| p.get("name")).and_then(Value::as_str);
    if let Some(crs_name) = crs_name {
        match crs::epsg_from_name(crs_name).and_then(crs::from_epsg) {
            Some(crs) => reproject(&mut features, &crs, &mut warnings),
            None => warnings.push(format!("the GeoJSON says it is in {crs_name}, which BonConverter can't convert: it is taken as WGS84.")),
        }
    }
    Ok(RxMap { name, columns, features, warnings })
}

/// Coordinates must be degrees (lon/lat). Also catches a shapefile without
/// a .prj.
fn check_coordinates(map: &mut RxMap) -> Result<(), String> {
    let (mut minx, mut miny, mut maxx, mut maxy) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for f in &map.features {
        for poly in &f.polygons {
            for &(x, y) in &poly.outer {
                minx = minx.min(x);
                maxx = maxx.max(x);
                miny = miny.min(y);
                maxy = maxy.max(y);
            }
        }
    }
    if !(minx >= -180.0 && maxx <= 180.0 && miny >= -90.0 && maxy <= 90.0) {
        return Err(
            "the coordinates are not latitude/longitude degrees and the file doesn't say what system they are in (a shapefile is missing its .prj). Export it again from your GIS with its coordinate system, or in WGS84 (EPSG:4326)."
                .into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_360_style_geojson_with_multipolygons_and_meta_name() {
        let text = r#"{"meta": {"name": "PV_S_F_MZ_Lote 12A"}, "type": "FeatureCollection", "features": [
          {"type": "Feature", "geometry": {"type": "MultiPolygon", "coordinates": [[[[-58.0, -38.0], [-58.0, -38.1], [-58.1, -38.1], [-58.0, -38.0]]]]},
           "properties": {"Insumo 1": "-No asignado-", "Surface (has)": 0.0115, "Área de ensayo": false, "Dosis Prescrita 1": 46000.000, "Dosis Prescrita 3": null}}
        ]}"#;
        let map = read_geojson(text.as_bytes(), "x".into()).unwrap();
        assert_eq!(map.name, "PV_S_F_MZ_Lote 12A");
        assert_eq!(map.columns, vec!["Insumo 1", "Surface (has)", "Área de ensayo", "Dosis Prescrita 1", "Dosis Prescrita 3"]);
        assert_eq!(map.features.len(), 1);
        assert_eq!(map.features[0].attrs[3], Attr::Num(46000.0));
        assert_eq!(map.features[0].attrs[4], Attr::Null);
        assert_eq!(map.features[0].polygons[0].outer.len(), 4);
    }

    #[test]
    fn numbers_written_as_text_with_point_or_comma() {
        assert_eq!(parse_number("46000"), Some(46000.0));
        assert_eq!(parse_number(" 120.5 "), Some(120.5));
        assert_eq!(parse_number("120,5"), Some(120.5));
        assert_eq!(parse_number("46.000,5"), None);
        assert_eq!(parse_number("1,2,3"), None);
        assert_eq!(parse_number("***"), None);
    }

    #[test]
    fn geojson_with_a_projected_crs_is_converted() {
        // A square in POSGAR 2007 zone 5 (as QGIS writes it, with "crs").
        let text = r#"{"type": "FeatureCollection",
          "crs": {"type": "name", "properties": {"name": "urn:ogc:def:crs:EPSG::5347"}},
          "features": [{"type": "Feature", "properties": {"DOSIS": "62,5"}, "geometry": {"type": "Polygon",
            "coordinates": [[[5661654.6297, 5750667.6578], [5661754.6297, 5750667.6578], [5661754.6297, 5750767.6578], [5661654.6297, 5750667.6578]]]}}]}"#;
        let map = read_geojson(text.as_bytes(), "x".into()).unwrap();
        let (lon, lat) = map.features[0].polygons[0].outer[0];
        assert!((lon - -58.15).abs() < 1e-7 && (lat - -38.38).abs() < 1e-7, "{lon} {lat}");
        assert_eq!(map.features[0].attrs[0].as_f64(), Some(62.5));
        assert!(map.warnings.iter().any(|w| w.contains("EPSG:5347")), "{:?}", map.warnings);
    }

    #[test]
    fn roundtrip_through_our_own_shapefile_writer() {
        use crate::model::{Feature, FieldSpec, FieldValue, Geometry};
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-read-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let base = dir.join("rx");
        let fields = vec![FieldSpec::numeric("DOSIS", 8, 1), FieldSpec::text("Área", 10)];
        let ring = vec![(-60.0, -33.0), (-60.0, -33.1), (-60.1, -33.1), (-60.1, -33.0), (-60.0, -33.0)];
        let hole = vec![(-60.02, -33.02), (-60.08, -33.02), (-60.08, -33.08), (-60.02, -33.08), (-60.02, -33.02)];
        let features = vec![Feature {
            geometry: Geometry::Polygon { rings: vec![ring, hole] },
            values: vec![FieldValue::Number(120.5), FieldValue::Text("café".into())],
        }];
        crate::shapefile::write_dbf(&base.with_extension("dbf"), &fields, &features).unwrap();
        crate::shapefile::write_shp_shx(&base.with_extension("shp"), &base.with_extension("shx"), &features).unwrap();
        crate::shapefile::write_prj(&base.with_extension("prj")).unwrap();

        let map = read_rx(&base.with_extension("shp")).unwrap();
        assert_eq!(map.columns, vec!["DOSIS", "Área"]);
        assert_eq!(map.features[0].attrs, vec![Attr::Num(120.5), Attr::Text("café".into())]);
        assert_eq!(map.features[0].polygons.len(), 1);
        assert_eq!(map.features[0].polygons[0].holes.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
