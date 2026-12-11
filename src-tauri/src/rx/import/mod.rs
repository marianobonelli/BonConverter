//! Reading prescriptions in each monitor's proprietary format (the inverse
//! of [`super::native`]), so a prescription made for one monitor can be
//! written again for another.
//!
//! Each format has its own module with `pub fn read(path: &Path) ->
//! Result<RxMap, String>` and ends in the same [`RxMap`] as a prescription
//! shapefile: one row per zone (each combination of rates), with the columns
//! `Dosis Prescrita N`, `Insumo N` and `Unidad N` per product, so the tab
//! detects the product and the unit by itself. Rates are returned in the
//! file's unit, stated in `Unidad N` with the texts `rx::guess_seed_unit`
//! understands ("sem/ha", "miles sem/ha", "sem/m", "sem/10m", "kg/ha",
//! "l/ha"...).
//!
//! Grid formats (Vcom, `.srm`, `.pre`, grid ISOXML) build their polygons
//! with [`raster::polygonize`].

pub mod cnh_cn1;
pub mod controlagro_sfv;
pub mod dye_pre;
pub mod isoxml;
pub mod raster;
pub mod tim_srm;
pub mod verion_vcom;

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::geom::Polygon;
use super::read::{Attr, RxFeature, RxMap};

/// A product of the prescription that was read.
#[derive(Clone, Debug, Default)]
pub struct ImportProduct {
    /// Product name (empty if the file does not store it).
    pub name: String,
    /// Unit of the rates as they come ("sem/ha", "kg/ha"...; empty if
    /// unknown).
    pub unit: String,
}

/// A zone: its polygons (WGS84, lon/lat) and one rate per product (in
/// product order; `None` = no rate).
#[derive(Clone, Debug)]
pub struct ImportZone {
    pub polygons: Vec<Polygon>,
    pub rates: Vec<Option<f64>>,
}

/// Builds the [`RxMap`] with the usual `Dosis Prescrita N` columns. Zones with the same
/// rates are merged into a single (multipart) row; zones with no polygon or
/// no rate are dropped.
pub fn build_map(name: String, products: &[ImportProduct], zones: Vec<ImportZone>, warnings: Vec<String>) -> RxMap {
    let n = products.len();
    let mut columns = Vec::with_capacity(3 * n);
    for i in 1..=n {
        columns.push(format!("Dosis Prescrita {i}"));
    }
    for i in 1..=n {
        columns.push(format!("Insumo {i}"));
    }
    for i in 1..=n {
        columns.push(format!("Unidad {i}"));
    }

    let key = |rates: &[Option<f64>]| -> Vec<Option<i64>> { rates.iter().map(|r| r.map(|v| (v * 1e6).round() as i64)).collect() };
    let mut order: Vec<Vec<Option<i64>>> = Vec::new();
    let mut merged: HashMap<Vec<Option<i64>>, ImportZone> = HashMap::new();
    for mut z in zones {
        z.rates.resize(n, None);
        if z.polygons.is_empty() || z.rates.iter().all(Option::is_none) {
            continue;
        }
        let k = key(&z.rates);
        match merged.get_mut(&k) {
            Some(m) => m.polygons.extend(z.polygons),
            None => {
                order.push(k.clone());
                merged.insert(k, z);
            }
        }
    }

    let text = |s: &str| if s.trim().is_empty() { Attr::Null } else { Attr::Text(s.trim().to_string()) };
    let features = order
        .into_iter()
        .filter_map(|k| merged.remove(&k))
        .map(|z| {
            let mut attrs: Vec<Attr> = z.rates.iter().map(|r| r.map(Attr::Num).unwrap_or(Attr::Null)).collect();
            attrs.extend(products.iter().map(|p| text(&p.name)));
            attrs.extend(products.iter().map(|p| text(&p.unit)));
            RxFeature { polygons: z.polygons, attrs }
        })
        .collect();
    RxMap { name, columns, features, warnings }
}

/// Proprietary format recognized from the chosen path (a file or a dropped
/// folder).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    ControlAgroSfv,
    VerionVcom,
    TimSrm,
    DyePre,
    CnhCn1,
    IsoXml,
}

fn has_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.is_file() && p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name)))
}

fn has_dir(dir: &Path, pred: impl Fn(&str) -> bool) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.is_dir() && p.file_name().is_some_and(|f| pred(&f.to_string_lossy().to_ascii_lowercase())))
}

