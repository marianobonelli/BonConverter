//! Orchestration: scan a folder with every registered format, and convert
//! the groups the user chose, individually or merged.
//! It does not depend on Tauri — it can be tested with `cargo test` without
//! starting the app, and `commands.rs` is the only layer that connects it to
//! the UI.

use std::collections::{HashMap, HashSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use crate::formats::{self, MonitorFormat};
use crate::fsindex::FileIndex;
use crate::model::{DetectedGroup, Feature, FieldKind, FieldSpec, FieldValue, GeometryKind, ParsedUnit, UnitSummary};
use crate::shapefile::{self, ShapeError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Individual,
    Merged,
}

/// Progress of a scan or a conversion, for the progress bar.
#[derive(Clone, Debug)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// Unit that was just processed.
    pub current: String,
}

// ---------------------------------------------------------------------
// Parallel execution, one file per thread
// ---------------------------------------------------------------------

fn worker_count(jobs: usize) -> usize {
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
    // Capped at 8: more threads don't speed up reading a USB drive and each
    // one may hold a whole large field in memory.
    cpus.clamp(1, 8).min(jobs.max(1))
}

/// Runs `f` on each group in several threads and returns the results in the
/// same order. Groups that share a file (the layers of a Raven `.jdp`) go
/// together to the same thread, one after another, so the format can reuse
/// what it already read from that file. `on_done` is called when each group
/// finishes (from the thread that processed it).
fn par_map_groups<T, F>(groups: &[DetectedGroup], f: F, on_done: &(dyn Fn(usize, &DetectedGroup) + Sync)) -> Vec<T>
where
    T: Send,
    F: Fn(usize, &DetectedGroup) -> T + Sync,
{
    let mut buckets: Vec<Vec<usize>> = Vec::new();
    let mut bucket_of: HashMap<&Path, usize> = HashMap::new();
    for (i, g) in groups.iter().enumerate() {
        let key = g.paths.first().map(PathBuf::as_path).unwrap_or(Path::new(""));
        match bucket_of.get(key) {
            Some(&b) => buckets[b].push(i),
            None => {
                bucket_of.insert(key, buckets.len());
                buckets.push(vec![i]);
            }
        }
    }

    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<T>>> = Mutex::new((0..groups.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..worker_count(buckets.len()) {
            scope.spawn(|| {
                loop {
                    let b = next.fetch_add(1, Ordering::SeqCst);
                    let Some(bucket) = buckets.get(b) else { break };
                    for &i in bucket {
                        let r = f(i, &groups[i]);
                        results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
                        on_done(done.fetch_add(1, Ordering::SeqCst) + 1, &groups[i]);
                    }
                }
                formats::raven_jdp::release_cache();
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .map(|r| r.expect("each group is processed once"))
        .collect()
}

/// A file with a shape the parser doesn't expect must not bring down the
/// whole scan or conversion: the panic becomes an error of that unit.
fn guarded<T>(f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(payload) => {
            let detail = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            Err(format!(
                "internal error while reading the file{}. It may be an unsupported variant of the format: please report it and attach the file.",
                if detail.is_empty() { String::new() } else { format!(" ({detail})") }
            ))
        }
    }
}

fn find_format<'a>(registry: &'a [Box<dyn MonitorFormat>], id: &str) -> Result<&'a dyn MonitorFormat, String> {
    registry
        .iter()
        .find(|f| f.id() == id)
        .map(|f| f.as_ref())
        .ok_or_else(|| format!("unknown format: {id}"))
}

// ---------------------------------------------------------------------
// Scan
// ---------------------------------------------------------------------

#[derive(Debug)]
pub struct ScanEntry {
    pub group: DetectedGroup,
    /// `Ok` if it can be converted; `Err` with the reason if not.
    pub status: Result<UnitSummary, String>,
}

#[derive(Debug, Default)]
pub struct ScanReport {
    pub entries: Vec<ScanEntry>,
    pub files_seen: usize,
    pub unreadable: usize,
}

#[cfg(test)]
pub fn scan(root: &Path) -> ScanReport {
    scan_with(root, &|_| {})
}

/// Looks for candidates in the whole tree and validates them thoroughly (in
/// parallel): what cannot be converted is not offered for conversion, but
/// listed separately with the reason.
pub fn scan_with(root: &Path, on_progress: &(dyn Fn(Progress) + Sync)) -> ScanReport {
    let index = FileIndex::build(root);
    let registry = formats::registry();

    let mut groups = Vec::new();
    for fmt in &registry {
        // A broken detector must not hide the rest.
        if let Ok(found) = catch_unwind(AssertUnwindSafe(|| fmt.detect(&index))) {
            groups.extend(found);
        }
    }

    let total = groups.len();
    on_progress(Progress { done: 0, total, current: String::new() });
    let statuses = par_map_groups(
        &groups,
        |_, g| guarded(|| find_format(&registry, g.format_id)?.check(g)),
        &|done, g| on_progress(Progress { done, total, current: g.unit_name.clone() }),
    );

    ScanReport {
        entries: groups.into_iter().zip(statuses).map(|(group, status)| ScanEntry { group, status }).collect(),
        files_seen: index.files.len(),
        unreadable: index.unreadable,
    }
}

// ---------------------------------------------------------------------
// Conversion
// ---------------------------------------------------------------------

#[derive(Debug)]
pub struct OutputSummary {
    pub path: PathBuf,
    pub format_label: String,
    pub feature_count: usize,
    /// How many units went into this shape (1 in individual mode).
    pub unit_count: usize,
}

/// A warning or an error tied to the unit that produced it.
#[derive(Debug, Clone)]
pub struct UnitIssue {
    pub unit: String,
    pub format_label: String,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct ConvertReport {
    pub outputs: Vec<OutputSummary>,
    pub warnings: Vec<UnitIssue>,
    /// Units that could not be converted (the others go on).
    pub errors: Vec<UnitIssue>,
    pub cancelled: bool,
}

fn sanitize_filename(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| if "<>:\"/\\|?*".contains(c) || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    while matches!(s.chars().last(), Some('.') | Some(' ')) {
        s.pop();
    }
    if s.is_empty() {
        "salida".to_string()
    } else {
        s
    }
}

const SHAPE_EXTS: [&str; 4] = ["shp", "shx", "dbf", "prj"];

/// Understandable message for a write error: the typical case is a shape
/// from a previous run open in QGIS/ArcGIS.
fn io_message(path: &Path, e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.display().to_string());
    // Windows: 32 = ERROR_SHARING_VIOLATION, 33 = ERROR_LOCK_VIOLATION,
    // 112 = ERROR_DISK_FULL.
    match (e.raw_os_error(), e.kind()) {
        (Some(32) | Some(33), _) => format!(
            "could not write {name}: it is open in another program (QGIS, ArcGIS, Excel…). Close it and convert again."
        ),
        (Some(112), _) | (_, ErrorKind::StorageFull) => {
            format!("could not write {name}: the output disk is full.")
        }
        (_, ErrorKind::PermissionDenied) | (_, ErrorKind::ReadOnlyFilesystem) => format!(
            "could not write {name}: no permission to write to that folder (or the file is read-only). Choose another output folder."
        ),
        _ => format!("could not write {name}: {e}"),
    }
}

fn shape_error_message(base: &Path, e: &ShapeError) -> String {
    match e {
        ShapeError::Io(io) => io_message(base, io),
        other => other.to_string(),
    }
}

/// Before writing: if a previous shape with the same name is open in another
/// program, report it without touching anything (otherwise half of the files
/// would be new and the other half old).
fn ensure_writable(base: &Path, zip_output: bool) -> Result<(), String> {
    let mut targets: Vec<PathBuf> = SHAPE_EXTS.iter().map(|ext| base.with_extension(ext)).collect();
    if zip_output {
        targets.push(base.with_extension("zip"));
    }
    for target in targets.iter().filter(|t| t.exists()) {
        std::fs::OpenOptions::new().write(true).open(target).map_err(|e| io_message(target, &e))?;
    }
    Ok(())
}

fn remove_shape_files(base: &Path) {
    for ext in SHAPE_EXTS {
        std::fs::remove_file(base.with_extension(ext)).ok();
    }
}

/// Compresses the 4 files of a shape (.shp/.shx/.dbf/.prj) into a single
/// `.zip` with the same base name, and deletes the loose ones. Returns the
/// path of the `.zip`.
fn zip_unit_output(base: &Path) -> Result<PathBuf, String> {
    let zip_path = base.with_extension("zip");
    let build = || -> Result<(), String> {
        let file = std::fs::File::create(&zip_path).map_err(|e| io_message(&zip_path, &e))?;
        let mut writer = zip::ZipWriter::new(file);
        let options =
            zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for ext in SHAPE_EXTS {
            let src = base.with_extension(ext);
            let data = std::fs::read(&src).map_err(|e| io_message(&src, &e))?;
            let name = src.file_name().unwrap().to_string_lossy().to_string();
            writer.start_file(name, options).map_err(|e| e.to_string())?;
            std::io::Write::write_all(&mut writer, &data).map_err(|e| io_message(&zip_path, &e))?;
        }
        writer.finish().map_err(|e| e.to_string())?;
        Ok(())
    };
    let result = build();
    remove_shape_files(base);
    if result.is_err() {
        std::fs::remove_file(&zip_path).ok();
    }
    result.map(|_| zip_path)
}

/// Writes the shape of a unit (or of a merged output). Returns the path and
/// the write warnings (values that did not fit in their field). If it fails
/// halfway, it deletes whatever it wrote.
fn write_unit_output(
    base: &Path,
    fields: &[FieldSpec],
    features: &[Feature],
    zip_output: bool,
) -> Result<(PathBuf, Vec<String>), String> {
    ensure_writable(base, zip_output)?;
    let write = || -> Result<Vec<String>, ShapeError> {
        let stats = shapefile::write_dbf(&base.with_extension("dbf"), fields, features)?;
        shapefile::write_shp_shx(&base.with_extension("shp"), &base.with_extension("shx"), features)?;
        shapefile::write_prj(&base.with_extension("prj"))?;
        Ok(stats.warnings())
    };
    let warnings = match write() {
        Ok(w) => w,
        Err(e) => {
            remove_shape_files(base);
            return Err(shape_error_message(base, &e));
        }
    };

    let path = if zip_output { zip_unit_output(base)? } else { base.with_extension("shp") };
    Ok((path, warnings))
}

/// Merges several parsed units of the SAME format into a single list of
/// fields (union, preserving first-appearance order) + features. Fields a
/// unit doesn't have are left blank in its rows. A `FUENTE` column with the
/// name of the source unit is added, so as not to lose traceability when
/// mixing several fields in a single shape. It consumes the units: the
/// geometries are moved instead of copied (with large Raven fields, copying
/// would double the memory).
fn merge_units(units: Vec<ParsedUnit>) -> (Vec<FieldSpec>, Vec<Feature>) {
    let mut fields: Vec<FieldSpec> = Vec::new();
    let mut index_of: HashMap<String, usize> = HashMap::new();
    for unit in &units {
        for f in &unit.fields {
            match index_of.get(&f.name) {
                None => {
                    index_of.insert(f.name.clone(), fields.len());
                    fields.push(f.clone());
                }
                Some(&idx) => {
                    // Some formats (e.g. Microelect aerial .kml) compute the
                    // width/decimals of each numeric field per file, based on
                    // the largest value seen in THAT particular file — it is
                    // not a fixed schema. When merging several files of that
                    // format into a single shape, the field must get the
                    // largest width/decimals needed by ANY of the merged
                    // files, not those of the first one seen.
                    let existing = &mut fields[idx];
                    existing.width = existing.width.max(f.width);
                    if let (FieldKind::Numeric { decimals: ed }, FieldKind::Numeric { decimals: fd }) =
                        (existing.kind, f.kind)
                    {
                        if fd > ed {
                            existing.kind = FieldKind::Numeric { decimals: fd };
                        }
                    }
                }
            }
        }
    }
    // FUENTE: the unit name, without the layer suffix (it is already in the
    // shape name). Width according to the longest name: with a fixed 40,
    // long names like "Farm - Farm - jobs - field 2 D" were cut right before
    // the field name.
    let source_of = |unit: &ParsedUnit| -> String {
        unit.layer
            .as_ref()
            .and_then(|layer| unit.name.strip_suffix(&format!(" - {layer}")))
            .unwrap_or(&unit.name)
            .to_string()
    };
    let source_width = units.iter().map(|u| source_of(u).chars().count()).max().unwrap_or(0).clamp(40, 254);
    let source_idx = fields.len();
    fields.push(FieldSpec::text("FUENTE", source_width as u8));

    let mut features = Vec::with_capacity(units.iter().map(|u| u.features.len()).sum());
    for unit in units {
        let mapping: Vec<usize> = unit.fields.iter().map(|f| index_of[&f.name]).collect();
        let source = source_of(&unit);
        for feat in unit.features {
            let mut values = vec![FieldValue::Null; fields.len()];
            for (local_i, v) in feat.values.into_iter().enumerate() {
                values[mapping[local_i]] = v;
            }
            values[source_idx] = FieldValue::Text(source.clone());
            features.push(Feature { geometry: feat.geometry, values });
        }
    }
    (fields, features)
}

/// Splits the units of ONE format into the shapes of the merged mode: one
/// per layer (`ParsedUnit::layer`) and geometry type (a shapefile allows only
/// one). Returns, for each shape, its file name suffix and its units:
/// `_<layer>` if the format has layers, plus `_puntos`/`_poligonos`/`_lineas`
/// (points/polygons/lines) if one layer has more than one type.
fn merged_buckets(units: Vec<ParsedUnit>) -> Vec<(String, Vec<ParsedUnit>)> {
    fn kind_rank(kind: GeometryKind) -> (u8, &'static str) {
        match kind {
            GeometryKind::Point => (0, "_puntos"),
            GeometryKind::Polygon => (1, "_poligonos"),
            GeometryKind::Polyline => (2, "_lineas"),
        }
    }

    let mut buckets: Vec<(Option<String>, GeometryKind, Vec<ParsedUnit>)> = Vec::new();
    for unit in units {
        let kind = unit.features.first().map(|f| f.geometry.kind()).unwrap_or(GeometryKind::Point);
        match buckets.iter_mut().find(|(layer, k, _)| *layer == unit.layer && *k == kind) {
            Some(bucket) => bucket.2.push(unit),
            None => buckets.push((unit.layer.clone(), kind, vec![unit])),
        }
    }
    // Deterministic order, so that the report doesn't change between runs.
    buckets.sort_by(|a, b| a.0.cmp(&b.0).then(kind_rank(a.1).0.cmp(&kind_rank(b.1).0)));

    let kinds_per_layer: Vec<usize> =
        buckets.iter().map(|(layer, _, _)| buckets.iter().filter(|(l, _, _)| l == layer).count()).collect();
    buckets
        .into_iter()
        .zip(kinds_per_layer)
        .map(|((layer, kind, units), kinds)| {
            let mut suffix = layer.map(|l| format!("_{l}")).unwrap_or_default();
            if kinds > 1 {
                suffix.push_str(kind_rank(kind).1);
            }
            (suffix, units)
        })
        .collect()
}

/// File name (without extension) for the individual output of a unit. It
/// always includes `fmt.id()`, not just `output_suffix()` (which several
/// formats share, e.g. "siembra"): otherwise two different formats with a
/// unit of the same name would overwrite each other's output file.
fn individual_stem(unit_name: &str, fmt: &dyn MonitorFormat) -> String {
    sanitize_filename(&format!("{}_{}_{}", unit_name, fmt.output_suffix(), fmt.id()))
}

/// Same as [`individual_stem`] but for the merged output of a whole format
/// (`bucket_suffix` comes from [`merged_buckets`]: "", "_puntos",
/// "_<layer>", ...).
fn merged_stem(fmt: &dyn MonitorFormat, bucket_suffix: &str) -> String {
    sanitize_filename(&format!(
        "{}_{}_unificado{}",
        fmt.output_suffix(),
        fmt.id(),
        bucket_suffix
    ))
}

/// Unique names within one conversion (case-insensitive, like Windows and
/// macOS): if two units would give the same file, the second one gets `_2`,
/// the third `_3`, ... instead of overwriting the first.
fn unique_stems(stems: Vec<String>) -> Vec<String> {
    let mut used: HashSet<String> = HashSet::new();
    stems
        .into_iter()
        .map(|stem| {
            let mut candidate = stem.clone();
            let mut n = 2;
            while !used.insert(candidate.to_lowercase()) {
                candidate = format!("{stem}_{n}");
                n += 1;
            }
            candidate
        })
        .collect()
}

fn issue(unit: &str, fmt: &dyn MonitorFormat, message: impl Into<String>) -> UnitIssue {
    UnitIssue { unit: unit.to_string(), format_label: fmt.label().to_string(), message: message.into() }
}

/// Parses a unit, rejecting an empty one (a shape without features only
/// confuses).
fn parse_checked(fmt: &dyn MonitorFormat, group: &DetectedGroup) -> Result<ParsedUnit, String> {
    guarded(|| {
        let unit = fmt.parse(group)?;
        if unit.features.is_empty() {
            return Err(fmt.empty_reason().to_string());
        }
        Ok(unit)
    })
}

#[cfg(test)]
pub fn convert(
    selected: &[DetectedGroup],
    mode: Mode,
    output_dir: &Path,
    zip_output: bool,
) -> Result<ConvertReport, String> {
    convert_with(selected, mode, output_dir, zip_output, &|_| {}, &AtomicBool::new(false))
}

/// Converts the chosen units. An error in one unit (damaged file, previous
/// shape open in another program, ...) doesn't stop the others: it goes to
/// the report's `errors`. It only fails as a whole if the output folder
/// cannot be created.
pub fn convert_with(
    selected: &[DetectedGroup],
    mode: Mode,
    output_dir: &Path,
    zip_output: bool,
    on_progress: &(dyn Fn(Progress) + Sync),
    cancel: &AtomicBool,
) -> Result<ConvertReport, String> {
    std::fs::create_dir_all(output_dir).map_err(|e| io_message(output_dir, &e))?;
    let registry = formats::registry();
    let mut report = ConvertReport::default();
    let total = selected.len();
    on_progress(Progress { done: 0, total, current: String::new() });
    let progress = |done: usize, g: &DetectedGroup| on_progress(Progress { done, total, current: g.unit_name.clone() });

    // Format of each group (an unknown id is an error of that unit).
    let formats_of: Vec<Result<&dyn MonitorFormat, String>> =
        selected.iter().map(|g| find_format(&registry, g.format_id)).collect();

    match mode {
        Mode::Individual => {
            let stems = unique_stems(
                selected
                    .iter()
                    .zip(&formats_of)
                    .map(|(g, f)| f.as_ref().map(|f| individual_stem(&g.unit_name, *f)).unwrap_or_default())
                    .collect(),
            );

            enum Outcome {
                Written { path: PathBuf, features: usize, warnings: Vec<String>, label: String },
                Failed(UnitIssue),
                Cancelled,
            }
            let outcomes = par_map_groups(
                selected,
                |i, g| {
                    if cancel.load(Ordering::SeqCst) {
                        return Outcome::Cancelled;
                    }
                    let fmt = match find_format(&registry, g.format_id) {
                        Ok(f) => f,
                        Err(e) => {
                            return Outcome::Failed(UnitIssue {
                                unit: g.unit_name.clone(),
                                format_label: g.format_label.to_string(),
                                message: e,
                            })
                        }
                    };
                    let unit = match parse_checked(fmt, g) {
                        Ok(u) => u,
                        Err(e) => return Outcome::Failed(issue(&g.unit_name, fmt, e)),
                    };
                    let base = output_dir.join(&stems[i]);
                    match write_unit_output(&base, &unit.fields, &unit.features, zip_output) {
                        Ok((path, mut write_warnings)) => {
                            let mut warnings = unit.warnings;
                            warnings.append(&mut write_warnings);
                            Outcome::Written { path, features: unit.features.len(), warnings, label: fmt.label().into() }
                        }
                        Err(e) => Outcome::Failed(issue(&g.unit_name, fmt, e)),
                    }
                },
                &progress,
            );

            for (g, outcome) in selected.iter().zip(outcomes) {
                match outcome {
                    Outcome::Written { path, features, warnings, label } => {
                        for w in warnings {
                            report.warnings.push(UnitIssue {
                                unit: g.unit_name.clone(),
                                format_label: label.clone(),
                                message: w,
                            });
                        }
                        report.outputs.push(OutputSummary {
                            path,
                            format_label: label,
                            feature_count: features,
                            unit_count: 1,
                        });
                    }
                    Outcome::Failed(issue) => report.errors.push(issue),
                    Outcome::Cancelled => report.cancelled = true,
                }
            }
        }
        Mode::Merged => {
            // Deterministic order so that the report order doesn't change between runs.
            let mut format_ids: Vec<&'static str> = selected.iter().map(|g| g.format_id).collect();
            format_ids.sort();
            format_ids.dedup();

            let parsed = par_map_groups(
                selected,
                |_, g| {
                    if cancel.load(Ordering::SeqCst) {
                        return None;
                    }
                    Some(find_format(&registry, g.format_id).and_then(|fmt| parse_checked(fmt, g)))
                },
                &progress,
            );
            if parsed.iter().any(Option::is_none) {
                report.cancelled = true;
                return Ok(report);
            }

            let mut by_format: HashMap<&'static str, Vec<ParsedUnit>> = HashMap::new();
            for ((g, result), fmt) in selected.iter().zip(parsed).zip(&formats_of) {
                let label = fmt.as_ref().map(|f| f.label()).unwrap_or(g.format_label);
                match result.expect("not cancelled") {
                    Ok(unit) => {
                        for w in &unit.warnings {
                            report.warnings.push(UnitIssue {
                                unit: unit.name.clone(),
                                format_label: label.to_string(),
                                message: w.clone(),
                            });
                        }
                        by_format.entry(g.format_id).or_default().push(unit);
                    }
                    Err(e) => report.errors.push(UnitIssue {
                        unit: g.unit_name.clone(),
                        format_label: label.to_string(),
                        message: e,
                    }),
                }
            }

            for format_id in format_ids {
                let Some(units) = by_format.remove(format_id) else { continue };
                let fmt = find_format(&registry, format_id)?;
                for (suffix, units) in merged_buckets(units) {
                    let unit_count = units.len();
                    let names: Vec<String> = units.iter().map(|u| u.name.clone()).collect();
                    let (fields, features) = merge_units(units);
                    let stem = merged_stem(fmt, &suffix);
                    on_progress(Progress { done: total, total, current: stem.clone() });
                    let base = output_dir.join(&stem);
                    match write_unit_output(&base, &fields, &features, zip_output) {
                        Ok((path, write_warnings)) => {
                            for w in write_warnings {
                                report.warnings.push(issue(&stem, fmt, w));
                            }
                            report.outputs.push(OutputSummary {
                                path,
                                format_label: fmt.label().to_string(),
                                feature_count: features.len(),
                                unit_count,
                            });
                        }
                        Err(e) => report.errors.push(issue(&stem, fmt, format!("{e} (units: {})", names.join(", ")))),
                    }
                }
            }
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Geometry;

    fn write_workreg(dir: &Path, field: &str, header_fields: &[&str], rows: &[&str]) -> PathBuf {
        let field_dir = dir.join(field);
        std::fs::create_dir_all(&field_dir).unwrap();
        let mut content = format!("1:WGS84-File,Latitud,Longitud,Fecha,{}\r\n", header_fields.join(","));
        for r in rows {
            content.push_str(r);
            content.push_str("\r\n");
        }
        let file = field_dir.join("WorkReg.txt");
        std::fs::write(&file, content).unwrap();
        file
    }

    fn valid_groups(report: &ScanReport) -> Vec<DetectedGroup> {
        report.entries.iter().filter(|e| e.status.is_ok()).map(|e| e.group.clone()).collect()
    }

    #[test]
    fn write_unit_output_zips_and_removes_loose_files() {
        let dir = std::env::temp_dir().join(format!("bonconverter-zip-test-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();

        let fields = vec![FieldSpec::numeric("VAL", 4, 1)];
        let features = vec![Feature {
            geometry: Geometry::Point { x: 0.0, y: 0.0 },
            values: vec![FieldValue::Number(1.0)],
        }];

        let base = dir.join("field");
        let (path, warnings) = write_unit_output(&base, &fields, &features, true).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(path, base.with_extension("zip"));
        assert!(path.exists());
        for ext in ["shp", "shx", "dbf", "prj"] {
            assert!(!base.with_extension(ext).exists(), "loose {ext} should not remain on disk");
        }

        let file = std::fs::File::open(&path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut names: Vec<String> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["field.dbf", "field.prj", "field.shp", "field.shx"]);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn scan_and_convert_individual_and_merged() {
        let dir = std::env::temp_dir().join(format!("bonconverter-engine-test-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();

        write_workreg(
            &dir,
            "Field A",
            &["Velocidad[Km/h]"],
            &["WK,-33.5,-60.1,24/11/2026 10:00:00,12.00"],
        );
        write_workreg(
            &dir,
            "Field B",
            &["Velocidad[Km/h]", "P1-DT[Kg/Ha]"],
            &[
                "WK,-33.6,-60.2,24/11/2026 11:00:00,8.00,150.00",
                "SP,-33.61,-60.21,24/11/2026 11:00:01,0.00,0.00",
            ],
        );

        let scanned = scan(&dir);
        assert_eq!(scanned.entries.len(), 2);
        let counts: Vec<usize> =
            scanned.entries.iter().map(|e| e.status.as_ref().unwrap().feature_count).collect();
        assert_eq!(counts, vec![1, 2]);
        let groups = valid_groups(&scanned);

        let out_individual = dir.join("output_individual");
        let report = convert(&groups, Mode::Individual, &out_individual, false).unwrap();
        assert_eq!(report.outputs.len(), 2);
        assert!(report.warnings.is_empty());
        assert!(report.errors.is_empty());

        let out_merged = dir.join("output_merged");
        let report = convert(&groups, Mode::Merged, &out_merged, false).unwrap();
        assert_eq!(report.outputs.len(), 1);
        assert_eq!(report.outputs[0].feature_count, 3); // 1 + 2 rows
        assert_eq!(report.outputs[0].unit_count, 2);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// What cannot be converted is not offered (otherwise it would show up in
    /// the list and give an empty shape or an error at the end), but listed
    /// separately with the reason.
    #[test]
    fn scan_separates_convertible_units_from_rejected_ones_with_a_reason() {
        let dir = std::env::temp_dir().join(format!("bonconverter-engine-reject-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        write_workreg(&dir, "Good field", &["Velocidad[Km/h]"], &["WK,-33.5,-60.1,24/11/2026 10:00:00,12.00"]);
        write_workreg(&dir, "Empty field", &["Velocidad[Km/h]"], &[]);
        std::fs::write(dir.join("LOTE0001.GBD"), b"not a TIM log").unwrap();

        let scanned = scan(&dir);
        let mut ok: Vec<&str> = Vec::new();
        let mut rejected: Vec<(&str, &str)> = Vec::new();
        for e in &scanned.entries {
            match &e.status {
                Ok(_) => ok.push(&e.group.unit_name),
                Err(reason) => rejected.push((&e.group.unit_name, reason)),
            }
        }
        assert_eq!(ok, vec!["Good field"]);
        assert_eq!(rejected.len(), 2);
        assert!(rejected.iter().any(|(n, r)| *n == "Empty field" && r.contains("WK/SP")), "{rejected:?}");
        assert!(rejected.iter().any(|(n, r)| *n == "LOTE0001" && r.contains("record")), "{rejected:?}");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// An error in one unit doesn't stop the others (and what was written is
    /// still reported).
    #[test]
    fn one_failing_unit_does_not_abort_the_rest() {
        let dir = std::env::temp_dir().join(format!("bonconverter-engine-isolate-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        write_workreg(&dir, "Field A", &["Velocidad[Km/h]"], &["WK,-33.5,-60.1,24/11/2026 10:00:00,12.00"]);
        let mut groups = valid_groups(&scan(&dir));
        let mut broken = groups[0].clone();
        broken.unit_name = "Deleted field".into();
        broken.paths = vec![dir.join("does-not-exist").join("WorkReg.txt")];
        groups.insert(0, broken);

        let report = convert(&groups, Mode::Individual, &dir.join("output"), false).unwrap();
        assert_eq!(report.outputs.len(), 1);
        assert_eq!(report.errors.len(), 1);
        assert_eq!(report.errors[0].unit, "Deleted field");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn unique_stems_never_overwrite_each_other() {
        let stems = unique_stems(vec!["a".into(), "A".into(), "b".into(), "a".into()]);
        assert_eq!(stems, vec!["a", "A_2", "b", "a_3"]);
    }

    #[test]
    fn guarded_turns_a_panic_into_an_error() {
        let r: Result<(), String> = guarded(|| panic!("index out of range"));
        let err = r.unwrap_err();
        assert!(err.contains("index out of range"), "{err}");
    }

    #[test]
    fn par_map_keeps_order_and_reports_progress() {
        let groups: Vec<DetectedGroup> = (0..50)
            .map(|i| DetectedGroup {
                format_id: "verion_workreg",
                format_label: "Verion",
                unit_name: format!("u{i}"),
                // two per file, to test the buckets
                paths: vec![PathBuf::from(format!("f{}", i / 2))],
                sub_unit: None,
            })
            .collect();
        let calls = AtomicUsize::new(0);
        let out = par_map_groups(&groups, |_, g| g.unit_name.clone(), &|_, _| {
            calls.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(out, groups.iter().map(|g| g.unit_name.clone()).collect::<Vec<_>>());
        assert_eq!(calls.load(Ordering::SeqCst), 50);
    }

    /// Several formats share the same `output_suffix()` (e.g. "siembra"). If
    /// the file name depended only on it, all of them would write to the same
    /// file and overwrite each other (the report would list several shapes,
    /// but only the last one would survive on disk). The file name must
    /// depend on `fmt.id()`, not just on `output_suffix`.
    #[test]
    fn stems_differ_across_formats_that_share_output_suffix() {
        let verion = crate::formats::leaf_agrotronics_log::LeafAgrotronicsLog;
        let tim = crate::formats::tim_gbd::TimGbd;
        assert_eq!(verion.output_suffix(), tim.output_suffix()); // both "siembra"

        let a = individual_stem("Field 3", &verion);
        let b = individual_stem("Field 3", &tim);
        assert_ne!(a, b, "same unit_name + same output_suffix must not give the same file");

        let ma = merged_stem(&verion, "");
        let mb = merged_stem(&tim, "");
        assert_ne!(ma, mb, "the merged shapes of two formats must not share a name");
    }

    /// The Microelect .kml format computes the width/decimals of each numeric
    /// field per file (the largest value seen in THAT file), not with a fixed
    /// schema. If `merge_units` kept the width of the first file it sees, a
    /// larger value from a later file would not fit in the field.
    #[test]
    fn merge_units_widens_field_when_later_units_need_more_room() {
        let narrow = ParsedUnit {
            name: "kml_small".into(),
            fields: vec![FieldSpec::numeric("DOSIS_S3", 4, 1)], // fits "9.9", not "100.0"
            features: vec![Feature {
                geometry: Geometry::Point { x: 0.0, y: 0.0 },
                values: vec![FieldValue::Number(9.9)],
            }],
            warnings: Vec::new(),
            layer: None,
        };
        let wide = ParsedUnit {
            name: "kml_large".into(),
            fields: vec![FieldSpec::numeric("DOSIS_S3", 5, 1)], // "100.0" needs width 5
            features: vec![Feature {
                geometry: Geometry::Point { x: 1.0, y: 1.0 },
                values: vec![FieldValue::Number(100.0)],
            }],
            warnings: Vec::new(),
            layer: None,
        };

        let (fields, features) = merge_units(vec![narrow, wide]);
        let source = fields.iter().find(|f| f.name == "FUENTE").unwrap();
        assert_eq!(source.width, 40); // short names: the minimum
        let dosis = fields.iter().find(|f| f.name == "DOSIS_S3").unwrap();
        assert_eq!(dosis.width, 5);

        let dir = std::env::temp_dir().join(format!("bonconverter-merge-widen-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // No value may be left out of its field.
        let stats = shapefile::write_dbf(&dir.join("out.dbf"), &fields, &features).unwrap();
        assert!(stats.warnings().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    fn unit(name: &str, layer: Option<&str>, geometry: Geometry) -> ParsedUnit {
        ParsedUnit {
            name: name.into(),
            fields: vec![FieldSpec::numeric("DOSIS", 6, 1)],
            features: vec![Feature { geometry, values: vec![FieldValue::Number(1.0)] }],
            warnings: Vec::new(),
            layer: layer.map(str::to_string),
        }
    }

    fn square() -> Geometry {
        Geometry::Polygon { rings: vec![vec![(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0), (0.0, 0.0)]] }
    }

    /// Raven `.jdp` files have several layers: the planter (one polygon per
    /// row unit) and the spreader (one per pass) of several jobs must not end
    /// up mixed and overlapping in a single polygon shape. Each layer must go
    /// to its own shape.
    #[test]
    fn merged_mode_keeps_layers_apart() {
        let job1 = "Field 1 b - jobs - field1b";
        let job2 = "Farm - jobs - field 2 D";
        let seeder = "Coverage 1 (kilocount/ha)";
        let fert = "Coverage 2 (kg/ha)";
        let lines = "guidance lines";
        let line = || Geometry::Polyline { parts: vec![vec![(0.0, 0.0), (1.0, 1.0)]] };
        let units = vec![
            unit(&format!("{job1} - {fert}"), Some(fert), square()),
            unit(&format!("{job1} - {seeder}"), Some(seeder), square()),
            unit(&format!("{job1} - {lines}"), Some(lines), line()),
            unit(&format!("{job2} - {seeder}"), Some(seeder), square()),
            unit(&format!("{job2} - {fert}"), Some(fert), square()),
            unit(&format!("{job2} - {lines}"), Some(lines), line()),
        ];

        let mut buckets = merged_buckets(units);
        let summary: Vec<(&str, usize)> = buckets.iter().map(|(s, u)| (s.as_str(), u.len())).collect();
        assert_eq!(
            summary,
            vec![("_Coverage 1 (kilocount/ha)", 2), ("_Coverage 2 (kg/ha)", 2), ("_guidance lines", 2)]
        );

        let verion = crate::formats::verion_workreg::VerionWorkReg;
        assert_eq!(merged_stem(&verion, &buckets[1].0), "labor_verion_workreg_unificado_Coverage 2 (kg_ha)");

        // FUENTE: the source job, without repeating the layer.
        let (fields, features) = merge_units(buckets.remove(0).1);
        let source_idx = fields.iter().position(|f| f.name == "FUENTE").unwrap();
        let sources: Vec<String> = features
            .iter()
            .map(|f| match &f.values[source_idx] {
                FieldValue::Text(s) => s.clone(),
                other => panic!("FUENTE should be text: {other:?}"),
            })
            .collect();
        assert_eq!(sources, vec![job1, job2]);
    }

    /// Without layers: one shape per geometry type, with a suffix only if
    /// there is more than one.
    #[test]
    fn merged_mode_without_layers_splits_by_geometry_only() {
        let point = || Geometry::Point { x: 0.0, y: 0.0 };
        let only_points = merged_buckets(vec![unit("a", None, point()), unit("b", None, point())]);
        assert_eq!(only_points.iter().map(|(s, u)| (s.as_str(), u.len())).collect::<Vec<_>>(), vec![("", 2)]);

        let mixed = merged_buckets(vec![unit("a", None, square()), unit("b", None, point())]);
        let suffixes: Vec<&str> = mixed.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(suffixes, vec!["_puntos", "_poligonos"]);
    }

    #[test]
    fn source_widens_for_long_unit_names() {
        let long = "Farm - Farm - jobs - field 2 D - a really long name";
        let (fields, _) = merge_units(vec![unit(long, None, square())]);
        let source = fields.iter().find(|f| f.name == "FUENTE").unwrap();
        assert_eq!(source.width as usize, long.chars().count());
    }

    /// For manual testing against real data (doesn't run by default):
    /// `BONCONVERTER_SAMPLES=<folder> cargo test scan_real_folder -- --ignored --nocapture`
    /// Set `BONCONVERTER_OUT_DIR=<folder>` to also convert in both modes.
    #[test]
    #[ignore]
    fn scan_real_folder() {
        let Ok(dir) = std::env::var("BONCONVERTER_SAMPLES") else {
            eprintln!("set BONCONVERTER_SAMPLES to a folder with sample files");
            return;
        };
        let started = std::time::Instant::now();
        let report = scan(Path::new(&dir));
        println!(
            "{} files, {} unreadable, {} candidates in {:.2?}",
            report.files_seen,
            report.unreadable,
            report.entries.len(),
            started.elapsed()
        );
        for (i, e) in report.entries.iter().enumerate() {
            match &e.status {
                Ok(s) => {
                    assert!(s.feature_count > 0);
                    println!("  OK  #{i} [{}] {} features, {} warnings", e.group.format_label, s.feature_count, s.warnings.len())
                }
                Err(r) => println!("  NO  #{i} [{}] {r}", e.group.format_label),
            }
        }
        if let Ok(out) = std::env::var("BONCONVERTER_OUT_DIR") {
            let groups = valid_groups(&report);
            for mode in [Mode::Individual, Mode::Merged] {
                let started = std::time::Instant::now();
                let r = convert(&groups, mode, &Path::new(&out).join(format!("{mode:?}")), false).unwrap();
                println!(
                    "{mode:?}: {} shapes, {} warnings, {} errors in {:.2?}",
                    r.outputs.len(),
                    r.warnings.len(),
                    r.errors.len(),
                    started.elapsed()
                );
                for e in &r.errors {
                    println!("  ERROR [{}] {}", e.format_label, e.message);
                }
            }
        }
    }
}
