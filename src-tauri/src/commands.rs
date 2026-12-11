//! Tauri commands exposed to the UI (`ui/app.js`). Thin layer: all the real
//! logic lives in `engine.rs` / `formats/` / `rx/`; this only translates
//! to/from JSON and talks to the native dialog / open-folder plugins.
//!
//! Everything that may take a while (scan, convert, preview, dialogs) runs
//! off the main thread: a Tauri command without `async` runs ON the main
//! thread, so the window would freeze ("Not responding") while converting a
//! large field, and the plugin's blocking dialogs must not be called from
//! that thread (they can hang on macOS/Linux).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::engine::{self, Mode, Progress};
use crate::formats;
use crate::model::{DetectedGroup, Feature, FieldKind, FieldSpec, FieldValue, Geometry, GeometryKind};
use crate::rx;

/// Runs `f` on Tauri's thread pool for blocking work.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("internal error: {e}"))
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProgressDto {
    pub done: usize,
    pub total: usize,
    pub current: String,
}

/// Emits progress to the UI at most every 100 ms (with thousands of small
/// units, one event per unit floods the channel for nothing), but always the
/// first and the last one.
fn progress_emitter(app: AppHandle, event: &'static str) -> impl Fn(Progress) + Sync {
    let last = Mutex::new(Instant::now() - Duration::from_secs(1));
    move |p: Progress| {
        let mut last = last.lock().unwrap_or_else(|e| e.into_inner());
        if p.done == 0 || p.done >= p.total || last.elapsed() >= Duration::from_millis(100) {
            *last = Instant::now();
            let _ = app.emit(event, ProgressDto { done: p.done, total: p.total, current: p.current });
        }
    }
}

