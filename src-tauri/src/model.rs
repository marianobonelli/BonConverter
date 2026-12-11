//! Types shared by the detection/parsing engine (`formats/`), the shapefile
//! writer (`shapefile.rs`) and the orchestration (`engine.rs`).

use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Character,
    Numeric { decimals: u8 },
}

#[derive(Clone, Debug)]
pub struct FieldSpec {
    /// Full name (truncated to 10 characters only when the DBF is written).
    pub name: String,
    pub kind: FieldKind,
    pub width: u8,
}

impl FieldSpec {
    pub fn text(name: impl Into<String>, width: u8) -> Self {
        Self { name: name.into(), kind: FieldKind::Character, width }
    }

    pub fn numeric(name: impl Into<String>, width: u8, decimals: u8) -> Self {
        Self { name: name.into(), kind: FieldKind::Numeric { decimals }, width }
    }
}

#[derive(Clone, Debug)]
pub enum FieldValue {
    Text(String),
    Number(f64),
    Null,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GeometryKind {
    Point,
    Polygon,
    Polyline,
}

#[derive(Clone, Debug)]
pub enum Geometry {
    Point { x: f64, y: f64 },
    /// Each ring is a closed list of (x, y) (first point == last).
    /// A simple polygon (no holes) has a single ring.
    Polygon { rings: Vec<Vec<(f64, f64)>> },
    /// Each part is an open list of (x, y) (e.g. a guidance line).
    Polyline { parts: Vec<Vec<(f64, f64)>> },
}

impl Geometry {
    pub fn kind(&self) -> GeometryKind {
        match self {
            Geometry::Point { .. } => GeometryKind::Point,
            Geometry::Polygon { .. } => GeometryKind::Polygon,
            Geometry::Polyline { .. } => GeometryKind::Polyline,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Feature {
    pub geometry: Geometry,
    /// Aligned by position with `ParsedUnit::fields`.
    pub values: Vec<FieldValue>,
}

/// The result of parsing a convertible unit (a file, or a field folder,
/// depending on the format) of a monitor format.
#[derive(Clone, Debug)]
pub struct ParsedUnit {
    /// Name to display and to name the output file with (e.g. the field
    /// name, or the stem of the source file).
    pub name: String,
    pub fields: Vec<FieldSpec>,
    pub features: Vec<Feature>,
    /// Problems that don't prevent the conversion but that the user must see
    /// (e.g. Raven: the number of rebuilt polygons doesn't match the one the
    /// console recorded). They are added to the report's warnings.
    pub warnings: Vec<String>,
    /// Layer within the format, for the unified mode: units of different
    /// layers are not mixed in the same shape (e.g. Raven: the planter, with
    /// one polygon per row unit, the spreader, with one per pass, and the
    /// guidance lines). If `name` ends in `" - <layer>"`, that suffix is
    /// removed from the `FUENTE` column of the unified shape. `None` for
    /// single-layer formats.
    pub layer: Option<String>,
}

/// What is known about a unit after validating it during the scan (see
/// `MonitorFormat::check`): how many features the shape will have, of which
/// type, and the warnings the conversion will give.
#[derive(Clone, Debug)]
pub struct UnitSummary {
    pub feature_count: usize,
    pub geometry: GeometryKind,
    pub warnings: Vec<String>,
}

impl UnitSummary {
    /// `None` if the unit has no features: there is nothing to convert, and
    /// writing an empty shape only confuses.
    pub fn of(unit: &ParsedUnit) -> Option<UnitSummary> {
        let first = unit.features.first()?;
        Some(UnitSummary {
            feature_count: unit.features.len(),
            geometry: first.geometry.kind(),
            warnings: unit.warnings.clone(),
        })
    }
}

/// A group of files that a format detector identified as a single
/// convertible unit (e.g. a `WorkReg.txt`, or a Microelect field folder with
/// `Descripcion.txt` + `L0.txt`).
#[derive(Clone, Debug)]
pub struct DetectedGroup {
    pub format_id: &'static str,
    pub format_label: &'static str,
    pub unit_name: String,
    pub paths: Vec<PathBuf>,
    /// For formats where one file gives several outputs: which of them this
    /// unit is (e.g. a Raven `.jdp` gives one layer per product plus the
    /// guidance lines, and this holds the product GUID or `"lpLines"`).
    /// `None` for the other formats.
    pub sub_unit: Option<String>,
}
