//! Prescriptions: read a prescription map (a polygon shapefile/GeoJSON with
//! rates, loose or zipped) and write it the way each
//! monitor wants it: folder on the USB drive, file name, columns, units and
//! rounding. Each monitor's requirements are in [`profiles`].

pub mod crs;
pub mod geom;
pub mod import;
pub mod native;
pub mod profiles;
pub mod read;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::model::{Feature, FieldSpec, FieldValue, Geometry};
use geom::Polygon;
use profiles::{Columns, ProductKind, Profile, SeedUnit, Slot};
use read::{Attr, RxMap};

// ---------------------------------------------------------------------
// Columns: their names and what each one is
// ---------------------------------------------------------------------

/// Readable column names. Shapefiles come with names cut to
/// 10 characters and disambiguated by GDAL: "Dosis Prescrita 2" becomes
/// "Dosis Pr_1", "Tratamiento 2" becomes "Tratamie_1" (off by one!). They
/// are rebuilt by position so one rate is not mistaken for another.
pub fn display_names(cols: &[String]) -> Vec<String> {
    let mut out = cols.to_vec();
    for (prefix, full) in [("Dosis Pr", "Dosis Prescrita"), ("Tratamie", "Tratamiento")] {
        let already_full = cols.iter().any(|c| c.starts_with(&format!("{full} ")));
        if already_full {
            continue;
        }
        let idxs: Vec<usize> = cols
            .iter()
            .enumerate()
            .filter(|(_, c)| c.chars().count() <= 10 && c.starts_with(prefix))
            .map(|(i, _)| i)
            .collect();
        for (k, &i) in idxs.iter().enumerate() {
            out[i] = format!("{full} {}", k + 1);
        }
    }
    for (short, full) in [
        ("Surface (h", "Surface (has)"),
        ("Zona origi", "Zona original"),
        ("Rinde obje", "Rinde objetivo"),
        ("Área de en", "Área de ensayo"),
    ] {
        for (i, c) in cols.iter().enumerate() {
            if c == short {
                out[i] = full.to_string();
            }
        }
    }
    out
}

/// Filler values prescription exports use when a product is not set.
fn is_placeholder(s: &str) -> bool {
    let t = s.trim().to_lowercase();
    t.is_empty() || t == "-no asignado-" || t == "n/a" || t == "no asignado" || t == "-"
}

fn most_common_text(map: &RxMap, col: usize) -> Option<String> {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for f in &map.features {
        if let Some(t) = f.attrs.get(col).and_then(Attr::as_text) {
            if !is_placeholder(&t) {
                *counts.entry(t).or_default() += 1;
            }
        }
    }
    counts.into_iter().max_by_key(|(_, n)| *n).map(|(t, _)| t)
}

/// Does the column name say it is a rate? ("Dosis Prescrita 1", "RATE",
/// "SEM_HA", "KG_HA", "Fert"...). Area columns don't ("Surface (has)",
/// "AREA_HA"). The keywords include the Spanish words found in input files.
fn is_dose_name(display: &str) -> bool {
    let l = display.to_lowercase();
    let area = ["area", "área", "superf", "surface", "hect"].iter().any(|k| l.contains(k));
    let dose = ["dosis", "rate", "tasa", "dose", "target", "prescri", "densidad", "poblac", "semilla", "seed", "sem_", "sem/", "fert", "kg", "lts", "l_ha", "l/ha", "_ha", "/ha", "rx"]
        .iter()
        .any(|k| l.contains(k));
    dose && !area
}

/// Seed or another input? By the product name if it says so ("Siembra 1"
/// from a `.sfv`, which may come in kg/ha); otherwise by the prescription's
/// unit if there is one, and otherwise by the value (a per-hectare density
/// is in the thousands).
fn guess_kind(product: Option<&str>, unit: Option<&str>, median: Option<f64>) -> Option<ProductKind> {
    if let Some(p) = product.map(|p| p.trim().to_lowercase()) {
        if ["siembra", "semilla", "seed"].iter().any(|k| p.starts_with(k)) {
            return Some(ProductKind::Seed);
        }
    }
    if let Some(u) = unit.map(str::to_lowercase) {
        if ["sem", "seed", "pl/", "plant", "kilocount", "ks/"].iter().any(|k| u.contains(k)) {
            return Some(ProductKind::Seed);
        }
        if ["kg", "l/", "lt", "cc"].iter().any(|k| u.contains(k)) {
            return Some(ProductKind::Other);
        }
    }
    match median {
        Some(m) if m >= 1000.0 => Some(ProductKind::Seed),
        _ => None,
    }
}

fn guess_seed_unit(unit: Option<&str>, median: Option<f64>) -> SeedUnit {
    if let Some(u) = unit.map(str::to_lowercase) {
        if u.contains("mil") || u.contains("ks") || u.contains("kilo") || u.contains("k/ha") {
            return SeedUnit::ThousandPerHa;
        }
        if u.contains("/10m") || u.contains("/10 m") {
            return SeedUnit::Per10m;
        }
        if u.contains("/m") && !u.contains("/m2") && !u.contains("/m²") {
            return SeedUnit::PerMeter;
        }
        if u.contains("ha") {
            return SeedUnit::PerHa;
        }
    }
    match median {
        Some(m) if m >= 1000.0 => SeedUnit::PerHa,
        Some(m) if m >= 15.0 => SeedUnit::ThousandPerHa,
        _ => SeedUnit::PerMeter,
    }
}