fn geometry_kind_name(kind: GeometryKind) -> &'static str {
    match kind {
        GeometryKind::Point => "point",
        GeometryKind::Polygon => "polygon",
        GeometryKind::Polyline => "line",
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupDto {
    pub key: String,
    pub format_id: String,
    pub format_label: String,
    pub unit_name: String,
    pub paths: Vec<String>,
    pub sub_unit: Option<String>,
    /// Only for convertible units.
    pub feature_count: Option<usize>,
    pub geometry_kind: Option<String>,
    pub warnings: Vec<String>,
    /// Only for non-convertible units: why.
    pub reason: Option<String>,
}

fn group_dto(g: &DetectedGroup, status: &Result<crate::model::UnitSummary, String>) -> GroupDto {
    let first_path = g
        .paths
        .first()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let (feature_count, geometry_kind, warnings, reason) = match status {
        Ok(s) => (Some(s.feature_count), Some(geometry_kind_name(s.geometry).to_string()), s.warnings.clone(), None),
        Err(reason) => (None, None, Vec::new(), Some(reason.clone())),
    };
    GroupDto {
        key: format!("{}|{}|{}", g.format_id, first_path, g.sub_unit.as_deref().unwrap_or("")),
        format_id: g.format_id.to_string(),
        format_label: g.format_label.to_string(),
        unit_name: g.unit_name.clone(),
        paths: g.paths.iter().map(|p| p.to_string_lossy().to_string()).collect(),
        sub_unit: g.sub_unit.clone(),
        feature_count,
        geometry_kind,
        warnings,
        reason,
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResultDto {
    /// Convertible units.
    pub groups: Vec<GroupDto>,
    /// Detected but not convertible, with the reason.
    pub rejected: Vec<GroupDto>,
    pub files_seen: usize,
    pub unreadable: usize,
    pub elapsed_ms: u128,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectedGroupDto {
    pub format_id: String,
    pub unit_name: String,
    pub paths: Vec<String>,
    #[serde(default)]
    pub sub_unit: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertRequest {
    pub output_dir: String,
    pub mode: String, // "individual" | "merged"
    pub zip_output: bool,
    pub selected: Vec<SelectedGroupDto>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputDto {
    pub path: String,
    pub file_name: String,
    pub format_label: String,
    pub feature_count: usize,
    pub unit_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IssueDto {
    pub unit: String,
    pub format_label: String,
    pub message: String,
}

impl From<engine::UnitIssue> for IssueDto {
    fn from(i: engine::UnitIssue) -> Self {
        IssueDto { unit: i.unit, format_label: i.format_label, message: i.message }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertReportDto {
    pub outputs: Vec<OutputDto>,
    pub warnings: Vec<IssueDto>,
    pub errors: Vec<IssueDto>,
    pub cancelled: bool,
    pub elapsed_ms: u128,
}

/// Release date of the current version (shown in "About"). Update it by hand
/// on each release, together with the version in `Cargo.toml` and
/// `tauri.conf.json`.
const APP_RELEASE_DATE: &str = "2026-12-08";
const APP_AUTHOR_NAME: &str = "Mariano Bonelli";
const APP_AUTHOR_URL: &str = "https://www.linkedin.com/in/mariano-francisco-bonelli/";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatInfoDto {
    pub label: String,
    pub output_suffix: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutInfoDto {
    pub version: String,
    pub release_date: String,
    pub author_name: String,
    pub author_url: String,
    pub formats: Vec<FormatInfoDto>,
}

#[tauri::command]
pub fn about_info() -> AboutInfoDto {
    AboutInfoDto {
        version: env!("CARGO_PKG_VERSION").to_string(),
        release_date: APP_RELEASE_DATE.to_string(),
        author_name: APP_AUTHOR_NAME.to_string(),
        author_url: APP_AUTHOR_URL.to_string(),
        formats: formats::registry()
            .iter()
            .map(|f| FormatInfoDto {
                label: f.label().to_string(),
                output_suffix: f.output_suffix().to_string(),
            })
            .collect(),
    }
}

fn find_static_format(id: &str) -> Result<(&'static str, &'static str), String> {
    formats::registry()
        .into_iter()
        .find(|f| f.id() == id)
        .map(|f| (f.id(), f.label()))
        .ok_or_else(|| format!("unknown format: {id}"))
}

fn to_detected(g: SelectedGroupDto) -> Result<DetectedGroup, String> {
    let (format_id, format_label) = find_static_format(&g.format_id)?;
    Ok(DetectedGroup {
        format_id,
        format_label,
        unit_name: g.unit_name,
        paths: g.paths.into_iter().map(PathBuf::from).collect(),
        sub_unit: g.sub_unit,
    })
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, default_path: Option<String>) -> Result<Option<String>, String> {
    blocking(move || {
        let mut builder = app.dialog().file();
        if let Some(p) = default_path.filter(|p| Path::new(p).is_dir()) {
            builder = builder.set_directory(p);
        }
        builder.blocking_pick_folder().map(|p| p.to_string())
    })
    .await
}

#[tauri::command]
pub async fn pick_output_folder(app: AppHandle, default_path: Option<String>) -> Result<Option<String>, String> {
    pick_folder(app, default_path).await
}

/// For the prescription: a loose shape, a .zip with the shape inside (as
/// prescription platforms export it), a GeoJSON or a monitor's proprietary file
/// (folders, like the .cn1 card, are chosen through a file inside them or
/// dragged in).
#[tauri::command]
pub async fn pick_rx_file(app: AppHandle) -> Result<Option<String>, String> {
    blocking(move || {
        app.dialog()
            .file()
            .add_filter(
                "Prescription (shape, zip, GeoJSON or monitor file)",
                &["zip", "shp", "geojson", "json", "sfv", "srm", "pre", "xml", "map", "dat", "vy1"],
            )
            .blocking_pick_file()
            .map(|p| p.to_string())
    })
    .await
}

/// "dir", "file" or "missing": to know what to do with what is dragged onto
/// the window.
#[tauri::command]
pub fn path_kind(path: String) -> String {
    let p = Path::new(&path);
    if p.is_dir() {
        "dir"
    } else if p.is_file() {
        "file"
    } else {
        "missing"
    }
    .to_string()
}

#[tauri::command]
pub fn default_output_dir(root: String) -> String {
    PathBuf::from(root)
        .join("BonConverter_salida")
        .to_string_lossy()
        .to_string()
}

#[tauri::command]
pub async fn scan_folder(app: AppHandle, root: String) -> Result<ScanResultDto, String> {
    let path = PathBuf::from(&root);
    if !path.is_dir() {
        return Err(format!("not a valid folder: {root}"));
    }
    blocking(move || {
        let started = Instant::now();
        let report = engine::scan_with(&path, &progress_emitter(app, "scan-progress"));
        let mut groups = Vec::new();
        let mut rejected = Vec::new();
        for e in &report.entries {
            let dto = group_dto(&e.group, &e.status);
            if e.status.is_ok() {
                groups.push(dto);
            } else {
                rejected.push(dto);
            }
        }
        ScanResultDto {
            groups,
            rejected,
            files_seen: report.files_seen,
            unreadable: report.unreadable,
            elapsed_ms: started.elapsed().as_millis(),
        }
    })
    .await
}

static CANCEL_CONVERSION: AtomicBool = AtomicBool::new(false);

#[tauri::command]
pub async fn convert(app: AppHandle, req: ConvertRequest) -> Result<ConvertReportDto, String> {
    let mode = match req.mode.as_str() {
        "individual" => Mode::Individual,
        "merged" => Mode::Merged,
        other => return Err(format!("unknown mode: {other}")),
    };
    let selected = req.selected.into_iter().map(to_detected).collect::<Result<Vec<_>, _>>()?;
    let output_dir = PathBuf::from(&req.output_dir);
    let zip_output = req.zip_output;
    CANCEL_CONVERSION.store(false, Ordering::SeqCst);

    blocking(move || {
        let started = Instant::now();
        let report = engine::convert_with(
            &selected,
            mode,
            &output_dir,
            zip_output,
            &progress_emitter(app, "convert-progress"),
            &CANCEL_CONVERSION,
        )?;
        Ok(ConvertReportDto {
            outputs: report
                .outputs
                .into_iter()
                .map(|o| OutputDto {
                    file_name: o.path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    path: o.path.to_string_lossy().to_string(),
                    format_label: o.format_label,
                    feature_count: o.feature_count,
                    unit_count: o.unit_count,
                })
                .collect(),
            warnings: report.warnings.into_iter().map(IssueDto::from).collect(),
            errors: report.errors.into_iter().map(IssueDto::from).collect(),
            cancelled: report.cancelled,
            elapsed_ms: started.elapsed().as_millis(),
        })
    })
    .await?
}

/// Requests stopping the conversion in progress: what was already written
/// stays, what's left is not started.
#[tauri::command]
pub fn cancel_conversion() {
    CANCEL_CONVERSION.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub fn open_folder(app: tauri::AppHandle, path: String) -> Result<(), String> {
    app.opener().open_path(path, None::<&str>).map_err(|e| e.to_string())
}

/// Opens the folder that contains a file, with the file selected.
#[tauri::command]
pub fn reveal_path(app: tauri::AppHandle, path: String) -> Result<(), String> {
    app.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------
// Preview
// ---------------------------------------------------------------------

/// Cap on the features sent to the preview map: a field with tens of
/// thousands of points can stall the webview renderer. Above the cap the
/// sampling is RANDOM (not a fixed step): records are in chronological order
/// as they were logged, so a fixed step could skip a whole stretch of the
/// field if that stretch fell right between two samples. This only affects
/// what is drawn on the preview map: the real conversion (`engine::convert`)
/// never samples and keeps the logging order as is.
const PREVIEW_FEATURE_CAP: usize = 50_000;

/// Attributes sent per feature for the map popup (plus the rate one, if it
/// is left out). With all of them (38 in ControlAgro) and 50,000 points, the
/// JSON exceeded 70 MB and the map took a long time to appear.
const PREVIEW_MAX_PROPS: usize = 12;

/// "Rate" field to color by default in the preview: each format names it
/// differently (or doesn't have one), so it is searched for by known name
/// patterns (Spanish and English column names), in order of specificity. If
/// none matches, the preview is drawn in a single color (nothing breaks).
const DOSE_FIELD_HINTS: &[&str] = &["dosis", "dose", "dt", "densidad", "tasa", "rate"];

pub(crate) fn guess_dose_field(fields: &[FieldSpec]) -> Option<usize> {
    DOSE_FIELD_HINTS.iter().find_map(|hint| {
        fields
            .iter()
            .position(|f| matches!(f.kind, FieldKind::Numeric { .. }) && f.name.to_lowercase().contains(hint))
    })
}

/// Quantile breaks (25/50/75) of a numeric column, for a 4-class
/// symbology. `None` if there are fewer than 4 usable values.
pub(crate) fn quantile_breaks(mut values: Vec<f64>) -> Option<[f64; 3]> {
    values.retain(|v| v.is_finite());
    if values.len() < 4 {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let percentile = |p: f64| -> f64 {
        let idx = p * (values.len() - 1) as f64;
        let lo = idx.floor() as usize;
        let hi = idx.ceil() as usize;
        if lo == hi {
            values[lo]
        } else {
            values[lo] + (values[hi] - values[lo]) * (idx - lo as f64)
        }
    };
    Some([percentile(0.25), percentile(0.5), percentile(0.75)])
}

fn field_value_to_json(v: &FieldValue) -> serde_json::Value {
    match v {
        FieldValue::Text(s) => serde_json::Value::String(s.clone()),
        FieldValue::Number(n) if n.is_finite() => serde_json::json!(n),
        FieldValue::Number(_) | FieldValue::Null => serde_json::Value::Null,
    }
}

/// 7 decimals (~1 cm): more than enough to view on a map, and the JSON is
/// half the size it would be with the 17 digits of an f64.
fn round_coord(v: f64) -> f64 {
    (v * 1e7).round() / 1e7
}

pub(crate) fn geometry_to_geojson(g: &Geometry) -> serde_json::Value {
    let ring_json = |ring: &Vec<(f64, f64)>| -> Vec<[f64; 2]> {
        ring.iter().map(|&(x, y)| [round_coord(x), round_coord(y)]).collect()
    };
    match g {
        Geometry::Point { x, y } => {
            serde_json::json!({ "type": "Point", "coordinates": [round_coord(*x), round_coord(*y)] })
        }
        Geometry::Polygon { rings } => {
            let rings_json: Vec<Vec<[f64; 2]>> = rings.iter().map(ring_json).collect();
            serde_json::json!({ "type": "Polygon", "coordinates": rings_json })
        }
        Geometry::Polyline { parts } => {
            let parts_json: Vec<Vec<[f64; 2]>> = parts.iter().map(ring_json).collect();
            serde_json::json!({ "type": "MultiLineString", "coordinates": parts_json })
        }
    }
}

fn feature_to_geojson(feat: &Feature, fields: &[FieldSpec], prop_idx: &[usize]) -> serde_json::Value {
    let mut props = serde_json::Map::with_capacity(prop_idx.len());
    for &i in prop_idx {
        if let (Some(spec), Some(val)) = (fields.get(i), feat.values.get(i)) {
            props.insert(spec.name.clone(), field_value_to_json(val));
        }
    }
    serde_json::json!({
        "type": "Feature",
        "geometry": geometry_to_geojson(&feat.geometry),
        "properties": props,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewDto {
    pub feature_count: usize,
    pub rendered_count: usize,
    pub truncated: bool,
    pub geometry_kind: String, // "point" | "polygon" | "line"
    pub dose_field: Option<String>,
    /// Description of the rate column, if the format declares it.
    pub dose_label: Option<String>,
    pub dose_breaks: Option<Vec<f64>>, // [p25, p50, p75], for 4 classes
    /// Attributes of each feature, in shape order (the GeoJSON `properties`
    /// object doesn't guarantee order).
    pub fields: Vec<String>,
    pub geojson: serde_json::Value,
}

#[tauri::command]
pub async fn preview_group(group: SelectedGroupDto) -> Result<PreviewDto, String> {
    let detected = to_detected(group)?;
    blocking(move || preview_unit(&detected)).await?
}

fn preview_unit(detected: &DetectedGroup) -> Result<PreviewDto, String> {
    let registry = formats::registry();
    let fmt = registry
        .iter()
        .find(|f| f.id() == detected.format_id)
        .ok_or_else(|| format!("unknown format: {}", detected.format_id))?;
    let unit = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fmt.parse(detected)))
        .map_err(|_| "internal error while reading the file for the preview.".to_string())??;
    formats::raven_jdp::release_cache();
    if unit.features.is_empty() {
        return Err(fmt.empty_reason().to_string());
    }

    let total = unit.features.len();
    let sampled: Vec<&Feature> = if total <= PREVIEW_FEATURE_CAP {
        unit.features.iter().collect()
    } else {
        let mut idx = rand::seq::index::sample(&mut rand::thread_rng(), total, PREVIEW_FEATURE_CAP).into_vec();
        idx.sort_unstable();
        idx.into_iter().map(|i| &unit.features[i]).collect()
    };

    let geometry_kind = unit.features.first().map(|f| f.geometry.kind()).unwrap_or(GeometryKind::Point);

    let numbers = |i: usize| -> Vec<f64> {
        unit.features
            .iter()
            .filter_map(|f| match f.values.get(i) {
                Some(FieldValue::Number(n)) => Some(*n),
                _ => None,
            })
            .collect()
    };
    // The rates the format declares (the first one with values colors the
    // map); if it declares none, search by name.
    let declared: Vec<(usize, &str)> = fmt
        .dose_fields()
        .iter()
        .filter_map(|&(name, label)| unit.fields.iter().position(|f| f.name == name).map(|i| (i, label)))
        .collect();
    let (dose_field_idx, dose_label, dose_breaks) = declared
        .iter()
        .find_map(|&(i, label)| quantile_breaks(numbers(i)).map(|b| (Some(i), Some(label.to_string()), Some(b.to_vec()))))
        .unwrap_or_else(|| {
            let i = guess_dose_field(&unit.fields);
            (i, None, i.and_then(|i| quantile_breaks(numbers(i)).map(|b| b.to_vec())))
        });
    let dose_field = dose_field_idx.map(|i| unit.fields[i].name.clone());

    // Popup: rates first, then the first attributes of the shape.
    let mut prop_idx: Vec<usize> = Vec::new();
    for i in dose_field_idx.into_iter().chain(declared.iter().map(|&(i, _)| i)).chain(0..unit.fields.len().min(PREVIEW_MAX_PROPS)) {
        if !prop_idx.contains(&i) {
            prop_idx.push(i);
        }
    }

    let geojson_features: Vec<serde_json::Value> =
        sampled.iter().map(|f| feature_to_geojson(f, &unit.fields, &prop_idx)).collect();
    let rendered_count = geojson_features.len();

    Ok(PreviewDto {
        feature_count: total,
        rendered_count,
        truncated: rendered_count < total,
        geometry_kind: geometry_kind_name(geometry_kind).to_string(),
        dose_field,
        dose_label,
        dose_breaks,
        fields: prop_idx.iter().map(|&i| unit.fields[i].name.clone()).collect(),
        geojson: serde_json::json!({ "type": "FeatureCollection", "features": geojson_features }),
    })
}

// ---------------------------------------------------------------------
// Prescriptions
// ---------------------------------------------------------------------

#[tauri::command]
pub async fn rx_load(path: String) -> Result<rx::RxSummaryDto, String> {
    blocking(move || rx::load_summary(Path::new(&path))).await?
}

#[tauri::command]
pub fn rx_profiles() -> Vec<rx::ProfileDto> {
    rx::profile_dtos()
}

#[tauri::command]
pub fn rx_suggested_name(profile_id: String, rx_name: String) -> Option<String> {
    rx::suggested_name(&profile_id, &rx_name)
}

/// Smoothed (or simplified) borders for the map (called while the value is
/// being changed).
#[tauri::command]
pub async fn rx_geometry(
    path: String,
    simplify_m: f64,
    smooth: Option<bool>,
    reduce_vertices: Option<bool>,
    smooth_outline: Option<bool>,
    min_area_m2: Option<f64>,
) -> Result<rx::GeometryDto, String> {
    let d = rx::EdgeOptions::DEFAULT;
    let options = rx::EdgeOptions {
        smooth: smooth.unwrap_or(d.smooth),
        reduce_vertices: reduce_vertices.unwrap_or(d.reduce_vertices),
        smooth_outline: smooth_outline.unwrap_or(d.smooth_outline),
        min_area_m2: min_area_m2.unwrap_or(d.min_area_m2),
    };
    blocking(move || rx::geometry(Path::new(&path), simplify_m, options)).await?
}

/// What the prescription will look like (without writing anything).
#[tauri::command]
pub async fn rx_plan(req: rx::ExportRequest) -> Result<rx::ExportReportDto, String> {
    blocking(move || rx::plan(&req)).await?
}

#[tauri::command]
pub async fn rx_export(req: rx::ExportRequest) -> Result<rx::ExportReportDto, String> {
    blocking(move || rx::export(&req)).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Generates the JSON the commands return, from sample data, to test the
    /// UI outside Tauri (doesn't run by default):
    /// `BONCONVERTER_FIXTURES=<output> BONCONVERTER_SAMPLES=<folder> cargo test ui_fixtures -- --ignored`
    /// The first prescription file found in the samples folder (`.zip`,
    /// `.shp` or `.geojson`) is used for the prescription fixtures.
    #[test]
    #[ignore]
    fn ui_fixtures() {
        let Ok(out) = std::env::var("BONCONVERTER_FIXTURES") else { return };
        let out = PathBuf::from(out);
        std::fs::create_dir_all(&out).unwrap();
        let write = |name: &str, v: serde_json::Value| std::fs::write(out.join(format!("{name}.json")), v.to_string()).unwrap();

        let samples = std::env::var("BONCONVERTER_SAMPLES").ok().map(PathBuf::from);
        if let Some(dir) = &samples {
            let started = Instant::now();
            let report = engine::scan(dir);
            let mut groups = Vec::new();
            let mut rejected = Vec::new();
            for e in &report.entries {
                let dto = serde_json::to_value(group_dto(&e.group, &e.status)).unwrap();
                if e.status.is_ok() { groups.push(dto) } else { rejected.push(dto) }
            }
            write("scan_folder", serde_json::json!({
                "groups": groups, "rejected": rejected, "filesSeen": report.files_seen,
                "unreadable": report.unreadable, "elapsedMs": started.elapsed().as_millis() as u64,
            }));
            // Preview of the first convertible unit of a few formats.
            let mut previews = serde_json::Map::new();
            for id in ["raven_jdp", "tim_gbd", "microelect_kml_aereo"] {
                if let Some(e) = report.entries.iter().find(|e| e.status.is_ok() && e.group.format_id == id) {
                    let p = preview_unit(&e.group).unwrap();
                    assert!(p.feature_count > 0);
                    previews.insert(e.group.unit_name.clone(), serde_json::to_value(p).unwrap());
                }
            }
            write("preview_group", serde_json::Value::Object(previews));
        }
        write("rx_profiles", serde_json::to_value(rx::profile_dtos()).unwrap());
        let rx_file = samples.as_deref().and_then(|dir| {
            walkdir::WalkDir::new(dir)
                .into_iter()
                .filter_map(Result::ok)
                .map(|e| e.into_path())
                .find(|p| {
                    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                    matches!(ext.as_str(), "zip" | "shp" | "geojson")
                })
        });
        if let Some(rx_path) = rx_file {
            let path = rx_path.to_string_lossy().to_string();
            let summary = rx::load_summary(&rx_path).unwrap();
            write("rx_load", serde_json::to_value(&summary).unwrap());
            let col = |display: &str| summary.columns.iter().find(|c| c.display == display).map(|c| c.index);
            let (seed, fert) = (col("Dosis Prescrita 1"), col("Dosis Prescrita 2"));
            let product = |column: Option<usize>, kind: &str| rx::ProductReq {
                column,
                kind: kind.into(),
                input_unit: Some("per_ha".into()),
                other_unit: None,
            };
            let mut plans = serde_json::Map::new();
            for (profile, products) in [
                ("trimble_classic", vec![product(seed, "seed"), product(fert, "other")]),
                ("stara", vec![product(seed, "seed"), product(fert, "other")]),
                ("cuffia_ag9500", vec![product(fert, "other"), product(None, "other"), product(seed, "seed")]),
            ] {
                let req = rx::ExportRequest {
                    path: path.clone(),
                    profile_id: profile.into(),
                    output_dir: "E:\\".into(),
                    folder: None,
                    base_name: rx::suggested_name(profile, &summary.name).unwrap(),
                    products,
                    row_spacing_cm: Some(52.5),
                    simplify_m: 0.0,
                    smooth: false,
                    reduce_vertices: false,
                    smooth_outline: false,
                    min_area_m2: 0.0,
                    explode: true,
                    params: Default::default(),
                };
                plans.insert(profile.into(), serde_json::to_value(rx::plan(&req).unwrap()).unwrap());
            }
            write("rx_plan", serde_json::Value::Object(plans));
        }
    }

    #[test]
    fn quantiles_ignore_nan_instead_of_panicking() {
        let b = quantile_breaks(vec![1.0, f64::NAN, 2.0, 3.0, 4.0, f64::INFINITY]).unwrap();
        assert_eq!(b, [1.75, 2.5, 3.25]);
        assert!(quantile_breaks(vec![f64::NAN; 10]).is_none());
    }

    #[test]
    fn controlagro_preview_colors_by_seed_density_and_lists_doses_first() {
        let dir = std::env::temp_dir().join(format!("bonconverter-ca-preview-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("20261030.CSV");
        let mut csv = String::from("ControlAgro CAS4500 V1.13 SN:00001234\r\n");
        for (i, ds) in [170.0, 180.0, 186.9, 192.0, 200.0].iter().enumerate() {
            csv.push_str(&format!(
                "30/10/2026,12:2{i}:00,-34.63{i},-60.27,18,12,0:00:01,6.2,1095.0,0,,13.8,0:00:47,1,SIE.IS,INFO.SIE,SG+F,8.050,23,2,6.2,6.1,4.99,{ds},6.5,33.8,1049.3,0:01:21,206,,209,,,,115,,133,,,,\r\n"
            ));
        }
        std::fs::write(&file, csv).unwrap();
        let group = DetectedGroup {
            format_id: "controlagro_csv",
            format_label: "ControlAgro",
            unit_name: "test".into(),
            paths: vec![file],
            sub_unit: None,
        };
        let preview = preview_unit(&group).unwrap();
        assert_eq!(preview.dose_field.as_deref(), Some("DS"));
        assert!(preview.dose_label.as_deref().unwrap().starts_with("DS ·"));
        assert_eq!(&preview.fields[..3], &["DS", "DI", "DF"]);
        let props = preview.geojson["features"][0]["properties"].as_object().unwrap();
        assert_eq!(props["DS"].as_f64(), Some(170.0));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn preview_keeps_field_order_and_caps_properties() {
        let fields: Vec<FieldSpec> = (0..20).map(|i| FieldSpec::numeric(format!("F{i:02}"), 6, 1)).collect();
        let mut fields = fields;
        fields.push(FieldSpec::numeric("DOSIS", 6, 1));
        let feat = Feature {
            geometry: Geometry::Point { x: -60.123456789, y: -33.0 },
            values: (0..21).map(|i| FieldValue::Number(i as f64)).collect(),
        };
        let dose = guess_dose_field(&fields).unwrap();
        assert_eq!(dose, 20);
        let mut idx: Vec<usize> = (0..PREVIEW_MAX_PROPS).collect();
        idx.push(dose);
        let json = feature_to_geojson(&feat, &fields, &idx);
        assert_eq!(json["properties"].as_object().unwrap().len(), PREVIEW_MAX_PROPS + 1);
        assert_eq!(json["geometry"]["coordinates"][0].as_f64().unwrap(), -60.1234568);
    }
}
