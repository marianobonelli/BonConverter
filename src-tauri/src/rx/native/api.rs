//! Common contract of the prescription writers for proprietary formats
//! (monitors that do not read shapefiles: `.sfv`, `.pre`, `.srm`, Vcom,
//! ISOXML, `.cn1`...). Each format lives in its own module under
//! `rx/native/` and exposes:
//!
//! ```ignore
//! pub const PARAMS: &[Param] = &[...];   // extra values the format needs
//! pub fn write(rx: &NativeRx) -> Result<NativeOutput, String>;
//! ```
//!
//! The writer does not touch the disk: it returns the files (path relative
//! to the profile's folder + bytes) and BonConverter writes them. Rates
//! already come in the unit and with the rounding the monitor profile asks
//! for (seed conversion is done by `rx::convert_seed` before the call).

use std::collections::BTreeMap;

pub use crate::rx::geom::{Polygon, Ring};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeKind {
    Seed,
    /// Fertilizer, agrochemical or any other input applied per area.
    Other,
}

#[derive(Clone, Debug)]
pub struct NativeProduct {
    /// Input name (may be empty or "-No asignado-").
    pub name: String,
    /// Unit of this product's rates in `NativeZone::rates`, already
    /// converted for the profile: "sem/ha", "miles sem/ha", "sem/m",
    /// "sem/10m", "kg/ha", "l/ha"...
    pub unit: String,
    pub kind: NativeKind,
}

#[derive(Clone, Debug)]
pub struct NativeZone {
    /// One or more parts, in WGS84 (lon, lat), outer ring + holes. Rings may
    /// or may not be closed (use `geom::closed` if needed).
    pub polygons: Vec<Polygon>,
    /// One rate per product, in the order of `NativeRx::products`. `None`
    /// = no rate for that product in this zone.
    pub rates: Vec<Option<f64>>,
}

#[derive(Clone, Debug)]
pub struct NativeRx<'a> {
    /// File/field name, already sanitized with the profile's rules.
    pub name: &'a str,
    pub products: &'a [NativeProduct],
    pub zones: &'a [NativeZone],
    /// Values of the format's `PARAMS` (id → text as entered by the user;
    /// the `default` if they left it empty).
    pub params: &'a BTreeMap<String, String>,
}

/// Extra value a format needs (working width, row spacing, firmware
/// version...). The UI shows it as a field.
#[derive(Clone, Copy, Debug)]
pub struct Param {
    pub id: &'static str,
    pub label: &'static str,
    /// Unit to display ("m", "cm", "" if none).
    pub unit: &'static str,
    pub default: &'static str,
    /// For a choice: the valid options (`value`, `label`).
    pub choices: &'static [(&'static str, &'static str)],
    pub help: &'static str,
}

#[derive(Clone, Debug)]
pub struct OutFile {
    /// Path relative to the profile's output folder, with `/`
    /// (e.g. `MAPA.sfv`, `Lote12/product1.dat`, `TASKDATA/TASKDATA.XML`).
    pub rel_path: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct NativeOutput {
    pub files: Vec<OutFile>,
    /// Warnings for the user (limits exceeded, clipped rates, grid
    /// resolution, etc.).
    pub warnings: Vec<String>,
}

pub type WriteFn = fn(&NativeRx) -> Result<NativeOutput, String>;

/// Reads a numeric parameter (accepts a decimal comma).
pub fn param_f64(rx: &NativeRx, id: &str) -> Result<f64, String> {
    let raw = rx.params.get(id).map(String::as_str).unwrap_or("").trim().replace(',', ".");
    raw.parse::<f64>().map_err(|_| format!("missing value \"{id}\" or it is not a number: \"{raw}\""))
}