// ---------------------------------------------------------------------
// Summary for the UI
// ---------------------------------------------------------------------

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RateDto {
    pub value: f64,
    pub zones: usize,
    pub area_ha: f64,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ColumnDto {
    pub index: usize,
    pub name: String,
    pub display: String,
    pub numeric: bool,
    pub is_dose: bool,
    pub product: Option<String>,
    pub unit: Option<String>,
    /// "seed" | "other"
    pub guess_kind: Option<String>,
    pub guess_seed_unit: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub null_count: usize,
    pub distinct_count: usize,
    /// Distinct rates with their area (empty if there are too many).
    pub rates: Vec<RateDto>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct RxSummaryDto {
    pub path: String,
    pub name: String,
    pub feature_count: usize,
    pub polygon_count: usize,
    pub multipart_count: usize,
    pub hole_count: usize,
    /// Holes not covered by any other zone (no rate).
    pub uncovered_hole_count: usize,
    pub vertex_count: usize,
    pub area_ha: f64,
    pub columns: Vec<ColumnDto>,
    pub warnings: Vec<String>,
    /// For the map: each feature with `_i` (its index) and `c<index>` per
    /// numeric column.
    pub geojson: serde_json::Value,
}

const MAX_RATES_LISTED: usize = 60;

fn rates_of(map: &RxMap, col: usize, areas: &[f64], transform: impl Fn(f64) -> f64) -> (Vec<RateDto>, usize) {
    // Grouped by the value rounded to 6 decimals (GIS software writes
    // 120.000000000000000).
    let mut by_value: BTreeMap<i64, RateDto> = BTreeMap::new();
    for (f, &area) in map.features.iter().zip(areas) {
        let Some(v) = f.attrs.get(col).and_then(Attr::as_f64) else { continue };
        let v = transform(v);
        let key = (v * 1e6).round() as i64;
        let e = by_value.entry(key).or_insert(RateDto { value: v, zones: 0, area_ha: 0.0 });
        e.zones += 1;
        e.area_ha += area;
    }
    let distinct = by_value.len();
    let rates = if distinct <= MAX_RATES_LISTED { by_value.into_values().collect() } else { Vec::new() };
    (rates, distinct)
}

fn feature_area_ha(f: &read::RxFeature) -> f64 {
    f.polygons.iter().map(geom::polygon_area_ha).sum()
}

pub fn load_summary(path: &Path) -> Result<RxSummaryDto, String> {
    let map = cached_map(path)?;
    let displays = display_names(&map.columns);
    let areas: Vec<f64> = map.features.iter().map(feature_area_ha).collect();

    let mut columns = Vec::new();
    for (i, name) in map.columns.iter().enumerate() {
        let values: Vec<f64> = map.features.iter().filter_map(|f| f.attrs.get(i).and_then(Attr::as_f64)).collect();
        let non_null = map
            .features
            .iter()
            .filter(|f| !matches!(f.attrs.get(i), None | Some(Attr::Null)))
            .count();
        let numeric = !values.is_empty() && values.len() == non_null;
        let display = displays[i].clone();
        // "Dosis Prescrita 2" -> "Insumo 2" (product) / "Unidad 2" (unit)
        let n = display.rsplit(' ').next().filter(|s| s.chars().all(|c| c.is_ascii_digit()));
        let lookup = |label: &str| {
            n.and_then(|n| displays.iter().position(|d| d == &format!("{label} {n}")))
                .and_then(|c| most_common_text(&map, c))
        };
        let (product, unit) = if display.starts_with("Dosis Prescrita") { (lookup("Insumo"), lookup("Unidad")) } else { (None, None) };
        let mut sorted = values.clone();
        sorted.sort_by(f64::total_cmp);
        let median = sorted.get(sorted.len() / 2).copied();
        let (rates, distinct_count) = if numeric { rates_of(&map, i, &areas, |v| v) } else { (Vec::new(), 0) };
        columns.push(ColumnDto {
            index: i,
            name: name.clone(),
            is_dose: numeric && is_dose_name(&display),
            guess_kind: guess_kind(product.as_deref(), unit.as_deref(), median).map(|k| if k == ProductKind::Seed { "seed" } else { "other" }.to_string()),
            guess_seed_unit: guess_seed_unit(unit.as_deref(), median).id().to_string(),
            display,
            numeric,
            product,
            unit,
            min: sorted.first().copied(),
            max: sorted.last().copied(),
            null_count: map.features.len() - non_null,
            distinct_count,
            rates,
        });
    }

    let polygon_count = map.features.iter().map(|f| f.polygons.len()).sum();
    let multipart_count = map.features.iter().filter(|f| f.polygons.len() > 1).count();
    let hole_count = map.features.iter().flat_map(|f| &f.polygons).map(|p| p.holes.len()).sum();
    let all_polys: Vec<&Polygon> = map.features.iter().flat_map(|f| &f.polygons).collect();
    let uncovered_hole_count = geom::uncovered_holes(&all_polys);
    let vertex_count = map.features.iter().flat_map(|f| &f.polygons).map(Polygon::vertex_count).sum();

    let mut warnings = map.warnings.clone();
    if !columns.iter().any(|c| c.numeric) {
        warnings.push("the prescription has no numeric column with rates.".into());
    }
    if uncovered_hole_count > 0 {
        warnings.push(format!(
            "it has {uncovered_hole_count} hole(s) with no rate: inside them the monitor applies the default rate (or none). It is best to cover the whole field."
        ));
    }
    if multipart_count > 0 {
        warnings.push(format!(
            "{multipart_count} zone(s) have more than one part: on export they are split into separate polygons (monitors expect single-part polygons)."
        ));
    }

    let geojson_features: Vec<serde_json::Value> = map
        .features
        .iter()
        .enumerate()
        .map(|(fi, f)| {
            let mut props = serde_json::Map::new();
            props.insert("_i".into(), serde_json::json!(fi));
            for c in columns.iter().filter(|c| c.numeric) {
                props.insert(
                    format!("c{}", c.index),
                    f.attrs.get(c.index).and_then(Attr::as_f64).map(|v| serde_json::json!(v)).unwrap_or(serde_json::Value::Null),
                );
            }
            serde_json::json!({
                "type": "Feature",
                "geometry": multipolygon_json(&f.polygons),
                "properties": props,
            })
        })
        .collect();

    Ok(RxSummaryDto {
        path: path.to_string_lossy().to_string(),
        name: map.name.clone(),
        feature_count: map.features.len(),
        polygon_count,
        multipart_count,
        hole_count,
        uncovered_hole_count,
        vertex_count,
        area_ha: areas.iter().sum(),
        columns,
        warnings,
        geojson: serde_json::json!({ "type": "FeatureCollection", "features": geojson_features }),
    })
}

fn multipolygon_json(polys: &[Polygon]) -> serde_json::Value {
    let coords: Vec<Vec<Vec<[f64; 2]>>> = polys
        .iter()
        .map(|p| p.rings().iter().map(|r| r.iter().map(|&(x, y)| [x, y]).collect()).collect())
        .collect();
    serde_json::json!({ "type": "MultiPolygon", "coordinates": coords })
}

// ---------------------------------------------------------------------
// Simplified edges (to preview on the map before exporting)
// ---------------------------------------------------------------------

/// Polygons of each zone (same order as `map.features`) and the area that
/// changes zone, in m².
struct Reshaped {
    polygons: Vec<Vec<Polygon>>,
    swapped_m2: f64,
}

/// How edges are rebuilt (besides the scale).
#[derive(Deserialize, Serialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EdgeOptions {
    /// Smooth (curved edges, the usual) or simplify (straight, fewer
    /// vertices).
    pub smooth: bool,
    /// When smoothing, drop the vertices the curve doesn't need. Otherwise
    /// each edge keeps at least as many vertices as it had. Simplifying
    /// always reduces them.
    pub reduce_vertices: bool,
    /// Also rebuild the field outline and the holes with no rate (otherwise
    /// they stay as they were).
    pub smooth_outline: bool,
    /// Before rebuilding the edges, merge every patch (polygon) smaller than
    /// this, in m², into the neighbour it shares the longest border with:
    /// single pixels and specks pin the edges where three or four zones
    /// meet. 0 = off.
    #[serde(default)]
    pub min_area_m2: f64,
}

impl EdgeOptions {
    /// What the app does unless asked otherwise: smooth without reducing
    /// vertices, without touching the outline and without merging patches.
    pub const DEFAULT: EdgeOptions =
        EdgeOptions { smooth: true, reduce_vertices: false, smooth_outline: false, min_area_m2: 0.0 };

    /// The minimum area: 0 unless it is a positive number.
    fn min_area(&self) -> f64 {
        if self.min_area_m2.is_finite() && self.min_area_m2 > 0.0 { self.min_area_m2 } else { 0.0 }
    }

    /// Key for the cache of [`simplified`].
    fn key(&self) -> (bool, bool, bool, u64) {
        (self.smooth, self.reduce_vertices, self.smooth_outline, self.min_area().to_bits())
    }
}

/// The zones with the edges between zones smoothed (or simplified) to
/// `tol_m` metres with the smoothing crate: each shared edge is rebuilt once and
/// used by both zones, so they still fit together; the field outline only
/// changes with [`EdgeOptions::smooth_outline`]. Patches under
/// [`EdgeOptions::min_area_m2`] are merged first, even at 0 metres. With 0
/// and no minimum area, the originals. The
/// map asks for them while the slider moves and the plan later with the
/// same tolerance: the latest results for the current map are cached so
/// nothing is computed twice.
fn simplified(map: &Arc<RxMap>, tol_m: f64, opts: EdgeOptions) -> Result<Arc<Reshaped>, String> {
    type Cache = Option<(Arc<RxMap>, HashMap<(u64, (bool, bool, bool, u64)), Arc<Reshaped>>)>;
    static CACHE: Mutex<Cache> = Mutex::new(None);
    let tol_m = if tol_m.is_finite() && tol_m > 0.0 { tol_m } else { 0.0 };
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(cache.as_ref(), Some((m, _)) if Arc::ptr_eq(m, map)) {
        *cache = Some((Arc::clone(map), HashMap::new()));
    }
    let (_, by_tol) = cache.as_mut().expect("just initialized");
    let key = (tol_m.to_bits(), opts.key());
    if let Some(done) = by_tol.get(&key) {
        return Ok(Arc::clone(done));
    }
    let zones: Vec<Vec<edge_smooth::Polygon>> = map
        .features
        .iter()
        .map(|f| {
            f.polygons
                .iter()
                .map(|p| edge_smooth::Polygon { outer: p.outer.clone(), holes: p.holes.clone() })
                .collect()
        })
        .collect();
    let options = edge_smooth::Options {
        mode: if opts.smooth { edge_smooth::Mode::Smooth } else { edge_smooth::Mode::Simplify },
        reduce_vertices: opts.reduce_vertices,
        smooth_outline: opts.smooth_outline,
        min_area_m2: opts.min_area(),
        ..edge_smooth::Options::default()
    };
    let out = edge_smooth::smooth_coverage_with(&zones, tol_m, options)
        .map_err(|e| format!("could not rebuild the edges: {e}"))?;
    let done = Arc::new(Reshaped {
        polygons: out
            .zones
            .into_iter()
            .map(|z| z.into_iter().map(|p| Polygon { outer: p.outer, holes: p.holes }).collect())
            .collect(),
        swapped_m2: out.swapped_area_m2,
    });
    if by_tol.len() >= 24 {
        by_tol.clear();
    }
    by_tol.insert(key, Arc::clone(&done));
    Ok(done)
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GeometryDto {
    pub simplify_m: f64,
    #[serde(flatten)]
    pub options: EdgeOptions,
    pub vertex_count: usize,
    pub area_ha: f64,
    /// Area that moves from one zone to another (changes rate): what lies
    /// between the original and the new edge, on both sides.
    pub moved_ha: f64,
    /// One MultiPolygon per zone, in the same order as the summary's GeoJSON.
    pub geometries: Vec<serde_json::Value>,
}

/// The prescription's edges simplified (or smoothed) to `simplify_m`
/// metres, to draw them on the map.
pub fn geometry(path: &Path, simplify_m: f64, options: EdgeOptions) -> Result<GeometryDto, String> {
    let map = cached_map(path)?;
    let done = simplified(&map, simplify_m, options)?;
    let polys = &done.polygons;
    Ok(GeometryDto {
        simplify_m,
        options,
        vertex_count: polys.iter().flatten().map(Polygon::vertex_count).sum(),
        area_ha: polys.iter().flatten().map(geom::polygon_area_ha).sum(),
        moved_ha: done.swapped_m2 / 10_000.0,
        geometries: polys.iter().map(|p| multipolygon_json(p)).collect(),
    })
}

// ---------------------------------------------------------------------
// Profiles for the UI
// ---------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlotDto {
    pub name: String,
    pub label: String,
    /// "seed" | "other"
    pub kind: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileDto {
    pub id: String,
    pub brand: String,
    pub models: String,
    pub folder: String,
    /// "free" | "fixed" | "named" | "one_per_file"
    pub layout: String,
    pub slots: Vec<SlotDto>,
    pub one_column_name: Option<String>,
    pub seed_unit: String,
    pub seed_unit_label: String,
    pub needs_row_spacing_for_seed: bool,
    pub name_max: usize,
    pub name_style: String,
    pub files: Vec<String>,
    pub max_zones: Option<usize>,
    pub max_kb: Option<usize>,
    pub max_rates: Option<usize>,
    pub notes: Vec<String>,
    /// Proprietary format (not a shapefile): the files it produces and the
    /// extra data it needs.
    pub native: bool,
    pub native_files: Vec<String>,
    pub params: Vec<ParamDto>,
    /// Default unit for non-seed inputs ("kg/ha" or "l/ha").
    pub other_unit: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParamDto {
    pub id: String,
    pub label: String,
    pub unit: String,
    pub default: String,
    /// `[value, label]`; empty = free-text field.
    pub choices: Vec<(String, String)>,
    pub help: String,
}

fn kind_id(k: ProductKind) -> &'static str {
    match k {
        ProductKind::Seed => "seed",
        ProductKind::Other => "other",
    }
}

fn slot_dtos(slots: &[Slot]) -> Vec<SlotDto> {
    slots
        .iter()
        .map(|s| SlotDto { name: s.name.to_string(), label: s.label.to_string(), kind: kind_id(s.kind).to_string() })
        .collect()
}

fn ext(p: &Profile, e: &str) -> String {
    if p.upper_ext {
        e.to_ascii_uppercase()
    } else {
        e.to_string()
    }
}

fn written_exts(p: &Profile) -> Vec<String> {
    let mut v = vec![ext(p, "shp")];
    if p.write_shx {
        v.push(ext(p, "shx"));
    }
    v.push(ext(p, "dbf"));
    if p.write_prj {
        v.push(ext(p, "prj"));
    }
    v
}

pub fn profile_dtos() -> Vec<ProfileDto> {
    profiles::PROFILES
        .iter()
        .map(|p| {
            let (layout, slots, one) = match p.columns {
                Columns::Free => ("free", Vec::new(), None),
                Columns::Fixed(s) => ("fixed", slot_dtos(s), None),
                Columns::Named(s) => ("named", slot_dtos(s), None),
                Columns::OnePerFile(n) => ("one_per_file", Vec::new(), Some(n.to_string())),
            };
            ProfileDto {
                id: p.id.into(),
                brand: p.brand.into(),
                models: p.models.into(),
                folder: p.folder.into(),
                layout: layout.into(),
                slots,
                one_column_name: one,
                seed_unit: p.seed_unit.id().into(),
                seed_unit_label: p.seed_unit.label().into(),
                needs_row_spacing_for_seed: p.seed_unit.is_linear(),
                name_max: p.name_max,
                name_style: match p.name_style {
                    profiles::NameStyle::Safe => "safe",
                    profiles::NameStyle::Dos83 => "dos83",
                }
                .into(),
                files: written_exts(p),
                max_zones: p.max_zones,
                max_kb: p.max_kb,
                max_rates: p.max_rates,
                notes: p.notes.iter().map(|s| s.to_string()).collect(),
                native: p.native.is_some(),
                native_files: p.native.map(|n| n.files.iter().map(|f| f.to_string()).collect()).unwrap_or_default(),
                params: p
                    .native
                    .map(|n| {
                        n.params
                            .iter()
                            .map(|q| ParamDto {
                                id: q.id.into(),
                                label: q.label.into(),
                                unit: q.unit.into(),
                                default: q.default.into(),
                                choices: q.choices.iter().map(|(v, l)| (v.to_string(), l.to_string())).collect(),
                                help: q.help.into(),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                other_unit: p.other_unit.into(),
            }
        })
        .collect()
}

pub fn suggested_name(profile_id: &str, rx_name: &str) -> Option<String> {
    profiles::find(profile_id).map(|p| profiles::suggested_name(p, rx_name))
}

// ---------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProductReq {
    /// Prescription column (`None`: unused, filled with zeros if the
    /// monitor requires the column).
    pub column: Option<usize>,
    /// "seed" | "other"
    pub kind: String,
    /// Seed unit IN THE PRESCRIPTION (see `SeedUnit::id`).
    #[serde(default)]
    pub input_unit: Option<String>,
    /// Unit of a non-seed input ("kg/ha" or "l/ha"), for the proprietary
    /// formats that store it. If missing: the one in the prescription's
    /// "Unidad N" column, or the profile's.
    #[serde(default)]
    pub other_unit: Option<String>,
}

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    pub path: String,
    pub profile_id: String,
    /// The root of the USB drive (or any folder).
    pub output_dir: String,
    /// Folder inside `output_dir` (otherwise the profile's).
    #[serde(default)]
    pub folder: Option<String>,
    pub base_name: String,
    /// Free / one file per product: the chosen products, in order.
    /// Fixed columns: one per profile column, in the same order.
    pub products: Vec<ProductReq>,
    #[serde(default)]
    pub row_spacing_cm: Option<f64>,
    #[serde(default)]
    pub simplify_m: f64,
    /// Smooth (curved edges, the usual) or simplify (straight, fewer
    /// vertices): see [`simplified`].
    #[serde(default = "default_true")]
    pub smooth: bool,
    /// See [`EdgeOptions::reduce_vertices`].
    #[serde(default)]
    pub reduce_vertices: bool,
    /// See [`EdgeOptions::smooth_outline`].
    #[serde(default)]
    pub smooth_outline: bool,
    /// See [`EdgeOptions::min_area_m2`].
    #[serde(default)]
    pub min_area_m2: f64,
    #[serde(default = "default_true")]
    pub explode: bool,
    /// Extra data for proprietary formats (id → value); missing ones take
    /// their default value.
    #[serde(default)]
    pub params: BTreeMap<String, String>,
}

fn default_true() -> bool {
    true
}

impl ExportRequest {
    fn edge_options(&self) -> EdgeOptions {
        EdgeOptions {
            smooth: self.smooth,
            reduce_vertices: self.reduce_vertices,
            smooth_outline: self.smooth_outline,
            min_area_m2: self.min_area_m2,
        }
    }
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportColumnDto {
    pub name: String,
    pub source: Option<String>,
    pub unit: String,
    /// For translation in the UI: a seed unit (`SeedUnit::id`) or "other".
    pub unit_id: String,
    pub rates: Vec<RateDto>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportFileDto {
    pub path: String,
    pub file_names: Vec<String>,
    pub zones: usize,
    pub vertices: usize,
    pub size_kb: f64,
    pub columns: Vec<ExportColumnDto>,
}

#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ExportReportDto {
    pub folder: String,
    pub files: Vec<ExportFileDto>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

/// Converts a seed rate between units. `spacing_m`: row spacing, needed to
/// convert from area to linear metre.
pub fn convert_seed(v: f64, from: SeedUnit, to: SeedUnit, spacing_m: Option<f64>) -> Result<f64, String> {
    if to == SeedUnit::AsIs || from == to || from == SeedUnit::AsIs {
        return Ok(v);
    }
    let need_spacing = || {
        spacing_m.filter(|s| *s > 0.0).ok_or_else(|| {
            "the row spacing is missing: it is needed to convert the seed rate from per hectare to per linear metre.".to_string()
        })
    };
    let per_ha = match from {
        SeedUnit::PerHa | SeedUnit::AsIs => v,
        SeedUnit::ThousandPerHa => v * 1000.0,
        SeedUnit::PerMeter => v * 10_000.0 / need_spacing()?,
        SeedUnit::Per10m => v * 1_000.0 / need_spacing()?,
    };
    Ok(match to {
        SeedUnit::PerHa | SeedUnit::AsIs => per_ha,
        SeedUnit::ThousandPerHa => per_ha / 1000.0,
        SeedUnit::PerMeter => per_ha * need_spacing()? / 10_000.0,
        SeedUnit::Per10m => per_ha * need_spacing()? / 1_000.0,
    })
}

fn round_to(v: f64, decimals: u8) -> f64 {
    let f = 10f64.powi(decimals as i32);
    (v * f).round() / f
}

/// A resolved output column.
struct OutColumn {
    name: String,
    source: Option<usize>,
    source_label: Option<String>,
    kind: ProductKind,
    input_unit: SeedUnit,
    output_unit: SeedUnit,
    decimals: u8,
    other_unit: Option<String>,
}

impl OutColumn {
    fn unit_label(&self) -> String {
        match self.kind {
            ProductKind::Seed if self.output_unit == SeedUnit::AsIs => self.input_unit.label().to_string(),
            ProductKind::Seed => self.output_unit.label().to_string(),
            ProductKind::Other => "as in the prescription (kg/ha, l/ha)".to_string(),
        }
    }

    fn unit_id(&self) -> &'static str {
        match self.kind {
            ProductKind::Seed if self.output_unit == SeedUnit::AsIs => self.input_unit.id(),
            ProductKind::Seed => self.output_unit.id(),
            ProductKind::Other => "other",
        }
    }

    fn value(&self, attrs: &[Attr], spacing_m: Option<f64>, nulls: &mut usize) -> Result<f64, String> {
        let Some(col) = self.source else { return Ok(0.0) };
        let raw = match attrs.get(col).and_then(Attr::as_f64) {
            Some(v) => v,
            None => {
                *nulls += 1;
                0.0
            }
        };
        let v = match self.kind {
            ProductKind::Seed => convert_seed(raw, self.input_unit, self.output_unit, spacing_m)?,
            ProductKind::Other => raw,
        };
        Ok(round_to(v, self.decimals))
    }
}

fn parse_kind(s: &str) -> ProductKind {
    if s == "seed" {
        ProductKind::Seed
    } else {
        ProductKind::Other
    }
}

/// Free column names: SEMILLA, SEMILLA2, FERTI, FERTI2, ...
fn free_column_names(kinds: &[ProductKind]) -> Vec<String> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    kinds
        .iter()
        .map(|k| {
            let base = if *k == ProductKind::Seed { "SEMILLA" } else { "FERTI" };
            let n = seen.entry(base).or_default();
            *n += 1;
            if *n == 1 {
                base.to_string()
            } else {
                format!("{base}{n}")
            }
        })
        .collect()
}

/// Which files are written and with which columns.
fn plan_files(profile: &Profile, req: &ExportRequest, displays: &[String]) -> Result<Vec<(String, Vec<OutColumn>)>, String> {
    let base = profiles::file_name_for(profile, &req.base_name);
    let make = |name: String, p: &ProductReq, kind: ProductKind| -> Result<OutColumn, String> {
        let input_unit = p
            .input_unit
            .as_deref()
            .and_then(SeedUnit::from_id)
            .unwrap_or(SeedUnit::PerHa);
        if let Some(c) = p.column {
            if c >= displays.len() {
                return Err("column not found in the prescription: load it again.".into());
            }
        }
        Ok(OutColumn {
            name,
            source: p.column,
            source_label: p.column.map(|c| displays[c].clone()),
            kind,
            input_unit,
            output_unit: profile.seed_unit,
            decimals: if kind == ProductKind::Seed { profile.seed_decimals } else { profile.other_decimals },
            other_unit: p.other_unit.clone().filter(|u| !u.trim().is_empty()),
        })
    };

    match profile.columns {
        Columns::Free => {
            let used: Vec<&ProductReq> = req.products.iter().filter(|p| p.column.is_some()).collect();
            if used.is_empty() {
                return Err("choose at least one rate column.".into());
            }
            let kinds: Vec<ProductKind> = used.iter().map(|p| parse_kind(&p.kind)).collect();
            let names = free_column_names(&kinds);
            let cols = used
                .iter()
                .zip(names)
                .zip(kinds)
                .map(|((p, n), k)| make(n, p, k))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(vec![(base, cols)])
        }
        Columns::Fixed(slots) | Columns::Named(slots) => {
            if req.products.len() != slots.len() {
                return Err("columns are missing for this monitor: choose them again.".into());
            }
            if req.products.iter().all(|p| p.column.is_none()) {
                return Err("choose at least one rate column.".into());
            }
            let fixed = matches!(profile.columns, Columns::Fixed(_));
            let cols = slots
                .iter()
                .zip(&req.products)
                .filter(|(_, p)| fixed || p.column.is_some())
                .map(|(s, p)| make(s.name.to_string(), p, s.kind))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(vec![(base, cols)])
        }
        Columns::OnePerFile(col_name) => {
            let used: Vec<&ProductReq> = req.products.iter().filter(|p| p.column.is_some()).collect();
            if used.is_empty() {
                return Err("choose at least one rate column.".into());
            }
            let kinds: Vec<ProductKind> = used.iter().map(|p| parse_kind(&p.kind)).collect();
            let suffixes = free_column_names(&kinds);
            used.iter()
                .zip(kinds)
                .zip(suffixes)
                .map(|((p, k), suffix)| {
                    let name = if used.len() == 1 {
                        base.clone()
                    } else {
                        // Make the suffix fit within the maximum name length.
                        let room = profile.name_max.saturating_sub(suffix.len() + 1).max(1);
                        let short: String = base.chars().take(room).collect();
                        profiles::file_name_for(profile, &format!("{short}_{suffix}"))
                    };
                    Ok((name, vec![make(col_name.to_string(), p, k)?]))
                })
                .collect()
        }
    }
}

fn io_err(path: &Path, e: std::io::Error) -> String {
    match e.raw_os_error() {
        Some(32) | Some(33) => format!("could not write {}: it is open in another program. Close it and try again.", path.display()),
        _ if e.kind() == std::io::ErrorKind::PermissionDenied => {
            format!("no permission to write to {} (is the USB drive write-protected?).", path.display())
        }
        _ => format!("could not write {}: {e}", path.display()),
    }
}

/// The last prescription read: the UI asks for a "plan" (how the output will
/// look) on every option change, and there is no need to read and unzip the
/// file again each time. Invalidated if the file changes.
fn cached_map(path: &Path) -> Result<Arc<RxMap>, String> {
    type Key = (PathBuf, u64, Option<SystemTime>);
    static LAST: Mutex<Option<(Key, Arc<RxMap>)>> = Mutex::new(None);
    let key: Key = match std::fs::metadata(path) {
        Ok(m) => (path.to_path_buf(), m.len(), m.modified().ok()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((k, map)) = last.as_ref() {
        if *k == key {
            return Ok(Arc::clone(map));
        }
    }
    let map = Arc::new(read::read_rx(path)?);
    *last = Some((key, Arc::clone(&map)));
    Ok(map)
}

/// Bytes each file will take, computed without writing them (same layout
/// as `crate::shapefile`).
fn shape_sizes(profile: &Profile, features: &[Feature], fields: &[FieldSpec]) -> u64 {
    let n = features.len() as u64;
    let shp: u64 = 100
        + features
            .iter()
            .map(|f| match &f.geometry {
                Geometry::Polygon { rings } => {
                    8 + 44 + 4 * rings.len() as u64 + 16 * rings.iter().map(|r| r.len() as u64).sum::<u64>()
                }
                _ => 28,
            })
            .sum::<u64>();
    let record_len: u64 = 1 + fields.iter().map(|f| f.width as u64).sum::<u64>();
    let dbf = 32 + 32 * fields.len() as u64 + 1 + n * record_len + 1;
    let shx = if profile.write_shx { 100 + 8 * n } else { 0 };
    let prj = if profile.write_prj { crate::shapefile::WGS84_WKT.len() as u64 } else { 0 };
    shp + dbf + shx + prj
}

/// Text of a companion column of a rate column ("Dosis
/// Prescrita 2" with label "Insumo" → the most common text in "Insumo 2"),
/// if it has one and it isn't "-No asignado-".
fn rate_companion_text(map: &RxMap, displays: &[String], col: usize, label: &str) -> Option<String> {
    let display = displays.get(col)?;
    if !display.starts_with("Dosis Prescrita") {
        return None;
    }
    let n = display.rsplit(' ').next().filter(|s| s.chars().all(|c| c.is_ascii_digit()))?;
    let c = displays.iter().position(|d| d == &format!("{label} {n}"))?;
    most_common_text(map, c).filter(|t| {
        let t = t.trim();
        !t.is_empty() && !t.starts_with("-No asignado") && t != "N/A"
    })
}

/// Seed unit as the `native` writers understand it.
fn native_seed_unit(u: SeedUnit) -> &'static str {
    match u {
        SeedUnit::AsIs | SeedUnit::PerHa => "sem/ha",
        SeedUnit::ThousandPerHa => "miles sem/ha",
        SeedUnit::PerMeter => "sem/m",
        SeedUnit::Per10m => "sem/10m",
    }
}

/// Builds the input for a proprietary format writer, with the rates already
/// converted and rounded as the profile requires, and calls it.
#[allow(clippy::too_many_arguments)]
fn run_native(
    nat: native::Native,
    profile: &Profile,
    req: &ExportRequest,
    map: &RxMap,
    displays: &[String],
    cols: &[OutColumn],
    zones: &[(Vec<Polygon>, &[Attr], f64)],
    spacing_m: Option<f64>,
    name: &str,
) -> Result<native::api::NativeOutput, String> {
    use native::api::{NativeKind, NativeProduct, NativeRx, NativeZone};

    let products: Vec<NativeProduct> = cols
        .iter()
        .map(|c| {
            let product_name = c.source.and_then(|s| rate_companion_text(map, displays, s, "Insumo"));
            let (kind, unit) = match c.kind {
                ProductKind::Seed => {
                    let u = if c.output_unit == SeedUnit::AsIs { c.input_unit } else { c.output_unit };
                    (NativeKind::Seed, native_seed_unit(u).to_string())
                }
                ProductKind::Other => {
                    // The one the user chose; otherwise the prescription's
                    // ("l/ha", "kg/ha"); otherwise the profile's.
                    let from_rx = c.source.and_then(|s| rate_companion_text(map, displays, s, "Unidad")).and_then(|u| {
                        let u = u.to_lowercase().replace(' ', "");
                        if u.starts_with("l/") || u.starts_with("lt/") || u.starts_with("litros") {
                            Some("l/ha".to_string())
                        } else if u.starts_with("kg") {
                            Some("kg/ha".to_string())
                        } else {
                            None
                        }
                    });
                    (NativeKind::Other, c.other_unit.clone().or(from_rx).unwrap_or_else(|| profile.other_unit.to_string()))
                }
            };
            let name = product_name.or_else(|| c.source_label.clone()).unwrap_or_else(|| c.name.clone());
            NativeProduct { name, unit, kind }
        })
        .collect();

    let mut ignored = 0usize;
    let native_zones: Vec<NativeZone> = zones
        .iter()
        .map(|(polys, attrs, _)| {
            let rates = cols
                .iter()
                .map(|c| match c.source {
                    // Unused fixed column: written as 0, as in the shapefile.
                    None => Ok(Some(0.0)),
                    Some(s) if attrs.get(s).and_then(Attr::as_f64).is_none() => Ok(None),
                    Some(_) => c.value(attrs, spacing_m, &mut ignored).map(Some),
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok(NativeZone { polygons: polys.clone(), rates })
        })
        .collect::<Result<_, String>>()?;

    let mut params: BTreeMap<String, String> =
        nat.params.iter().map(|p| (p.id.to_string(), p.default.to_string())).collect();
    for (k, v) in &req.params {
        if nat.params.iter().any(|p| p.id == k) && !v.trim().is_empty() {
            params.insert(k.clone(), v.trim().to_string());
        }
    }

    (nat.write)(&NativeRx { name, products: &products, zones: &native_zones, params: &params })
}

/// Writes the prescription for the chosen monitor.
pub fn export(req: &ExportRequest) -> Result<ExportReportDto, String> {
    run(req, true)
}

/// Same as [`export`] but without writing anything: how the output will look
/// (converted rates, zones, size, warnings), to show it before generating.
pub fn plan(req: &ExportRequest) -> Result<ExportReportDto, String> {
    run(req, false)
}

fn run(req: &ExportRequest, write: bool) -> Result<ExportReportDto, String> {
    let profile = profiles::find(&req.profile_id).ok_or_else(|| format!("unknown monitor: {}", req.profile_id))?;
    let map = cached_map(Path::new(&req.path))?;
    let displays = display_names(&map.columns);
    let spacing_m = req.row_spacing_cm.filter(|s| *s > 0.0).map(|cm| cm / 100.0);
    let plan = plan_files(profile, req, &displays)?;

    // Output geometry: simplified (if requested) and as single-part polygons
    // (if requested), each with its zone's attributes.
    let shapes = simplified(&map, req.simplify_m, req.edge_options())?;
    let mut zones: Vec<(Vec<Polygon>, &[Attr], f64)> = Vec::new();
    for (f, polys) in map.features.iter().zip(shapes.polygons.iter().cloned()) {
        if req.explode {
            for p in polys {
                let area = geom::polygon_area_ha(&p);
                zones.push((vec![p], &f.attrs, area));
            }
        } else if !polys.is_empty() {
            // A zone made only of patches under the minimum area is left
            // with none.
            let area = polys.iter().map(geom::polygon_area_ha).sum();
            zones.push((polys, &f.attrs, area));
        }
    }

    let folder_rel = req.folder.clone().unwrap_or_else(|| profile.folder.to_string());
    let folder_rel = folder_rel.trim_matches(|c| c == '/' || c == '\\').to_string();
    let mut dir = PathBuf::from(&req.output_dir);
    for part in folder_rel.split(['/', '\\']).filter(|s| !s.is_empty()) {
        dir.push(part);
    }
    if write {
        std::fs::create_dir_all(&dir).map_err(|e| io_err(&dir, e))?;
    }

    let mut warnings = map.warnings.clone();
    let mut files = Vec::new();
    for (name, cols) in &plan {
        let mut nulls = 0usize;
        let mut features = Vec::with_capacity(zones.len());
        let mut out_values: Vec<Vec<f64>> = Vec::with_capacity(zones.len());
        for (polys, attrs, _) in &zones {
            let values: Vec<f64> = cols
                .iter()
                .map(|c| c.value(attrs, spacing_m, &mut nulls))
                .collect::<Result<_, _>>()?;
            let rings: Vec<Vec<(f64, f64)>> = polys.iter().flat_map(Polygon::rings).collect();
            features.push(Feature {
                geometry: Geometry::Polygon { rings },
                values: values.iter().map(|&v| FieldValue::Number(v)).collect(),
            });
            out_values.push(values);
        }

        let (size_kb, file_names, first_path) = if let Some(nat) = profile.native {
            // Proprietary format: its writer builds it and here it is only saved.
            let out = run_native(nat, profile, req, &map, &displays, cols, &zones, spacing_m, name)?;
            warnings.extend(out.warnings);
            let targets: Vec<PathBuf> = out
                .files
                .iter()
                .map(|f| f.rel_path.split('/').filter(|s| !s.is_empty()).fold(dir.clone(), |d, part| d.join(part)))
                .collect();
            let existing = if req.output_dir.is_empty() { 0 } else { targets.iter().filter(|t| t.exists()).count() };
            if write {
                for t in targets.iter().filter(|t| t.exists()) {
                    std::fs::OpenOptions::new().write(true).open(t).map_err(|e| io_err(t, e))?;
                }
                for (t, f) in targets.iter().zip(&out.files) {
                    if let Some(parent) = t.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
                    }
                    std::fs::write(t, &f.bytes).map_err(|e| io_err(t, e))?;
                }
            } else if existing > 0 {
                warnings.push(format!("{name}: already exists in that folder and will be replaced."));
            }
            let bytes: usize = out.files.iter().map(|f| f.bytes.len()).sum();
            let first = targets.first().cloned().unwrap_or_else(|| dir.clone());
            (bytes as f64 / 1024.0, out.files.into_iter().map(|f| f.rel_path).collect::<Vec<_>>(), first)
        } else {
            let fields: Vec<FieldSpec> = cols
                .iter()
                .enumerate()
                .map(|(ci, c)| {
                    let longest = out_values
                        .iter()
                        .map(|vals| crate::shapefile::to_fixed(vals[ci], c.decimals).len())
                        .max()
                        .unwrap_or(1);
                    FieldSpec::numeric(c.name.clone(), (longest + 2).clamp(8, 20) as u8, c.decimals)
                })
                .collect();

            let path_for = |e: &str| dir.join(format!("{name}.{}", ext(profile, e)));
            let targets: Vec<PathBuf> = written_exts(profile).iter().map(|e| dir.join(format!("{name}.{e}"))).collect();
            // With no output folder chosen yet, there is nothing to compare against.
            let existing = if req.output_dir.is_empty() { 0 } else { targets.iter().filter(|t| t.exists()).count() };
            if write {
                for t in targets.iter().filter(|t| t.exists()) {
                    std::fs::OpenOptions::new().write(true).open(t).map_err(|e| io_err(t, e))?;
                }
                let shx_path = path_for("shx");
                let stats =
                    crate::shapefile::write_dbf(&path_for("dbf"), &fields, &features).map_err(|e| e.to_string())?;
                warnings.extend(stats.warnings());
                crate::shapefile::write_shp_shx(&path_for("shp"), &shx_path, &features).map_err(|e| e.to_string())?;
                if !profile.write_shx {
                    std::fs::remove_file(&shx_path).ok();
                }
                if profile.write_prj {
                    crate::shapefile::write_prj(&path_for("prj")).map_err(|e| e.to_string())?;
                }
            } else if existing > 0 {
                warnings.push(format!("{name}: already exists in that folder and will be replaced."));
            }

            (
                shape_sizes(profile, &features, &fields) as f64 / 1024.0,
                written_exts(profile).iter().map(|e| format!("{name}.{e}")).collect(),
                path_for("shp"),
            )
        };
        let vertices: usize = zones.iter().flat_map(|(p, _, _)| p).map(Polygon::vertex_count).sum();

        // Output rates with their area.
        let columns_dto: Vec<ExportColumnDto> = cols
            .iter()
            .enumerate()
            .map(|(ci, c)| {
                let mut by_value: BTreeMap<i64, RateDto> = BTreeMap::new();
                for (vals, (_, _, area)) in out_values.iter().zip(&zones) {
                    let v = vals[ci];
                    let e = by_value.entry((v * 1e6).round() as i64).or_insert(RateDto { value: v, zones: 0, area_ha: 0.0 });
                    e.zones += 1;
                    e.area_ha += area;
                }
                let distinct = by_value.len();
                if let Some(max) = profile.max_rates {
                    if distinct > max {
                        warnings.push(format!(
                            "{}: {distinct} distinct rates; the monitor accepts {max} and groups the rest.",
                            c.name
                        ));
                    }
                }
                ExportColumnDto {
                    name: c.name.clone(),
                    source: c.source_label.clone(),
                    unit: c.unit_label(),
                    unit_id: c.unit_id().to_string(),
                    rates: if distinct <= MAX_RATES_LISTED { by_value.into_values().collect() } else { Vec::new() },
                }
            })
            .collect();

        if nulls > 0 {
            let how = if profile.native.is_some() { "were left without a rate" } else { "were set to 0" };
            warnings.push(format!("{name}: {nulls} value(s) with no rate in the prescription {how}."));
        }
        if let Some(max) = profile.max_zones {
            if zones.len() > max {
                warnings.push(format!(
                    "{name}: it has {} polygons and the monitor accepts {max}. Raise the minimum area, merge zones with the same rate before exporting, or split the field into several maps.",
                    zones.len()
                ));
            }
        }
        if let Some(max) = profile.max_kb {
            if size_kb > max as f64 {
                warnings.push(format!(
                    "{name}: it is {:.0} KB and the monitor accepts {max} KB. Generate it again with a higher «Smooth edges» or with «Straight edges», which leave fewer vertices.",
                    size_kb.ceil()
                ));
            }
        }

        files.push(ExportFileDto {
            path: first_path.to_string_lossy().to_string(),
            file_names,
            zones: zones.len(),
            vertices,
            size_kb,
            columns: columns_dto,
        });
    }

    let out_polys: Vec<&Polygon> = zones.iter().flat_map(|(p, _, _)| p).collect();
    let holes = geom::uncovered_holes(&out_polys);
    if holes > 0 {
        warnings.push(format!(
            "the prescription has {holes} hole(s) with no rate: inside them the monitor applies the default rate (or none). It is best to cover the whole field."
        ));
    }
    if profile.id == "john_deere"
        && files.iter().flat_map(|f| &f.columns).flat_map(|c| &c.rates).any(|r| r.value == 0.0)
    {
        warnings.push("some zones have a rate of 0: on John Deere a rate of 0 turns sections off.".into());
    }

    Ok(ExportReportDto {
        folder: dir.to_string_lossy().to_string(),
        files,
        warnings,
        notes: profile.notes.iter().map(|s| s.to_string()).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names_undo_gdal_truncation_of_360_columns() {
        let cols: Vec<String> = [
            "Insumo 1", "Unidad 1", "Surface (h", "Tratamient", "Tratamie_1", "Zona origi", "Área de en", "Dosis Pres",
            "Dosis Pr_1", "Dosis Pr_2", "Dosis Pr_3",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let d = display_names(&cols);
        assert_eq!(d[2], "Surface (has)");
        assert_eq!(d[3], "Tratamiento 1");
        assert_eq!(d[4], "Tratamiento 2");
        assert_eq!(d[7], "Dosis Prescrita 1");
        assert_eq!(d[8], "Dosis Prescrita 2"); // not "Dosis Pr_1" = 1!
        assert_eq!(d[10], "Dosis Prescrita 4");
        assert_eq!(d[6], "Área de ensayo");
    }

    #[test]
    fn seed_unit_conversions() {
        let s = Some(0.525); // 52.5 cm
        assert_eq!(convert_seed(60000.0, SeedUnit::PerHa, SeedUnit::ThousandPerHa, None).unwrap(), 60.0);
        assert_eq!(convert_seed(57.6, SeedUnit::ThousandPerHa, SeedUnit::PerHa, None).unwrap(), 57600.0);
        assert!((convert_seed(60000.0, SeedUnit::PerHa, SeedUnit::PerMeter, s).unwrap() - 3.15).abs() < 1e-9);
        assert!((convert_seed(60000.0, SeedUnit::PerHa, SeedUnit::Per10m, s).unwrap() - 31.5).abs() < 1e-9);
        assert!((convert_seed(3.15, SeedUnit::PerMeter, SeedUnit::PerHa, s).unwrap() - 60000.0).abs() < 1e-6);
        assert!(convert_seed(60000.0, SeedUnit::PerHa, SeedUnit::PerMeter, None).is_err());
        assert_eq!(convert_seed(60000.0, SeedUnit::PerHa, SeedUnit::AsIs, None).unwrap(), 60000.0);
    }

    #[test]
    fn free_names() {
        use ProductKind::*;
        assert_eq!(free_column_names(&[Seed, Other, Other]), vec!["SEMILLA", "FERTI", "FERTI2"]);
    }

    fn sample_geojson(dir: &Path) -> PathBuf {
        let text = r#"{"meta": {"name": "PV_S_F_MZ_Lote 12A"}, "type": "FeatureCollection", "features": [
          {"type": "Feature", "geometry": {"type": "MultiPolygon", "coordinates": [
             [[[-58.0, -38.0], [-58.0, -38.001], [-58.001, -38.001], [-58.001, -38.0], [-58.0, -38.0]]],
             [[[-58.01, -38.0], [-58.01, -38.001], [-58.011, -38.001], [-58.011, -38.0], [-58.01, -38.0]]]
           ]},
           "properties": {"Insumo 1": "Corn DK72-10", "Unidad 1": "sem/ha", "Insumo 2": "MAP", "Unidad 2": "kg/ha", "Dosis Prescrita 1": 62000.0, "Dosis Prescrita 2": 120.0}},
          {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [[[-58.002, -38.0], [-58.002, -38.001], [-58.003, -38.001], [-58.003, -38.0], [-58.002, -38.0]]]},
           "properties": {"Insumo 1": "Corn DK72-10", "Unidad 1": "sem/ha", "Insumo 2": "MAP", "Unidad 2": "kg/ha", "Dosis Prescrita 1": 46000.0, "Dosis Prescrita 2": 40.0}}
        ]}"#;
        let path = dir.join("Sample_Lote 12A.geojson");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn summary_reads_360_products_units_and_rates() {
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-summary-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = load_summary(&sample_geojson(&dir)).unwrap();
        assert_eq!(s.name, "PV_S_F_MZ_Lote 12A");
        assert_eq!(s.feature_count, 2);
        assert_eq!(s.polygon_count, 3);
        assert_eq!(s.multipart_count, 1);
        let seed = s.columns.iter().find(|c| c.display == "Dosis Prescrita 1").unwrap();
        assert!(seed.is_dose);
        assert_eq!(seed.product.as_deref(), Some("Corn DK72-10"));
        assert_eq!(seed.guess_kind.as_deref(), Some("seed"));
        assert_eq!(seed.guess_seed_unit, "per_ha");
        assert_eq!(seed.rates.iter().map(|r| r.value).collect::<Vec<_>>(), vec![46000.0, 62000.0]);
        let fert = s.columns.iter().find(|c| c.display == "Dosis Prescrita 2").unwrap();
        assert_eq!(fert.guess_kind.as_deref(), Some("other"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn map_geometry_lines_up_with_the_summary_and_follows_the_tolerance() {
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-geometry-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let path = sample_geojson(&dir);
        let s = load_summary(&path).unwrap();
        let simplify = EdgeOptions { smooth: false, ..EdgeOptions::DEFAULT };
        let original = geometry(&path, 0.0, simplify).unwrap();
        assert_eq!(original.geometries.len(), s.feature_count);
        assert_eq!(original.vertex_count, s.vertex_count);
        assert!((original.area_ha - s.area_ha).abs() < 1e-9);
        assert_eq!(original.geometries[0], s.geojson["features"][0]["geometry"]);
        // ~100 m squares: with 5 m there is nothing to remove and it stays the same.
        let simplified = geometry(&path, 5.0, simplify).unwrap();
        assert_eq!(simplified.geometries.len(), s.feature_count);
        assert_eq!(simplified.vertex_count, s.vertex_count);
        // The squares don't touch: all their edges are outline, which is
        // only smoothed on request.
        let smoothed = geometry(&path, 20.0, EdgeOptions::DEFAULT).unwrap();
        assert_eq!(smoothed.geometries, original.geometries);
        assert_eq!(smoothed.moved_ha, 0.0);
        let outline = geometry(&path, 20.0, EdgeOptions { smooth_outline: true, ..EdgeOptions::DEFAULT }).unwrap();
        assert_ne!(outline.geometries, original.geometries);
        assert!(outline.moved_ha > 0.0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn min_area_merges_specks_and_drops_the_zones_left_empty() {
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-min-area-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        // A ~100 m square with a ~100 m² speck of another rate inside.
        let text = r#"{"type": "FeatureCollection", "features": [
          {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [
             [[-58.0, -38.0], [-58.0, -38.001], [-58.001, -38.001], [-58.001, -38.0], [-58.0, -38.0]],
             [[-58.0005, -38.0005], [-58.0004, -38.0005], [-58.0004, -38.0004], [-58.0005, -38.0004], [-58.0005, -38.0005]]
           ]}, "properties": {"Dosis": 62000.0}},
          {"type": "Feature", "geometry": {"type": "Polygon", "coordinates": [
             [[-58.0005, -38.0005], [-58.0005, -38.0004], [-58.0004, -38.0004], [-58.0004, -38.0005], [-58.0005, -38.0005]]
           ]}, "properties": {"Dosis": 46000.0}}
        ]}"#;
        let path = dir.join("speck.geojson");
        std::fs::write(&path, text).unwrap();
        let s = load_summary(&path).unwrap();
        let opts = |min_area_m2| EdgeOptions { min_area_m2, ..EdgeOptions::DEFAULT };

        // Under the speck's area nothing changes, even without smoothing.
        let kept = geometry(&path, 0.0, opts(50.0)).unwrap();
        assert_eq!(kept.moved_ha, 0.0);
        assert_eq!(kept.geometries[1], s.geojson["features"][1]["geometry"]);
        // Over it, the speck goes to the square, which loses its hole.
        let merged = geometry(&path, 0.0, opts(200.0)).unwrap();
        assert!((merged.area_ha - s.area_ha).abs() < 1e-6);
        assert!(merged.moved_ha > 0.005 && merged.moved_ha < 0.02, "{}", merged.moved_ha);
        assert_eq!(merged.geometries[1]["coordinates"].as_array().map(Vec::len), Some(0));
        assert_eq!(merged.geometries[0]["coordinates"][0].as_array().map(Vec::len), Some(1));

        // The empty zone is not written, exploded or not.
        let col = s.columns.iter().find(|c| c.display == "Dosis").unwrap().index;
        for explode in [true, false] {
            let req = ExportRequest {
                path: path.to_string_lossy().into(),
                profile_id: "trimble_classic".into(),
                output_dir: String::new(),
                folder: None,
                base_name: "speck".into(),
                products: vec![ProductReq {
                    column: Some(col),
                    kind: "seed".into(),
                    input_unit: Some("per_ha".into()),
                    other_unit: None,
                }],
                row_spacing_cm: None,
                simplify_m: 0.0,
                smooth: true,
                reduce_vertices: false,
                smooth_outline: false,
                min_area_m2: 200.0,
                explode,
                params: BTreeMap::new(),
            };
            assert_eq!(plan(&req).unwrap().files[0].zones, 1, "explode: {explode}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Tries every file in a folder as a prescription (doesn't run by
    /// default): what is read, which columns are taken as rates and where it lands.
    /// `BONCONVERTER_RX_DIR=<folder> cargo test rx_try_dir -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn rx_try_dir() {
        let Ok(dir) = std::env::var("BONCONVERTER_RX_DIR") else { return };
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
            if ["shx", "dbf", "prj", "cpg"].contains(&ext.as_str()) {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            match load_summary(&path) {
                Err(e) => println!("{name}: ERROR {e}"),
                Ok(s) => {
                    let first = s.geojson["features"][0]["geometry"]["coordinates"][0][0][0].clone();
                    let doses: Vec<String> = s
                        .columns
                        .iter()
                        .filter(|c| c.numeric)
                        .map(|c| format!("{}{}[{:?}..{:?}]", c.display, if c.is_dose { "*" } else { "" }, c.min, c.max))
                        .collect();
                    println!("{name}: {} zones, {:.2} ha, first vertex {first}, numeric {doses:?}", s.feature_count, s.area_ha);
                    for w in &s.warnings {
                        println!("    warning: {w}");
                    }
                }
            }
        }
    }

    /// How long simplifying a real prescription takes (doesn't run by default):
    /// `BONCONVERTER_RX=<file> cargo test --release rx_simplify_timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn rx_simplify_timing() {
        let Ok(path) = std::env::var("BONCONVERTER_RX") else { return };
        let s = load_summary(Path::new(&path)).unwrap();
        println!("original: {} vertices, {:.3} ha", s.vertex_count, s.area_ha);
        let out = std::env::var("BONCONVERTER_RX_OUT").ok();
        let products: Vec<ProductReq> = s
            .columns
            .iter()
            .filter(|c| c.is_dose)
            .map(|c| ProductReq { column: Some(c.index), kind: "other".into(), input_unit: None, other_unit: None })
            .collect();
        // A map with no rates (a classification): the first column.
        let products = if products.is_empty() {
            vec![ProductReq { column: s.columns.first().map(|c| c.index), kind: "other".into(), input_unit: None, other_unit: None }]
        } else {
            products
        };
        for (smooth, tol) in [false, true].into_iter().flat_map(|m| [0.0, 0.5, 1.0, 1.5, 2.0, 3.0, 5.0, 10.0, 20.0].map(|t| (m, t))) {
            let t = std::time::Instant::now();
            let g = geometry(Path::new(&path), tol, EdgeOptions { smooth, ..EdgeOptions::DEFAULT }).unwrap();
            let ms = t.elapsed().as_millis();
            let json = serde_json::to_string(&g).unwrap().len();
            println!(
                "{} {tol:>4} m: {:>6} vertices, area {:+.4} %, rate changes on {:.3} ha ({:.2} %), {:>4} ms, {} KB of JSON",
                if smooth { "smooth" } else { "simpl." },
                g.vertex_count,
                (g.area_ha / s.area_ha - 1.0) * 100.0,
                g.moved_ha,
                g.moved_ha / s.area_ha * 100.0,
                ms,
                json / 1024
            );
            // To check with GDAL (holes, overlaps, validity).
            if let Some(out) = &out {
                export(&ExportRequest {
                    path: path.clone(),
                    profile_id: "generic".into(),
                    output_dir: Path::new(out).join(format!("topo_{}_{tol}", if smooth { "smooth" } else { "simpl" })).to_string_lossy().into(),
                    folder: None,
                    base_name: "zones".into(),
                    products: products.clone(),
                    row_spacing_cm: None,
                    simplify_m: tol,
                    smooth,
                    reduce_vertices: false,
                    smooth_outline: false,
                    min_area_m2: 0.0,
                    explode: false,
                    params: BTreeMap::new(),
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn exports_for_trimble_in_thousands_inside_aggps_prescriptions() {
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-trimble-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let path = sample_geojson(&dir);
        let usb = dir.join("usb");
        let s = load_summary(&path).unwrap();
        let seed = s.columns.iter().find(|c| c.display == "Dosis Prescrita 1").unwrap().index;
        let fert = s.columns.iter().find(|c| c.display == "Dosis Prescrita 2").unwrap().index;
        let req = ExportRequest {
            path: path.to_string_lossy().into(),
            profile_id: "trimble_classic".into(),
            output_dir: usb.to_string_lossy().into(),
            folder: None,
            base_name: "Lote 12A".into(),
            products: vec![
                ProductReq { column: Some(seed), kind: "seed".into(), input_unit: Some("per_ha".into()), other_unit: None },
                ProductReq { column: Some(fert), kind: "other".into(), input_unit: None, other_unit: None },
            ],
            row_spacing_cm: None,
            simplify_m: 0.0,
            smooth: false,
            reduce_vertices: false,
            smooth_outline: false,
            min_area_m2: 0.0,
            explode: true,
            params: BTreeMap::new(),
        };
        // The plan writes nothing and reports the same as what is written later.
        let planned = plan(&req).unwrap();
        assert!(!usb.exists());
        let report = export(&req).unwrap();
        assert_eq!(planned.files[0].zones, report.files[0].zones);
        let written: u64 = ["shp", "shx", "dbf", "prj"]
            .iter()
            .map(|e| std::fs::metadata(usb.join("AgGPS").join("Prescriptions").join(format!("Lote_12A.{e}"))).unwrap().len())
            .sum();
        assert_eq!((planned.files[0].size_kb * 1024.0).round() as u64, written);
        let shp = usb.join("AgGPS").join("Prescriptions").join("Lote_12A.shp");
        assert!(shp.exists());
        assert_eq!(report.files[0].zones, 3); // the multipart zone was split
        assert_eq!(report.files[0].columns[0].name, "SEMILLA");
        let rates: Vec<f64> = report.files[0].columns[0].rates.iter().map(|r| r.value).collect();
        assert_eq!(rates, vec![46.0, 62.0]);

        // Read back what was written: same zones and columns.
        let back = read::read_rx(&shp).unwrap();
        assert_eq!(back.columns, vec!["SEMILLA", "FERTI"]);
        assert_eq!(back.features.len(), 3);
        assert_eq!(back.features[0].attrs, vec![Attr::Num(62.0), Attr::Num(120.0)]);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exports_every_native_format_through_the_same_pipeline() {
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-native-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let path = sample_geojson(&dir);
        let s = load_summary(&path).unwrap();
        let seed = s.columns.iter().find(|c| c.display == "Dosis Prescrita 1").unwrap().index;
        let fert = s.columns.iter().find(|c| c.display == "Dosis Prescrita 2").unwrap().index;
        let seed_req = ProductReq { column: Some(seed), kind: "seed".into(), input_unit: Some("per_ha".into()), other_unit: None };
        let fert_req = ProductReq { column: Some(fert), kind: "other".into(), input_unit: None, other_unit: None };
        let none = ProductReq { column: None, kind: "other".into(), input_unit: None, other_unit: None };
        let cases: Vec<(&str, Vec<ProductReq>, &str)> = vec![
            ("verion_vcom", vec![seed_req.clone(), fert_req.clone()], "Lote_12A/product2.dat"),
            ("controlagro_4500", vec![seed_req.clone(), none.clone(), fert_req.clone(), none.clone()], "LOTE12A.sfv"),
            ("dye_terra", vec![seed_req.clone(), fert_req.clone()], "LOTE12A.pre"),
            ("dye_nitro", vec![fert_req.clone()], "LOTE12A.pre"),
            ("tim_srm", vec![seed_req.clone(), fert_req.clone()], "Lote_12A.srm"),
            ("cnh_cn1", vec![seed_req.clone(), fert_req.clone()], ".cn1/index.vy1"),
            ("isoxml", vec![seed_req.clone(), fert_req.clone()], "TASKDATA/TASKDATA.XML"),
        ];
        for (profile_id, products, expected) in cases {
            let p = profiles::find(profile_id).unwrap();
            assert!(p.native.is_some(), "{profile_id}");
            let usb = dir.join(profile_id);
            let req = ExportRequest {
                path: path.to_string_lossy().into(),
                profile_id: profile_id.into(),
                output_dir: usb.to_string_lossy().into(),
                folder: None,
                base_name: profiles::suggested_name(p, "PV_S_F_MZ_Lote 12A"),
                products,
                row_spacing_cm: Some(52.5),
                simplify_m: 0.0,
                smooth: false,
                reduce_vertices: false,
                smooth_outline: false,
                min_area_m2: 0.0,
                explode: true,
                params: BTreeMap::new(),
            };
            let planned = plan(&req).unwrap_or_else(|e| panic!("{profile_id}: {e}"));
            assert!(!usb.exists(), "{profile_id}: the plan writes nothing");
            let report = export(&req).unwrap_or_else(|e| panic!("{profile_id}: {e}"));
            // The .cn1 gets a new SUID on every export: compare the counts.
            assert_eq!(planned.files[0].file_names.len(), report.files[0].file_names.len(), "{profile_id}");
            assert!(report.files[0].file_names.iter().any(|n| n.ends_with(expected)), "{profile_id}: {:?}", report.files[0].file_names);
            let total: u64 = report.files[0]
                .file_names
                .iter()
                .map(|n| std::fs::metadata(usb.join(n)).unwrap_or_else(|_| panic!("{profile_id}: missing {n}")).len())
                .sum();
            assert_eq!((report.files[0].size_kb * 1024.0).round() as u64, total, "{profile_id}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn exports_for_cuffia_with_fixed_columns_zero_filled_8_3_name_and_shx() {
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-cuffia-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let path = sample_geojson(&dir);
        let s = load_summary(&path).unwrap();
        let seed = s.columns.iter().find(|c| c.display == "Dosis Prescrita 1").unwrap().index;
        let fert = s.columns.iter().find(|c| c.display == "Dosis Prescrita 2").unwrap().index;
        let report = export(&ExportRequest {
            path: path.to_string_lossy().into(),
            profile_id: "cuffia_ag9500".into(),
            output_dir: dir.join("sd").to_string_lossy().into(),
            folder: None,
            base_name: "PV_S_F_MZ_Lote 12A".into(),
            products: vec![
                ProductReq { column: Some(fert), kind: "other".into(), input_unit: None, other_unit: None },
                ProductReq { column: None, kind: "other".into(), input_unit: None, other_unit: None },
                ProductReq { column: Some(seed), kind: "seed".into(), input_unit: Some("per_ha".into()), other_unit: None },
            ],
            row_spacing_cm: Some(52.5),
            simplify_m: 0.0,
            smooth: false,
            reduce_vertices: false,
            smooth_outline: false,
            min_area_m2: 0.0,
            explode: true,
            params: BTreeMap::new(),
        })
        .unwrap();
        let shp = dir.join("sd").join("PVSFMZLO.SHP");
        assert!(shp.exists(), "{:?}", report.files[0].file_names);
        assert!(dir.join("sd").join("PVSFMZLO.DBF").exists());
        assert!(dir.join("sd").join("PVSFMZLO.SHX").exists());
        assert!(!dir.join("sd").join("PVSFMZLO.PRJ").exists());
        let names: Vec<&str> = report.files[0].columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["ferti1", "ferti2", "siembra"]);
        // 62,000 seeds/ha at 52.5 cm = 3.255 seeds/m = 32.55 per 10 m -> 32.6 (1 decimal)
        let seeds: Vec<f64> = report.files[0].columns[2].rates.iter().map(|r| r.value).collect();
        assert_eq!(seeds, vec![24.2, 32.6]);
        let zeros: Vec<f64> = report.files[0].columns[1].rates.iter().map(|r| r.value).collect();
        assert_eq!(zeros, vec![0.0]);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// For manual testing with a real prescription (doesn't run by default):
    /// `BONCONVERTER_RX=<file> BONCONVERTER_RX_OUT=<folder> cargo test rx_real_file -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn rx_real_file() {
        let Ok(path) = std::env::var("BONCONVERTER_RX") else { return };
        let s = load_summary(Path::new(&path)).unwrap();
        println!(
            "{}: {} zones, {} polygons ({} multipart, {} holes, {} uncovered), {} vertices, {:.2} ha",
            s.name, s.feature_count, s.polygon_count, s.multipart_count, s.hole_count, s.uncovered_hole_count, s.vertex_count, s.area_ha
        );
        for w in &s.warnings {
            println!("  warning: {w}");
        }
        for c in &s.columns {
            println!(
                "  [{}] {} -> {} num={} rate={} prod={:?} unit={:?} kind={:?}/{} range={:?}..{:?} nulls={} distinct={} {:?}",
                c.index, c.name, c.display, c.numeric, c.is_dose, c.product, c.unit, c.guess_kind, c.guess_seed_unit,
                c.min, c.max, c.null_count, c.distinct_count,
                c.rates.iter().map(|r| format!("{}:{:.2}ha", r.value, r.area_ha)).collect::<Vec<_>>()
            );
        }
        let Ok(out) = std::env::var("BONCONVERTER_RX_OUT") else { return };
        let doses: Vec<&ColumnDto> = s.columns.iter().filter(|c| c.is_dose && c.null_count < s.feature_count).collect();
        for p in profiles::PROFILES {
            let products: Vec<ProductReq> = match p.columns {
                Columns::Fixed(slots) | Columns::Named(slots) => slots
                    .iter()
                    .map(|slot| {
                        let src = doses.iter().find(|c| c.guess_kind.as_deref() == Some(kind_id(slot.kind)));
                        ProductReq { column: src.map(|c| c.index), kind: kind_id(slot.kind).into(), input_unit: Some("per_ha".into()), other_unit: None }
                    })
                    .collect(),
                _ => doses
                    .iter()
                    .map(|c| ProductReq {
                        column: Some(c.index),
                        kind: c.guess_kind.clone().unwrap_or("other".into()),
                        input_unit: Some(c.guess_seed_unit.clone()),
                        other_unit: None,
                    })
                    .collect(),
            };
            for simplify in [0.0, 2.0] {
                let r = export(&ExportRequest {
                    path: path.clone(),
                    profile_id: p.id.into(),
                    output_dir: Path::new(&out).join(format!("{}_{simplify}", p.id)).to_string_lossy().into(),
                    folder: None,
                    base_name: suggested_name(p.id, &s.name).unwrap(),
                    products: products.clone(),
                    row_spacing_cm: Some(52.5),
                    simplify_m: simplify,
                    smooth: false,
                    reduce_vertices: false,
                    smooth_outline: false,
                    min_area_m2: 0.0,
                    explode: true,
                    params: BTreeMap::new(),
                });
                match r {
                    Ok(r) => {
                        for f in &r.files {
                            println!(
                                "{} (simplify {simplify} m): {} — {} zones, {} vertices, {:.1} KB — {}",
                                p.id,
                                f.file_names.join(" "),
                                f.zones,
                                f.vertices,
                                f.size_kb,
                                f.columns
                                    .iter()
                                    .map(|c| format!("{}={:?} [{}]", c.name, c.rates.iter().map(|r| r.value).collect::<Vec<_>>(), c.unit))
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            );
                        }
                        for w in &r.warnings {
                            println!("    warning: {w}");
                        }
                    }
                    Err(e) => println!("{}: ERROR {e}", p.id),
                }
            }
        }
    }

    #[test]
    fn exports_one_file_per_product_for_stara() {
        let dir = std::env::temp_dir().join(format!("bonconverter-rx-stara-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        let path = sample_geojson(&dir);
        let s = load_summary(&path).unwrap();
        let seed = s.columns.iter().find(|c| c.display == "Dosis Prescrita 1").unwrap().index;
        let fert = s.columns.iter().find(|c| c.display == "Dosis Prescrita 2").unwrap().index;
        let req = ExportRequest {
            path: path.to_string_lossy().into(),
            profile_id: "stara".into(),
            output_dir: dir.join("usb").to_string_lossy().into(),
            folder: None,
            base_name: "Lote 12A".into(),
            products: vec![
                ProductReq { column: Some(seed), kind: "seed".into(), input_unit: Some("per_ha".into()), other_unit: None },
                ProductReq { column: Some(fert), kind: "other".into(), input_unit: None, other_unit: None },
            ],
            row_spacing_cm: None,
            simplify_m: 0.0,
            smooth: false,
            reduce_vertices: false,
            smooth_outline: false,
            min_area_m2: 0.0,
            explode: true,
            params: BTreeMap::new(),
        };
        // Without row spacing it can't convert to seeds per metre.
        assert!(export(&req).unwrap_err().contains("row spacing"));
        let report = export(&ExportRequest { row_spacing_cm: Some(52.5), ..req }).unwrap();
        assert_eq!(report.files.len(), 2);
        let maps_dir = dir.join("usb").join("Datos").join("Mapas");
        assert!(maps_dir.join("Lote_12A_SEMILLA.shp").exists());
        assert!(maps_dir.join("Lote_12A_FERTI.shp").exists());
        assert!(report.files.iter().all(|f| f.columns[0].name == "DOSISP"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