/// Is this path in a proprietary format? Files by extension (`.sfv`,
/// `.srm`, `.pre`, `productN.map/.dat`, `TASKDATA.XML`, any file inside a
/// `.cn1` folder); folders by what they contain (a `.cn1` card, a Vcom
/// field folder, `TASKDATA`).
pub fn detect(path: &Path) -> Option<Format> {
    if path.is_dir() {
        let name = path.file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if name.ends_with(".cn1") || has_file(path, "index.vy1").is_some() || has_dir(path, |n| n.ends_with(".cn1")).is_some() {
            return Some(Format::CnhCn1);
        }
        if has_file(path, "TASKDATA.XML").is_some() || has_dir(path, |n| n == "taskdata").is_some() {
            return Some(Format::IsoXml);
        }
        if has_file(path, "product1.map").is_some() || (1..=4).any(|i| has_file(path, &format!("product{i}.map")).is_some()) {
            return Some(Format::VerionVcom);
        }
        return None;
    }
    let file = path.file_name().map(|f| f.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let in_cn1 = path.ancestors().skip(1).any(|a| a.file_name().is_some_and(|f| f.to_string_lossy().to_ascii_lowercase().ends_with(".cn1")));
    match ext.as_str() {
        "sfv" => Some(Format::ControlAgroSfv),
        "srm" => Some(Format::TimSrm),
        "pre" => Some(Format::DyePre),
        "vy1" => Some(Format::CnhCn1),
        "xml" if file == "taskdata.xml" => Some(Format::IsoXml),
        "map" | "dat" if file.starts_with("product") => Some(Format::VerionVcom),
        _ if in_cn1 => Some(Format::CnhCn1),
        _ => None,
    }
}

/// Reads the prescription with the format's reader.
pub fn read(format: Format, path: &Path) -> Result<RxMap, String> {
    match format {
        Format::ControlAgroSfv => controlagro_sfv::read(path),
        Format::VerionVcom => verion_vcom::read(path),
        Format::TimSrm => tim_srm::read(path),
        Format::DyePre => dye_pre::read(path),
        Format::CnhCn1 => cnh_cn1::read(path),
        Format::IsoXml => isoxml::read(path),
    }
}

/// Test helper for the `#[ignore]` tests that read field files: the paths
/// under the `BONCONVERTER_SAMPLES` folder (recursively) accepted by `pred`,
/// files and folders alike (a matching folder is not descended into). Empty
/// if the variable is not set.
#[cfg(test)]
pub(crate) fn sample_paths(pred: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    fn walk(dir: &Path, pred: &dyn Fn(&Path) -> bool, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for p in entries.filter_map(Result::ok).map(|e| e.path()) {
            if pred(&p) {
                out.push(p);
            } else if p.is_dir() {
                walk(&p, pred, out);
            }
        }
    }
    let mut out = Vec::new();
    match std::env::var_os("BONCONVERTER_SAMPLES") {
        Some(dir) => walk(Path::new(&dir), &pred, &mut out),
        None => println!("BONCONVERTER_SAMPLES is not set: skipping"),
    }
    out.sort();
    out
}

/// Files under `BONCONVERTER_SAMPLES` with that extension (case-insensitive).
#[cfg(test)]
pub(crate) fn sample_files(ext: &str) -> Vec<PathBuf> {
    sample_paths(|p| p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64) -> Polygon {
        let d = 0.001;
        Polygon { outer: vec![(x, y), (x + d, y), (x + d, y + d), (x, y + d)], holes: vec![] }
    }

    #[test]
    fn build_map_merges_equal_rates_and_names_columns_like_360() {
        let products = [
            ImportProduct { name: "Corn".into(), unit: "sem/ha".into() },
            ImportProduct { name: String::new(), unit: "kg/ha".into() },
        ];
        let zones = vec![
            ImportZone { polygons: vec![square(-60.0, -34.0)], rates: vec![Some(70000.0), Some(100.0)] },
            ImportZone { polygons: vec![square(-60.01, -34.0)], rates: vec![Some(80000.0), None] },
            ImportZone { polygons: vec![square(-60.02, -34.0)], rates: vec![Some(70000.0), Some(100.0)] },
            ImportZone { polygons: vec![square(-60.03, -34.0)], rates: vec![None, None] },
        ];
        let map = build_map("x".into(), &products, zones, vec![]);
        assert_eq!(map.columns, ["Dosis Prescrita 1", "Dosis Prescrita 2", "Insumo 1", "Insumo 2", "Unidad 1", "Unidad 2"]);
        assert_eq!(map.features.len(), 2);
        assert_eq!(map.features[0].polygons.len(), 2);
        assert_eq!(map.features[0].attrs[0], Attr::Num(70000.0));
        assert_eq!(map.features[0].attrs[2], Attr::Text("Corn".into()));
        assert_eq!(map.features[0].attrs[3], Attr::Null);
        assert_eq!(map.features[1].attrs[1], Attr::Null);
        assert_eq!(map.features[1].attrs[5], Attr::Text("kg/ha".into()));
    }
}
