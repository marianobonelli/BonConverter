//! Raven format (CR7/CR12+ consoles): native `.jdp` job file, the same one
//! that is uploaded to the Slingshot portal. The output follows the
//! shapefiles Slingshot exports for the same job, validated against field
//! files.
//!
//! The `.jdp` is a zip with JSON metadata (`job.json` is the one that
//! matters) and a binary blob `{radFileId}.jdf`: a chain of little-endian
//! TLV blocks `[u16 total length][u16 type][data]`, from the first byte to
//! the last. The first block (type `0x64`) carries the `RAD` signature.
//! Blocks used:
//!
//! - `0x71` vehicle position (elevation and speed);
//! - `0x96` implement tick (runtime, heading vector and reference point in
//!   ECEF);
//! - `0x76` state of an implement's sections (2 = on);
//! - `0x94` ISO 11783 values (DDI/value) of a section, only when they change;
//! - `0x95` guidance line point (ECEF), with end-of-line flag and width.
//!
//! A `.jdp` gives several outputs, as in Slingshot: one polygon layer per
//! product (`<field>_<radId>` in Slingshot) and another with the guidance
//! lines (`<field>_lpLines`). So `detect` emits one group per product and
//! another for the lines, all with the same file and a different `sub_unit`
//! (the product GUID in `productList`, or `"lpLines"`). If the `.jdp` can't
//! be inspected (broken zip, no `job.json`, exported without the `.jdf`,
//! ...), a single group without `sub_unit` is emitted: converting it or
//! opening the preview shows the error, with the reason and what to do.
//!
//! Notes:
//!
//! - `FECHA_HORA` (the device records in UTC) is converted to the local time
//!   of the time zone where the field is, according to its coordinates (see
//!   `super::FieldClock`);
//! - a product without rows, or a job without guidance lines, gives a
//!   warning instead of an empty shapefile;
//! - the rate is tracked per product, not per implement, so an implement
//!   carrying two products keeps both rates;
//! - exact ties are rounded half to even (as Slingshot does, see
//!   `round_half_even`) on the value itself, before it reaches the generic
//!   DBF writer, which rounds like JS `toFixed`.

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use serde_json::Value;
use zip::result::ZipError;
use zip::ZipArchive;

use crate::fsindex::FileIndex;
use crate::model::{DetectedGroup, Feature, FieldSpec, FieldValue, Geometry, GeometryKind, ParsedUnit, UnitSummary};

use super::MonitorFormat;

/// `sub_unit` of the guidance lines layer (products use their GUID, which
/// comes in braces, so it can't collide).
const LINES_SUB_UNIT: &str = "lpLines";
const LINES_TITLE: &str = "guidance lines";

pub struct RavenJdp;

impl MonitorFormat for RavenJdp {
    fn id(&self) -> &'static str {
        "raven_jdp"
    }

    fn label(&self) -> &'static str {
        "Raven (.jdp)"
    }

    fn output_suffix(&self) -> &'static str {
        "siembra"
    }

    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup> {
        let mut groups = Vec::new();
        for f in index.with_ext("jdp") {
            let path = f.path.clone();
            // As in TIM, the unit is the file (the `jobs` folder of the USB
            // drive holds several `.jdp` files), named without extension.
            let label = super::relative_label(&index.root, &path.with_extension(""));
            match inspect(&path) {
                Some(parts) => {
                    for (sub_unit, title) in parts {
                        groups.push(DetectedGroup {
                            format_id: self.id(),
                            format_label: self.label(),
                            unit_name: format!("{label} - {title}"),
                            paths: vec![path.clone()],
                            sub_unit: Some(sub_unit),
                        });
                    }
                }
                None => groups.push(DetectedGroup {
                    format_id: self.id(),
                    format_label: self.label(),
                    unit_name: label,
                    paths: vec![path],
                    sub_unit: None,
                }),
            }
        }
        groups
    }

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String> {
        let path = group
            .paths
            .first()
            .ok_or_else(|| "Raven group without a .jdp file".to_string())?;
        parse_unit(path, group.sub_unit.as_deref(), &group.unit_name, None).map_err(|e| e.user_message())
    }

    /// Without building the geometry: counting the polygons (one per tick and
    /// section on) and the lines is enough. The `.jdf` is read only once for
    /// all the layers of the same file (see `load`).
    fn check(&self, group: &DetectedGroup) -> Result<UnitSummary, String> {
        let path = group
            .paths
            .first()
            .ok_or_else(|| "Raven group without a .jdp file".to_string())?;
        check_unit(path, group.sub_unit.as_deref()).map_err(|e| e.user_message())
    }
}

// ---------------------------------------------------------------------
// Errors with an explanation for the user
// ---------------------------------------------------------------------

#[derive(Clone, Debug)]
struct JdpError {
    message: String,
    hint: Option<String>,
}

impl JdpError {
    fn new(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self { message: message.into(), hint: Some(hint.into()) }
    }

    fn plain(message: impl Into<String>) -> Self {
        Self { message: message.into(), hint: None }
    }

    fn user_message(&self) -> String {
        match &self.hint {
            Some(h) => format!("{} What to do: {h}", self.message),
            None => self.message.clone(),
        }
    }
}

const HINT_COPY_AGAIN: &str =
    "Copy the .jdp again from the console or the USB drive: the copy or the download was probably interrupted.";
const HINT_EXPORT_AGAIN: &str = "Export the job again from the console.";

/// An integer with a comma as thousands separator.
fn fmt_int(n: f64) -> String {
    let n = n.round() as i64;
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 {
        format!("-{out}")
    } else {
        out
    }
}

/// File size in MB (one decimal below 10 MB) or KB.
fn fmt_size(bytes: f64) -> String {
    if bytes >= 1e6 {
        let decimals = if bytes >= 1e7 { 0 } else { 1 };
        let text = format!("{:.*}", decimals, bytes / 1e6);
        let (int_part, frac_part) = text.split_once('.').unwrap_or((text.as_str(), ""));
        let frac_part = frac_part.trim_end_matches('0');
        let int_part = fmt_int(int_part.parse::<f64>().unwrap_or(0.0));
        if frac_part.is_empty() {
            format!("{int_part} MB")
        } else {
            format!("{int_part}.{frac_part} MB")
        }
    } else {
        format!("{} KB", (bytes / 1e3).round().max(1.0))
    }
}

// ---------------------------------------------------------------------
// Zip: central directory (detects truncated zips) and CRC check of each entry
// ---------------------------------------------------------------------

fn open_zip<R: Read + Seek>(mut reader: R) -> Result<ZipArchive<R>, JdpError> {
    let not_zip = || {
        JdpError::new(
            "it is not a valid .jdp file (it is not a zip).",
            "Check that it is the job file exactly as the Raven console exports it, not renamed or opened with another program.",
        )
    };
    let bad_index = || JdpError::new("the .jdp is damaged: the zip index is not valid.", HINT_COPY_AGAIN);

    let len = reader.seek(SeekFrom::End(0)).map_err(|_| not_zip())?;
    let mut head = [0u8; 4];
    let head_ok = len >= 22
        && reader.seek(SeekFrom::Start(0)).is_ok()
        && reader.read_exact(&mut head).is_ok()
        && u32::from_le_bytes(head) == 0x0403_4b50;
    if !head_ok {
        return Err(not_zip());
    }

    // The zip ends with the end of central directory record: if it isn't in
    // the last 64 KB, the file is truncated.
    let tail_len = len.min(22 + 0xffff);
    let mut tail = vec![0u8; tail_len as usize];
    reader
        .seek(SeekFrom::Start(len - tail_len))
        .and_then(|_| reader.read_exact(&mut tail))
        .map_err(|_| bad_index())?;
    let has_end = (0..=tail.len() - 22).rev().any(|i| tail[i..i + 4] == [0x50, 0x4b, 0x05, 0x06]);
    if !has_end {
        return Err(JdpError::new(
            "the .jdp is incomplete: the zip is truncated (its end is missing).",
            HINT_COPY_AGAIN,
        ));
    }

    reader.seek(SeekFrom::Start(0)).map_err(|_| bad_index())?;
    ZipArchive::new(reader).map_err(|_| bad_index())
}

fn read_entry<R: Read + Seek>(zip: &mut ZipArchive<R>, name: &str) -> Result<Vec<u8>, JdpError> {
    let crc_error = || {
        JdpError::new(
            format!("the .jdp is damaged: {name} fails the integrity check (CRC)."),
            HINT_COPY_AGAIN,
        )
    };
    let unsupported = |method: String| {
        JdpError::new(
            format!("the .jdp uses an unsupported compression type in {name}{method}."),
            "Use the .jdp exactly as the console exports it, without recompressing it with another program.",
        )
    };

    let mut file = match zip.by_name(name) {
        Ok(f) => f,
        Err(ZipError::CompressionMethodNotSupported(m)) => return Err(unsupported(format!(" (method {m})"))),
        Err(ZipError::UnsupportedArchive(_)) => return Err(unsupported(String::new())),
        Err(_) => {
            return Err(JdpError::new(format!("the .jdp is damaged: {name} can't be read."), HINT_COPY_AGAIN))
        }
    };
    let expected = file.size();
    let mut data = Vec::with_capacity(expected.min(256 << 20) as usize);
    if let Err(e) = file.read_to_end(&mut data) {
        let text = e.to_string();
        return Err(if e.kind() == io::ErrorKind::UnexpectedEof {
            JdpError::new(format!("the .jdp is incomplete: {name} is truncated."), HINT_COPY_AGAIN)
        } else if text.contains("checksum") {
            crc_error()
        } else if text.contains("ompression method") {
            unsupported(String::new())
        } else {
            JdpError::new(format!("the .jdp is damaged: {name} can't be decompressed."), HINT_COPY_AGAIN)
        });
    }
    if data.len() as u64 != expected {
        return Err(crc_error());
    }
    Ok(data)
}

fn read_job_json<R: Read + Seek>(zip: &mut ZipArchive<R>) -> Result<Value, JdpError> {
    if zip.index_for_name("job.json").is_none() {
        return Err(JdpError::new(
            "it has no job.json: it doesn't look like a Raven console job file.",
            "Check that it is the .jdp exported from the console (jobs folder of the USB drive).",
        ));
    }
    let data = read_entry(zip, "job.json")?;
    serde_json::from_str(&String::from_utf8_lossy(&data))
        .map_err(|_| JdpError::new("the job.json is damaged (it is not valid JSON).", HINT_COPY_AGAIN))
}

/// The data file of the job is the one job.json points to.
fn expected_jdf_name(job: &Value) -> Option<String> {
    match job.get("radFileId")? {
        Value::String(s) if !s.is_empty() => Some(format!("{s}.jdf")),
        Value::Number(n) if n.as_f64() != Some(0.0) => Some(format!("{n}.jdf")),
        _ => None,
    }
}

// ---------------------------------------------------------------------
// job.json: implements (sections, aftOffset) and products (DDI, scale)
// ---------------------------------------------------------------------

struct Section {
    right_offset: f64,
    width: f64,
}

struct Implement {
    id: Option<Value>,
    aft_offset: f64,
    sections: Vec<Section>,
}

struct Product {
    guid: String,
    name: String,
    rad_id: Option<Value>,
    impl_idx: usize,
    actual_ddi: Option<f64>,
    setpoint_ddi: Option<f64>,
    scale: f64,
    /// `dvp.offset` and `dvp.multiplier`: rate = (raw + offset) × scale ×
    /// multiplier (ISO 11783; usually 0 and 1, with no effect).
    offset: f64,
    multiplier: f64,
    decimals: u8,
    /// Rate unit (`kg/ha`, `kilocount/ha`, ...): only for the displayed
    /// name, because Raven names the products "Cobertura 1", "Cobertura 2".
    designator: Option<String>,
    /// Polygons the console says it recorded (`stats.polygons`).
    recorded: Option<f64>,
}

struct Job {
    impls: Vec<Implement>,
    products: Vec<Product>,
    /// Field name on the console (`field.json`).
    field_name: String,
    start_epoch: f64,
    start_runtime: f64,
}

/// JS `Number(v)`, for the fields the device sometimes writes as text
/// (e.g. `startTimeSecondsEpoch` comes as `"1792969633"`).
fn js_number(v: Option<&Value>) -> f64 {
    match v {
        None => f64::NAN,
        Some(Value::Null) => 0.0,
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        Some(Value::Number(n)) => n.as_f64().unwrap_or(f64::NAN),
        Some(Value::String(s)) => {
            let s = s.trim();
            if s.is_empty() {
                0.0
            } else {
                s.parse().unwrap_or(f64::NAN)
            }
        }
        Some(_) => f64::NAN,
    }
}

/// Number of an optional field, or `None` if it is missing or not a number.
fn opt_number(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Null => None,
        other => Some(js_number(Some(other))).filter(|n| n.is_finite()),
    }
}

fn product_entries(job: &Value) -> Vec<(String, &Value)> {
    match job.get("productList") {
        Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Some(Value::Array(items)) => items.iter().enumerate().map(|(i, v)| (i.to_string(), v)).collect(),
        _ => Vec::new(),
    }
}

fn first_channel(p: &Value) -> Option<&Value> {
    p.get("channels")?.get(0).filter(|ch| !ch.is_null())
}

/// Polygons the console says it recorded for a product.
fn recorded_polygons(p: &Value) -> Option<f64> {
    first_channel(p)?.get("stats")?.get("polygons")?.as_f64()
}

fn parse_job(job: &Value) -> Result<Job, JdpError> {
    let segments = job
        .get("implementTrain")
        .and_then(|t| t.get("segments"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let impls: Vec<Implement> = segments
        .iter()
        .filter_map(|s| {
            let implement = s.get("implement").filter(|i| i.is_object())?;
            let sections = implement
                .get("sections")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .map(|x| Section {
                            right_offset: opt_number(x.get("rightOffset")).unwrap_or(f64::NAN),
                            width: opt_number(x.get("width")).unwrap_or(f64::NAN),
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(Implement {
                id: s.get("id").cloned(),
                aft_offset: opt_number(implement.get("aftOffset")).unwrap_or(0.0),
                sections,
            })
        })
        .collect();
    if impls.is_empty() || impls.iter().any(|im| im.sections.is_empty()) {
        return Err(JdpError::new(
            "the job.json doesn't describe the implement or its sections (implementTrain).",
            HINT_EXPORT_AGAIN,
        ));
    }

    let mut products = Vec::new();
    for (guid, p) in product_entries(job) {
        let Some(ch) = first_channel(p) else { continue };
        let channel_impl = ch.get("implementId");
        let Some(impl_idx) = impls.iter().position(|im| im.id.as_ref() == channel_impl) else { continue };
        let dvp = ch.get("dvp");
        let name = match p.get("name") {
            Some(Value::String(s)) if !s.is_empty() => s.clone(),
            _ => guid.clone(),
        };
        products.push(Product {
            name,
            rad_id: p.get("radId").cloned(),
            impl_idx,
            actual_ddi: ch.get("actualDDI").and_then(Value::as_f64),
            setpoint_ddi: ch.get("setpointDDI").and_then(Value::as_f64),
            scale: opt_number(dvp.and_then(|d| d.get("scale"))).filter(|s| *s != 0.0).unwrap_or(0.01),
            offset: opt_number(dvp.and_then(|d| d.get("offset"))).unwrap_or(0.0),
            multiplier: opt_number(dvp.and_then(|d| d.get("multiplier"))).filter(|m| *m != 0.0).unwrap_or(1.0),
            decimals: opt_number(dvp.and_then(|d| d.get("decimals"))).unwrap_or(2.0).clamp(0.0, 10.0) as u8,
            designator: dvp
                .and_then(|d| d.get("designator"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            recorded: recorded_polygons(p),
            guid,
        });
    }
    if products.is_empty() {
        return Err(JdpError::new(
            "the job.json has no products linked to the implement (productList).",
            HINT_EXPORT_AGAIN,
        ));
    }
    // Same order as Slingshot's `_0`, `_1`.
    products.sort_by(|a, b| {
        let ka = opt_number(a.rad_id.as_ref()).unwrap_or(f64::INFINITY);
        let kb = opt_number(b.rad_id.as_ref()).unwrap_or(f64::INFINITY);
        ka.total_cmp(&kb).then_with(|| a.guid.cmp(&b.guid))
    });

    let start_epoch = js_number(job.get("startTimeSecondsEpoch"));
    let start_runtime = js_number(job.get("startTimeSecondsRuntime"));
    if !start_epoch.is_finite() || !start_runtime.is_finite() {
        return Err(JdpError::new(
            "the job.json has no job start time (startTimeSecondsEpoch / startTimeSecondsRuntime).",
            HINT_EXPORT_AGAIN,
        ));
    }
    Ok(Job { impls, products, field_name: String::new(), start_epoch, start_runtime })
}

impl Product {
    fn rate(&self, raw: u32) -> f64 {
        (f64::from(raw) + self.offset) * self.scale * self.multiplier
    }

    /// Unit for the `UNIDAD` column: `kilocount/ha` is thousands of seeds per
    /// hectare.
    fn unit_label(&self) -> String {
        match self.designator.as_deref() {
            Some("kilocount/ha") => "miles sem/ha".into(),
            Some("count/ha") => "sem/ha".into(),
            Some(d) => d.to_string(),
            None => String::new(),
        }
    }
}

/// Known `.jdf` block types (the ones seen in field files, used or not). An
/// unknown one gives a warning: information may be missing.
const KNOWN_BLOCKS: [u16; 24] = [
    0x64, 0x65, 0x68, 0x69, 0x6a, 0x6c, 0x6d, 0x6e, 0x6f, 0x70, 0x71, 0x75, 0x76, 0x77, 0x79, 0x7a, 0x92, 0x93, 0x94,
    0x95, 0x96, 0x97, 0x99, 0x9f,
];

fn rad_id_text(p: &Product) -> String {
    match &p.rad_id {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => p.guid.clone(),
    }
}

/// Displayed name of each product: Raven calls them "Cobertura 1",
/// "Cobertura 2", so the rate unit is added to tell seed (`kilocount/ha`)
/// from fertilizer (`kg/ha`). If two still match, the `radId` breaks the tie
/// (otherwise they would overwrite each other's output file).
fn product_titles(products: &[Product]) -> Vec<String> {
    let base: Vec<String> = products
        .iter()
        .map(|p| match &p.designator {
            Some(d) => format!("{} ({d})", p.name),
            None => p.name.clone(),
        })
        .collect();
    base.iter()
        .zip(products)
        .map(|(title, p)| {
            if base.iter().filter(|other| *other == title).count() > 1 {
                format!("{title} #{}", rad_id_text(p))
            } else {
                title.clone()
            }
        })
        .collect()
}

/// Convertible parts of a healthy `.jdp` (GUID of each product with its name,
/// plus the guidance lines), reading only the zip index and `job.json`,
/// without the `.jdf`. `None` if the `.jdp` has any problem: `parse` gives
/// the detailed error.
fn inspect(path: &Path) -> Option<Vec<(String, String)>> {
    let mut zip = open_zip(BufReader::new(File::open(path).ok()?)).ok()?;
    let job_json = read_job_json(&mut zip).ok()?;
    let jdf_name = expected_jdf_name(&job_json)?;
    zip.index_for_name(&jdf_name)?;
    let job = parse_job(&job_json).ok()?;

    let mut parts: Vec<(String, String)> = job
        .products
        .iter()
        .zip(product_titles(&job.products))
        .map(|(p, title)| (p.guid.clone(), title))
        .collect();
    parts.push((LINES_SUB_UNIT.to_string(), LINES_TITLE.to_string()));
    Some(parts)
}

/// The `.jdp` doesn't contain the `.jdf` job.json points to: explains why.
fn missing_jdf_error<R: Read + Seek>(zip: &ZipArchive<R>, job: &Value, jdf_name: Option<&str>, jdp_len: u64) -> JdpError {
    let others: Vec<String> = zip
        .file_names()
        .filter_map(Result::ok)
        .filter(|n| n.to_ascii_lowercase().ends_with(".jdf"))
        .map(|n| n.into_owned())
        .collect();
    if !others.is_empty() {
        return JdpError::new(
            format!(
                "the data file it contains ({}) doesn't belong to this job (expected {}).",
                others.join(", "),
                jdf_name.unwrap_or("the one job.json points to")
            ),
            "The .jdp looks hand-made or mixed up with another job: export it again from the console.",
        );
    }

    let counts: Vec<Option<f64>> = product_entries(job).into_iter().map(|(_, p)| recorded_polygons(p)).collect();
    let recorded: f64 = counts.iter().map(|c| c.unwrap_or(0.0)).sum();
    if recorded == 0.0 && !counts.is_empty() && counts.iter().all(|c| *c == Some(0.0)) {
        return JdpError::new(
            "the job has no recorded coverage (0 polygons): it was created on the console but never worked, and the .jdp has no job data.",
            "Check that it is the right job.",
        );
    }

    let mut message = format!(
        "the .jdp doesn't contain the job data: it is an export of the job without the coverage file{}, only with its settings.",
        jdf_name.map(|n| format!(" ({n})")).unwrap_or_default()
    );
    let mut hint = "Export the job again from the console, one at a time if needed, and check the size of the .jdp before sending it.".to_string();
    if recorded > 0.0 {
        let sessions = match job.get("radSessions") {
            Some(Value::Number(n)) if n.as_f64() != Some(0.0) => format!(" in {n} sessions"),
            Some(Value::String(s)) if !s.is_empty() => format!(" in {s} sessions"),
            _ => String::new(),
        };
        message.push_str(&format!(
            " The console recorded {} polygons{sessions}, but they weren't included in the export.",
            fmt_int(recorded)
        ));
        // A .jdp with job data takes between 8 and 11 bytes per polygon.
        hint.push_str(&format!(
            " With the job data inside it should be around {}; this one is {}.",
            fmt_size(recorded * 10.0),
            fmt_size(jdp_len as f64)
        ));
    }
    message.push_str(" Slingshot can't recover them from this file either.");
    JdpError::new(message, hint)
}

// ---------------------------------------------------------------------
// .jdf: walking the TLV chain and state machine
// ---------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Pos {
    elev: f64,
    sog: f64,
}

/// State of an implement when one of its ticks closes. `val`/`tgt` are per
/// product of the implement (in the order of `ImplState::products`) and per
/// section.
struct Tick {
    rt: u32,
    point: [f64; 3],
    vec: [f64; 3],
    on: Vec<bool>,
    val: Vec<Vec<u32>>,
    tgt: Vec<Vec<u32>>,
    pos: Option<Pos>,
}

struct ImplState {
    rt: Option<u32>,
    point: [f64; 3],
    vec: [f64; 3],
    on: Vec<bool>,
    /// Indices (in `Job::products`) of this implement's products.
    products: Vec<usize>,
    val: Vec<Vec<u32>>,
    tgt: Vec<Vec<u32>>,
    ticks: Vec<Tick>,
}

impl ImplState {
    fn close_tick(&mut self, pos: Option<Pos>) {
        if let Some(rt) = self.rt {
            self.ticks.push(Tick {
                rt,
                point: self.point,
                vec: self.vec,
                on: self.on.clone(),
                val: self.val.clone(),
                tgt: self.tgt.clone(),
                pos,
            });
        }
    }
}

struct LinePoint {
    ecef: [f64; 3],
    width: f64,
}

struct ParsedJdf {
    impls: Vec<ImplState>,
    lines: Vec<Vec<LinePoint>>,
    unrecognized: usize,
    /// DDIs of values that are neither the actual nor the target rate of any
    /// product (other sensors or channels): they are not converted.
    unknown_ddis: std::collections::BTreeSet<u16>,
    /// Block types not in [`KNOWN_BLOCKS`].
    unknown_blocks: std::collections::BTreeSet<u16>,
}

fn u16_at(buf: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([buf[p], buf[p + 1]])
}

fn u32_at(buf: &[u8], p: usize) -> u32 {
    u32::from_le_bytes(buf[p..p + 4].try_into().unwrap())
}

fn f32_at(buf: &[u8], p: usize) -> f64 {
    f32::from_le_bytes(buf[p..p + 4].try_into().unwrap()) as f64
}

fn f64_at(buf: &[u8], p: usize) -> f64 {
    f64::from_le_bytes(buf[p..p + 8].try_into().unwrap())
}

fn parse_jdf(buf: &[u8], name: &str, job: &Job) -> Result<ParsedJdf, JdpError> {
    if buf.len() < 8 || u16_at(buf, 2) != 0x64 || &buf[4..7] != b"RAD" {
        return Err(JdpError::new(
            format!("the data file {name} doesn't have the expected format (the RAD header is missing)."),
            "It may come from another console model or an unsupported version: convert it with Slingshot and report it so the format can be reviewed.",
        ));
    }

    let mut st: Vec<ImplState> = job
        .impls
        .iter()
        .enumerate()
        .map(|(e, im)| {
            let products: Vec<usize> = (0..job.products.len()).filter(|&i| job.products[i].impl_idx == e).collect();
            let n = im.sections.len();
            ImplState {
                rt: None,
                point: [0.0; 3],
                vec: [0.0; 3],
                on: vec![false; n],
                val: vec![vec![0; n]; products.len()],
                tgt: vec![vec![0; n]; products.len()],
                products,
                ticks: Vec::new(),
            }
        })
        .collect();
    let mut last_pos: Option<Pos> = None;
    let mut lines = Vec::new();
    let mut line: Vec<LinePoint> = Vec::new();
    let mut unrecognized = 0usize;
    let mut unknown_ddis = std::collections::BTreeSet::new();
    let mut unknown_blocks = std::collections::BTreeSet::new();

    let mut p = 0usize;
    while p + 4 <= buf.len() {
        let len = u16_at(buf, p) as usize;
        if len < 4 || p + len > buf.len() {
            return Err(JdpError::new(
                format!(
                    "the data file {name} is damaged or incomplete: the block sequence breaks at byte {} of {}.",
                    fmt_int(p as f64),
                    fmt_int(buf.len() as f64)
                ),
                HINT_EXPORT_AGAIN,
            ));
        }
        let ty = u16_at(buf, p + 2);
        // Minimum length of each block that is read; a shorter one is an
        // unsupported variant and is counted as unrecognized instead of
        // reading garbage.
        let min_len = match ty {
            0x71 => 32,
            0x96 => 46,
            0x76 => 10,
            0x94 => 12,
            0x95 => 33,
            _ => 0,
        };
        if len < min_len {
            unrecognized += 1;
            p += len;
            continue;
        }

        match ty {
            0x71 => last_pos = Some(Pos { elev: f32_at(buf, p + 24), sog: f32_at(buf, p + 28) }),
            0x96 => {
                if let Some(s) = st.get_mut(u16_at(buf, p + 4) as usize) {
                    s.close_tick(last_pos);
                    s.rt = Some(u32_at(buf, p + 6));
                    s.vec = [f32_at(buf, p + 10), f32_at(buf, p + 14), f32_at(buf, p + 18)];
                    s.point = [f64_at(buf, p + 22), f64_at(buf, p + 30), f64_at(buf, p + 38)];
                }
            }
            0x76 => {
                if let Some(s) = st.get_mut(u16_at(buf, p + 4) as usize) {
                    let n = (u16_at(buf, p + 8) as usize).min(s.on.len()).min(len - 10);
                    for k in 0..n {
                        s.on[k] = buf[p + 10 + k] == 2;
                    }
                    // All sections off: the actual rates go back to 0.
                    if s.on.iter().all(|on| !on) {
                        for v in &mut s.val {
                            v.fill(0);
                        }
                    }
                }
            }
            0x94 => {
                let sec = u16_at(buf, p + 4) as usize;
                let e = u16_at(buf, p + 6) as usize;
                let count = u16_at(buf, p + 10) as usize;
                match st.get_mut(e) {
                    Some(s) if 12 + 6 * count == len && sec < s.on.len() => {
                        for i in 0..count {
                            let raw_ddi = u16_at(buf, p + 12 + 6 * i);
                            let ddi = Some(f64::from(raw_ddi));
                            let value = u32_at(buf, p + 14 + 6 * i);
                            let mut used = false;
                            for (slot, &pi) in s.products.iter().enumerate() {
                                let product = &job.products[pi];
                                if ddi == product.actual_ddi {
                                    s.val[slot][sec] = value;
                                    used = true;
                                } else if ddi == product.setpoint_ddi {
                                    s.tgt[slot][sec] = value;
                                    used = true;
                                }
                            }
                            if !used {
                                unknown_ddis.insert(raw_ddi);
                            }
                        }
                    }
                    _ => unrecognized += 1,
                }
            }
            0x95 => {
                line.push(LinePoint {
                    ecef: [f64_at(buf, p + 4), f64_at(buf, p + 12), f64_at(buf, p + 20)],
                    width: f32_at(buf, p + 29),
                });
                // Flag 1 closes the line only if it already has 2 points;
                // otherwise the point becomes the start of the next one.
                if buf[p + 28] == 1 && line.len() >= 2 {
                    lines.push(std::mem::take(&mut line));
                }
            }
            other => {
                if !KNOWN_BLOCKS.contains(&other) {
                    unknown_blocks.insert(other);
                }
            }
        }
        p += len;
    }
    if p != buf.len() {
        return Err(JdpError::new(
            format!(
                "the data file {name} is incomplete: {} stray bytes are left at the end.",
                buf.len() - p
            ),
            HINT_EXPORT_AGAIN,
        ));
    }

    for s in &mut st {
        s.close_tick(last_pos);
    }
    if line.len() >= 2 {
        lines.push(line);
    }
    Ok(ParsedJdf { impls: st, lines, unrecognized, unknown_ddis, unknown_blocks })
}

// ---------------------------------------------------------------------
// Geometry: ECEF <-> WGS84
// ---------------------------------------------------------------------

const WGS_A: f64 = 6378137.0;
const WGS_F: f64 = 1.0 / 298.257223563;
const WGS_E2: f64 = WGS_F * (2.0 - WGS_F);
const WGS_B: f64 = WGS_A * (1.0 - WGS_F);
const WGS_EP2: f64 = (WGS_A * WGS_A - WGS_B * WGS_B) / (WGS_B * WGS_B);
const PI: f64 = std::f64::consts::PI;

/// V8's `Math.hypot`, step by step (normalizes by the largest value and sums
/// with Kahan compensation), so the vertices are reproducible down to the
/// last bit whenever possible.
fn js_hypot(values: &[f64]) -> f64 {
    let mut max = 0.0f64;
    for v in values {
        if v.is_nan() {
            return if values.iter().any(|x| x.is_infinite()) { f64::INFINITY } else { f64::NAN };
        }
        max = max.max(v.abs());
    }
    if max == f64::INFINITY {
        return f64::INFINITY;
    }
    if max == 0.0 {
        return 0.0;
    }
    let mut sum = 0.0f64;
    let mut compensation = 0.0f64;
    for v in values {
        let n = v.abs() / max;
        let summand = n * n - compensation;
        let preliminary = sum + summand;
        compensation = (preliminary - sum) - summand;
        sum = preliminary;
    }
    sum.sqrt() * max
}

fn ecef_to_lon_lat([x, y, z]: [f64; 3]) -> (f64, f64) {
    let p = js_hypot(&[x, y]);
    let th = (z * WGS_A).atan2(p * WGS_B);
    let lat = (z + WGS_EP2 * WGS_B * th.sin().powf(3.0)).atan2(p - WGS_E2 * WGS_A * th.cos().powf(3.0));
    (y.atan2(x) * 180.0 / PI, lat * 180.0 / PI)
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: [f64; 3]) -> [f64; 3] {
    let l = js_hypot(&a);
    [a[0] / l, a[1] / l, a[2] / l]
}

struct Frame {
    right: [f64; 3],
    east: [f64; 3],
    north: [f64; 3],
}

/// Local frame of a tick: geodetic up, right = heading × up.
fn tick_frame(t: &Tick) -> Frame {
    let (lon_deg, lat_deg) = ecef_to_lon_lat(t.point);
    let lon = lon_deg * PI / 180.0;
    let lat = lat_deg * PI / 180.0;
    let up = [lat.cos() * lon.cos(), lat.cos() * lon.sin(), lat.sin()];
    let east = [-lon.sin(), lon.cos(), 0.0];
    let north = [-lat.sin() * lon.cos(), -lat.sin() * lon.sin(), lat.cos()];
    Frame { right: unit(cross(t.vec, up)), east, north }
}

fn edge_point(t: &Tick, frame: &Frame, aft: f64, lateral: f64) -> (f64, f64) {
    ecef_to_lon_lat([
        t.point[0] - t.vec[0] * aft + frame.right[0] * lateral,
        t.point[1] - t.vec[1] * aft + frame.right[1] * lateral,
        t.point[2] - t.vec[2] * aft + frame.right[2] * lateral,
    ])
}

fn azimuth(t: &Tick, frame: &Frame) -> f64 {
    let e = t.vec[0] * frame.east[0] + t.vec[1] * frame.east[1] + t.vec[2] * frame.east[2];
    let n = t.vec[0] * frame.north[0] + t.vec[1] * frame.north[1] + t.vec[2] * frame.north[2];
    (e.atan2(n) * 180.0 / PI + 360.0) % 360.0
}

/// Closed, clockwise outer ring, keeping the starting vertex (the shapefile
/// writer won't reverse it again).
fn closed_clockwise(ring: [(f64, f64); 4]) -> Vec<(f64, f64)> {
    let mut area = 0.0;
    for i in 0..ring.len() {
        let (x0, y0) = ring[i];
        let (x1, y1) = ring[(i + 1) % ring.len()];
        area += x0 * y1 - x1 * y0;
    }
    let mut out = ring.to_vec();
    if area > 0.0 {
        out.reverse();
    }
    out.push(out[0]);
    out
}

// ---------------------------------------------------------------------
// Coverage rows of a product and guidance lines
// ---------------------------------------------------------------------

/// Round half to even on exact ties (e.g. the float 729.65625 to 4 decimals
/// gives 729.6562, not 729.6563), as Slingshot does. Returns the rounded
/// value, which the DBF writer then formats like `toFixed`.
fn round_half_even(v: f64, decimals: u8) -> f64 {
    let f = 10f64.powi(decimals as i32);
    let x = v * f;
    let fl = x.floor();
    let r = if x - fl == 0.5 {
        if fl % 2.0 == 0.0 {
            fl
        } else {
            fl + 1.0
        }
    } else {
        x.round() // no tie: the nearest integer, like Math.round
    };
    r / f
}

// Howard Hinnant: days since 1970-01-01 -> civil date. Local copy, as in
// `tim_gbd.rs`.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// `dd/mm/yyyy hh:mm:ss` of an instant in seconds (already shifted to local
/// time).
fn format_date_time(unix_seconds: f64) -> String {
    let ms = (unix_seconds * 1000.0).trunc() as i64;
    let (y, m, d) = civil_from_days(ms.div_euclid(86_400_000));
    let ms_of_day = ms.rem_euclid(86_400_000);
    let (hh, mm, ss) = (ms_of_day / 3_600_000, (ms_of_day / 60_000) % 60, (ms_of_day / 1000) % 60);
    format!("{d:02}/{m:02}/{y} {hh:02}:{mm:02}:{ss:02}")
}

fn coverage_fields(decimals: u8) -> Vec<FieldSpec> {
    vec![
        FieldSpec::numeric("SECCION", 3, 0),
        FieldSpec::numeric("DOSIS_REAL", 12, decimals),
        FieldSpec::numeric("DOSIS_OBJ", 12, decimals),
        FieldSpec::numeric("VELOCIDAD", 8, 3),
        FieldSpec::numeric("ELEVACION", 10, 4),
        FieldSpec::numeric("RUMBO", 9, 4),
        FieldSpec::text("FECHA_HORA", 19),
        FieldSpec::text("PRODUCTO", 40),
        FieldSpec::text("UNIDAD", 20),
        FieldSpec::text("LOTE", 40),
    ]
}

/// One polygon per tick and per section on, from the tick to the next one of
/// the same implement, with the current rate of that section. `fixed_offset`:
/// fixed offset from UTC (tests only); with `None`, local time is that of the
/// time zone where the field is.
fn coverage_features(job: &Job, parsed: &ParsedJdf, product_idx: usize, fixed_offset: Option<i64>) -> Vec<Feature> {
    let product = &job.products[product_idx];
    let im = &job.impls[product.impl_idx];
    let state = &parsed.impls[product.impl_idx];
    let slot = state.products.iter().position(|&pi| pi == product_idx).expect("product of this implement");
    let ticks = &state.ticks;
    let frames: Vec<Frame> = ticks.iter().map(tick_frame).collect();
    let dec = product.decimals;
    let mut clock = match fixed_offset {
        Some(offset) => super::FieldClock::fixed(offset),
        None => super::FieldClock::for_points(ticks.iter().map(|t| ecef_to_lon_lat(t.point))),
    };

    let mut features = Vec::new();
    for (i, t) in ticks.iter().enumerate() {
        if !t.on.iter().any(|&on| on) {
            continue;
        }
        let ni = if i + 1 < ticks.len() { i + 1 } else { i };
        let tn = &ticks[ni];
        let heading = azimuth(tn, &frames[ni]);
        let utc = job.start_epoch + (t.rt as f64 - job.start_runtime);
        let date_time = format_date_time(utc + clock.offset_seconds(utc.floor() as i64) as f64);
        for (k, section) in im.sections.iter().enumerate() {
            if !t.on[k] {
                continue;
            }
            let left = section.right_offset - section.width / 2.0;
            let right = section.right_offset + section.width / 2.0;
            let ring = closed_clockwise([
                edge_point(t, &frames[i], im.aft_offset, left),
                edge_point(tn, &frames[ni], im.aft_offset, left),
                edge_point(tn, &frames[ni], im.aft_offset, right),
                edge_point(t, &frames[i], im.aft_offset, right),
            ]);
            let number = |v: f64, d: u8| FieldValue::Number(round_half_even(v, d));
            features.push(Feature {
                geometry: Geometry::Polygon { rings: vec![ring] },
                values: vec![
                    FieldValue::Number((k + 1) as f64),
                    number(product.rate(t.val[slot][k]), dec),
                    number(product.rate(t.tgt[slot][k]), dec),
                    t.pos.map_or(FieldValue::Null, |p| number(p.sog * 3.6, 3)),
                    t.pos.map_or(FieldValue::Null, |p| number(p.elev, 4)),
                    number(heading, 4),
                    FieldValue::Text(date_time.clone()),
                    FieldValue::Text(product.name.clone()),
                    FieldValue::Text(product.unit_label()),
                    FieldValue::Text(job.field_name.clone()),
                ],
            });
        }
    }
    features
}

fn coverage_unit(
    unit_name: &str,
    job: &Job,
    parsed: &ParsedJdf,
    product_idxs: &[usize],
    mut warnings: Vec<String>,
    fixed_offset: Option<i64>,
    layer: Option<String>,
) -> Result<ParsedUnit, JdpError> {
    let mut features = Vec::new();
    let mut counts = Vec::with_capacity(product_idxs.len());
    let mut decimals = 0;
    for &pi in product_idxs {
        let rows = coverage_features(job, parsed, pi, fixed_offset);
        counts.push(rows.len());
        decimals = decimals.max(job.products[pi].decimals);
        features.extend(rows);
    }
    check_coverage_counts(job, product_idxs, &counts, &mut warnings)?;

    Ok(ParsedUnit { name: unit_name.to_string(), fields: coverage_fields(decimals), features, warnings, layer })
}

/// Polygons a product gives: one per tick and per section on (the same as
/// `coverage_features` builds, without computing the geometry).
fn count_coverage(job: &Job, parsed: &ParsedJdf, product_idx: usize) -> usize {
    let state = &parsed.impls[job.products[product_idx].impl_idx];
    state.ticks.iter().map(|t| t.on.iter().filter(|&&on| on).count()).sum()
}

/// Warnings and errors based on how many polygons each product gave, the
/// same when converting and when validating during the scan.
fn check_coverage_counts(
    job: &Job,
    product_idxs: &[usize],
    counts: &[usize],
    warnings: &mut Vec<String>,
) -> Result<(), JdpError> {
    for (&pi, &count) in product_idxs.iter().zip(counts) {
        let product = &job.products[pi];
        if let Some(recorded) = product.recorded {
            if count as f64 != recorded {
                warnings.push(format!(
                    "{}: {} polygons were rebuilt and the console recorded {}. The file may be incomplete or use an unsupported format variant: compare against Slingshot before using it.",
                    product.name,
                    fmt_int(count as f64),
                    fmt_int(recorded)
                ));
            }
        }
    }

    if counts.iter().all(|&c| c == 0) {
        let recorded: f64 = product_idxs.iter().map(|&pi| job.products[pi].recorded.unwrap_or(0.0)).sum();
        if recorded > 0.0 {
            return Err(JdpError::new(
                format!(
                    "no job row could be rebuilt, although the console recorded {} polygons.",
                    fmt_int(recorded)
                ),
                "It may be an unsupported format variant: convert it with Slingshot and report it so the converter can be reviewed.",
            ));
        }
        let rest_has_data = job.products.iter().any(|p| p.recorded.unwrap_or(0.0) > 0.0);
        return Err(if rest_has_data && product_idxs.len() == 1 {
            JdpError::plain("this product has no recorded coverage (0 polygons); the rest of the job does.")
        } else {
            JdpError::new(
                "the job has no recorded coverage (0 polygons): it was created on the console but never worked.",
                "Check that it is the right job.",
            )
        });
    }
    Ok(())
}

fn no_lines_error() -> JdpError {
    JdpError::plain("the job has no recorded guidance lines: there is nothing to convert in that layer.")
}

fn lines_unit(unit_name: &str, parsed: &ParsedJdf, warnings: Vec<String>) -> Result<ParsedUnit, JdpError> {
    if parsed.lines.is_empty() {
        return Err(no_lines_error());
    }
    let features = parsed
        .lines
        .iter()
        .map(|line| Feature {
            geometry: Geometry::Polyline { parts: vec![line.iter().map(|pt| ecef_to_lon_lat(pt.ecef)).collect()] },
            values: vec![FieldValue::Number(round_half_even(line[line.len() - 1].width, 4))],
        })
        .collect();
    Ok(ParsedUnit {
        name: unit_name.to_string(),
        fields: vec![FieldSpec::numeric("ANCHO", 9, 4)],
        features,
        warnings,
        layer: Some(LINES_TITLE.to_string()),
    })
}

// ---------------------------------------------------------------------
// Conversion of one part of a .jdp
// ---------------------------------------------------------------------

/// An already read `.jdp`: parsed job.json, walked `.jdf` and the warnings
/// that apply to all its layers.
struct Loaded {
    job: Job,
    parsed: ParsedJdf,
    warnings: Vec<String>,
}

fn load_uncached(path: &Path) -> Result<Loaded, JdpError> {
    let file = File::open(path).map_err(|e| JdpError::plain(format!("the file can't be opened: {e}")))?;
    let jdp_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut zip = open_zip(BufReader::new(file))?;
    let job_json = read_job_json(&mut zip)?;

    let jdf_name = match expected_jdf_name(&job_json) {
        Some(name) if zip.index_for_name(&name).is_some() => name,
        other => return Err(missing_jdf_error(&zip, &job_json, other.as_deref(), jdp_len)),
    };
    let mut job = parse_job(&job_json)?;
    job.field_name = zip
        .index_for_name("field.json")
        .and_then(|_| read_entry(&mut zip, "field.json").ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.get("name").and_then(Value::as_str).map(|s| s.trim().to_string()))
        .unwrap_or_default();
    let parsed = parse_jdf(&read_entry(&mut zip, &jdf_name)?, &jdf_name, &job)?;

    let mut warnings = Vec::new();
    match parsed.unrecognized {
        0 => {}
        1 => warnings.push("1 block of the data file with an unrecognized format was ignored.".to_string()),
        n => warnings.push(format!(
            "{} blocks of the data file with an unrecognized format were ignored.",
            fmt_int(n as f64)
        )),
    }
    let hex = |set: &std::collections::BTreeSet<u16>| set.iter().map(|v| v.to_string()).collect::<Vec<_>>().join(", ");
    if !parsed.unknown_ddis.is_empty() {
        warnings.push(format!(
            "the file has data from other channels or sensors (DDI {}) that BonConverter doesn't convert yet.",
            hex(&parsed.unknown_ddis)
        ));
    }
    if !parsed.unknown_blocks.is_empty() {
        let types: Vec<String> = parsed.unknown_blocks.iter().map(|t| format!("0x{t:02x}")).collect();
        warnings.push(format!(
            "the data file has blocks of an unknown type ({}): information may be missing.",
            types.join(", ")
        ));
    }
    Ok(Loaded { job, parsed, warnings })
}

type CacheKey = (PathBuf, u64, Option<SystemTime>);

thread_local! {
    /// The last `.jdp` read in this thread. A single file gives several
    /// layers (one per product plus the guidance lines) that are validated
    /// and converted one after another in the same thread (the engine splits
    /// the work by file): without this, the whole `.jdf` would be
    /// decompressed and walked once per layer. It is invalidated if the file
    /// changes size or date.
    static LAST_LOADED: RefCell<Option<(CacheKey, Rc<Loaded>)>> = const { RefCell::new(None) };
}

fn load(path: &Path) -> Result<Rc<Loaded>, JdpError> {
    let key: Option<CacheKey> =
        std::fs::metadata(path).ok().map(|m| (path.to_path_buf(), m.len(), m.modified().ok()));
    if let Some(key) = &key {
        let hit = LAST_LOADED.with(|c| c.borrow().as_ref().filter(|(k, _)| k == key).map(|(_, l)| Rc::clone(l)));
        if let Some(hit) = hit {
            return Ok(hit);
        }
    }
    // Drop the previous one before reading the new one, so both aren't in
    // memory at the same time.
    LAST_LOADED.with(|c| *c.borrow_mut() = None);
    let loaded = Rc::new(load_uncached(path)?);
    if let Some(key) = key {
        LAST_LOADED.with(|c| *c.borrow_mut() = Some((key, Rc::clone(&loaded))));
    }
    Ok(loaded)
}

/// Releases the `.jdp` left in memory in this thread (the engine calls it
/// when it finishes validating or converting).
pub fn release_cache() {
    LAST_LOADED.with(|c| *c.borrow_mut() = None);
}

fn product_index(job: &Job, guid: &str) -> Result<usize, JdpError> {
    job.products.iter().position(|p| p.guid == guid).ok_or_else(|| {
        JdpError::plain("the product is no longer in the .jdp: choose the folder again to scan it again.")
    })
}

fn parse_unit(
    path: &Path,
    sub_unit: Option<&str>,
    unit_name: &str,
    fixed_offset: Option<i64>,
) -> Result<ParsedUnit, JdpError> {
    let loaded = load(path)?;
    let (job, parsed) = (&loaded.job, &loaded.parsed);
    let warnings = loaded.warnings.clone();

    match sub_unit {
        Some(LINES_SUB_UNIT) => lines_unit(unit_name, parsed, warnings),
        Some(guid) => {
            let idx = product_index(job, guid)?;
            // Layer for the merged mode: the same name that is displayed
            // (e.g. "Cobertura 1 (kilocount/ha)"), so the planter of several
            // jobs goes to one shapefile and the spreader to another.
            let layer = product_titles(&job.products).swap_remove(idx);
            coverage_unit(unit_name, job, parsed, &[idx], warnings, fixed_offset, Some(layer))
        }
        // Group of a .jdp that couldn't be inspected during the scan: if it
        // can be read now, all products come out together.
        None => {
            let all: Vec<usize> = (0..job.products.len()).collect();
            coverage_unit(unit_name, job, parsed, &all, warnings, fixed_offset, Some("all products".into()))
        }
    }
}

/// The same as `parse_unit` but without building the geometry: counting is
/// enough.
fn check_unit(path: &Path, sub_unit: Option<&str>) -> Result<UnitSummary, JdpError> {
    let loaded = load(path)?;
    let (job, parsed) = (&loaded.job, &loaded.parsed);
    let mut warnings = loaded.warnings.clone();

    let product_idxs: Vec<usize> = match sub_unit {
        Some(LINES_SUB_UNIT) => {
            if parsed.lines.is_empty() {
                return Err(no_lines_error());
            }
            return Ok(UnitSummary { feature_count: parsed.lines.len(), geometry: GeometryKind::Polyline, warnings });
        }
        Some(guid) => vec![product_index(job, guid)?],
        None => (0..job.products.len()).collect(),
    };
    let counts: Vec<usize> = product_idxs.iter().map(|&pi| count_coverage(job, parsed, pi)).collect();
    check_coverage_counts(job, &product_idxs, &counts, &mut warnings)?;
    Ok(UnitSummary { feature_count: counts.iter().sum(), geometry: GeometryKind::Polygon, warnings })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    // -- Building a synthetic .jdp ---------------------------------------

    const LAT: f64 = -33.5;
    const LON: f64 = -60.1;
    const JDF_GUID: &str = "{11111111-2222-3333-4444-555555555555}";

    fn lon_lat_to_ecef(lon_deg: f64, lat_deg: f64) -> [f64; 3] {
        let (lon, lat) = (lon_deg.to_radians(), lat_deg.to_radians());
        let n = WGS_A / (1.0 - WGS_E2 * lat.sin().powi(2)).sqrt();
        [n * lat.cos() * lon.cos(), n * lat.cos() * lon.sin(), n * (1.0 - WGS_E2) * lat.sin()]
    }

    fn north_at(lon_deg: f64, lat_deg: f64) -> [f32; 3] {
        let (lon, lat) = (lon_deg.to_radians(), lat_deg.to_radians());
        [(-lat.sin() * lon.cos()) as f32, (-lat.sin() * lon.sin()) as f32, lat.cos() as f32]
    }

    fn block(ty: u16, data: &[u8]) -> Vec<u8> {
        let mut b = ((data.len() + 4) as u16).to_le_bytes().to_vec();
        b.extend_from_slice(&ty.to_le_bytes());
        b.extend_from_slice(data);
        b
    }

    fn tick(implement: u16, runtime: u32, vec: [f32; 3], point: [f64; 3]) -> Vec<u8> {
        let mut d = implement.to_le_bytes().to_vec();
        d.extend_from_slice(&runtime.to_le_bytes());
        for v in vec {
            d.extend_from_slice(&v.to_le_bytes());
        }
        for v in point {
            d.extend_from_slice(&v.to_le_bytes());
        }
        block(0x96, &d)
    }

    fn sections_state(implement: u16, states: &[u8]) -> Vec<u8> {
        let mut d = implement.to_le_bytes().to_vec();
        d.extend_from_slice(&0u16.to_le_bytes());
        d.extend_from_slice(&(states.len() as u16).to_le_bytes());
        d.extend_from_slice(states);
        block(0x76, &d)
    }

    fn section_values(section: u16, implement: u16, pairs: &[(u16, u32)]) -> Vec<u8> {
        let mut d = section.to_le_bytes().to_vec();
        d.extend_from_slice(&implement.to_le_bytes());
        d.extend_from_slice(&0u16.to_le_bytes());
        d.extend_from_slice(&(pairs.len() as u16).to_le_bytes());
        for (ddi, value) in pairs {
            d.extend_from_slice(&ddi.to_le_bytes());
            d.extend_from_slice(&value.to_le_bytes());
        }
        block(0x94, &d)
    }

    fn position(runtime: u32, elev: f32, sog: f32) -> Vec<u8> {
        let mut d = runtime.to_le_bytes().to_vec();
        d.extend_from_slice(&LAT.to_radians().to_le_bytes());
        d.extend_from_slice(&LON.to_radians().to_le_bytes());
        d.extend_from_slice(&elev.to_le_bytes());
        d.extend_from_slice(&sog.to_le_bytes());
        d.extend_from_slice(&0f32.to_le_bytes()); // distance
        d.extend_from_slice(&[0u8; 5]);
        block(0x71, &d)
    }

    fn guide_point(ecef: [f64; 3], last: bool, width: f32) -> Vec<u8> {
        let mut d = Vec::new();
        for v in ecef {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.push(u8::from(last));
        d.extend_from_slice(&width.to_le_bytes());
        block(0x95, &d)
    }

    /// An implement with 2 sections of 0.5 m, moving 1 m north per second:
    /// 3 ticks with both sections on and a fourth one that only closes the
    /// last polygon (off), plus a 2-point guidance line.
    fn sample_jdf() -> Vec<u8> {
        let vec = north_at(LON, LAT);
        let step = 1.0 / 111_000.0; // ~1 m of latitude
        let point = |i: u32| lon_lat_to_ecef(LON, LAT + step * i as f64);

        let mut jdf = block(0x64, b"RAD\0test");
        jdf.extend(guide_point(point(0), false, 8.4005));
        jdf.extend(guide_point(point(10), true, 8.4005));
        for i in 0..4u32 {
            jdf.extend(tick(0, 1000 + i, vec, point(i)));
            if i == 0 {
                jdf.extend(sections_state(0, &[2, 2]));
                jdf.extend(section_values(0, 0, &[(7, 5000), (6, 8000)]));
                jdf.extend(section_values(1, 0, &[(7, 7965), (6, 8000)]));
            }
            if i == 3 {
                jdf.extend(sections_state(0, &[0, 0]));
            }
            jdf.extend(position(1000 + i, 729.65625, 2.0));
        }
        jdf
    }

    fn sample_job(rad_file_id: &str, polygons: u64) -> String {
        format!(
            r#"{{
              "radFileId": "{rad_file_id}",
              "radSessions": 1,
              "startTimeSecondsEpoch": "1792969633",
              "startTimeSecondsRuntime": "1000",
              "implementTrain": {{ "segments": [
                {{ "id": "{{tractor}}" }},
                {{ "id": "{{impl-a}}", "implement": {{ "aftOffset": 1.5, "sections": [
                  {{ "rightOffset": -0.25, "width": 0.5 }},
                  {{ "rightOffset": 0.25, "width": 0.5 }}
                ] }} }}
              ] }},
              "productList": {{
                "{{prod-a}}": {{ "name": "Cobertura 1", "radId": 0, "channels": [ {{
                  "implementId": "{{impl-a}}", "actualDDI": 7, "setpointDDI": 6,
                  "dvp": {{ "scale": 0.01, "decimals": 2, "designator": "kg/ha" }},
                  "stats": {{ "polygons": {polygons} }}
                }} ] }}
              }}
            }}"#
        )
    }

    fn write_jdp(path: &Path, entries: &[(&str, Vec<u8>)]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, data) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("bonconverter-raven-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(dir.join("jobs")).unwrap();
        dir
    }

    fn good_jdp(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("jobs").join("field1.jdp");
        write_jdp(
            &path,
            &[
                ("job.json", sample_job(JDF_GUID, 6).into_bytes()),
                (&format!("{JDF_GUID}.jdf"), sample_jdf()),
            ],
        );
        path
    }

    fn error_of(path: &Path) -> String {
        let group = DetectedGroup {
            format_id: "raven_jdp",
            format_label: "Raven (.jdp)",
            unit_name: "x".into(),
            paths: vec![path.to_path_buf()],
            sub_unit: None,
        };
        RavenJdp.parse(&group).unwrap_err()
    }

    // -- Tests -------------------------------------------------------------

    #[test]
    fn detects_one_group_per_product_plus_guide_lines() {
        let dir = temp_dir("detect");
        good_jdp(&dir);

        let groups = RavenJdp.detect(&FileIndex::build(&dir));
        let names: Vec<&str> = groups.iter().map(|g| g.unit_name.as_str()).collect();
        assert_eq!(names, vec!["jobs - field1 - Cobertura 1 (kg/ha)", "jobs - field1 - guidance lines"]);
        assert_eq!(groups[0].sub_unit.as_deref(), Some("{prod-a}"));
        assert_eq!(groups[1].sub_unit.as_deref(), Some(LINES_SUB_UNIT));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn field_name_unit_and_unknown_channels_are_reported() {
        let dir = temp_dir("extras");
        let path = dir.join("jobs").join("field1.jdp");
        let mut jdf = sample_jdf();
        // A channel that is not the rate of any product (DDI 141) and a new block type.
        jdf.extend(section_values(0, 0, &[(141, 3)]));
        jdf.extend(block(0xab, &[0, 0, 0, 0]));
        write_jdp(
            &path,
            &[
                ("job.json", sample_job(JDF_GUID, 6).into_bytes()),
                (&format!("{JDF_GUID}.jdf"), jdf),
                ("field.json", br#"{"name": "Field 1 b"}"#.to_vec()),
            ],
        );
        let g = &RavenJdp.detect(&FileIndex::build(&dir))[0];
        let unit = RavenJdp.parse(g).unwrap();
        let field_col = unit.fields.iter().position(|f| f.name == "LOTE").unwrap();
        assert!(matches!(&unit.features[0].values[field_col], FieldValue::Text(t) if t == "Field 1 b"));
        assert!(unit.warnings.iter().any(|w| w.contains("DDI 141")), "{:?}", unit.warnings);
        assert!(unit.warnings.iter().any(|w| w.contains("0xab")), "{:?}", unit.warnings);
        release_cache();
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn rate_applies_offset_scale_and_multiplier() {
        let p = Product {
            guid: "g".into(),
            name: "x".into(),
            rad_id: None,
            impl_idx: 0,
            actual_ddi: None,
            setpoint_ddi: None,
            scale: 0.01,
            offset: 100.0,
            multiplier: 2.0,
            decimals: 2,
            designator: Some("kilocount/ha".into()),
            recorded: None,
        };
        assert_eq!(p.rate(4500), (4500.0 + 100.0) * 0.01 * 2.0);
        assert_eq!(p.unit_label(), "miles sem/ha");
    }

    #[test]
    fn parses_coverage_polygons() {
        let dir = temp_dir("coverage");
        good_jdp(&dir);
        let groups = RavenJdp.detect(&FileIndex::build(&dir));
        let g = &groups[0];

        // The test coordinates fall in Buenos Aires province: the time zone
        // comes from there (-3 h), whatever the computer's is.
        let unit = RavenJdp.parse(g).unwrap();
        assert!(unit.warnings.is_empty(), "{:?}", unit.warnings);
        let names: Vec<&str> = unit.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["SECCION", "DOSIS_REAL", "DOSIS_OBJ", "VELOCIDAD", "ELEVACION", "RUMBO", "FECHA_HORA", "PRODUCTO", "UNIDAD", "LOTE"]
        );
        // 3 ticks on × 2 sections (the fourth tick, off, gives no row).
        assert_eq!(unit.features.len(), 6);

        let num = |f: &Feature, i: usize| match &f.values[i] {
            FieldValue::Number(n) => *n,
            other => panic!("expected a number: {other:?}"),
        };
        let text = |f: &Feature, i: usize| match &f.values[i] {
            FieldValue::Text(s) => s.clone(),
            other => panic!("expected text: {other:?}"),
        };
        let first = &unit.features[0];
        assert_eq!(num(first, 0), 1.0);
        assert_eq!(num(first, 1), 50.0);
        assert_eq!(num(first, 2), 80.0);
        assert_eq!(num(first, 3), 7.2); // 2 m/s
        assert_eq!(num(first, 4), 729.6562); // exact tie: round half to even
        assert_eq!(text(first, 6), "25/10/2026 20:07:13"); // 23:07:13 UTC - 3 h
        assert_eq!(text(first, 7), "Cobertura 1");
        assert_eq!(text(first, 8), "kg/ha");
        assert_eq!(text(first, 9), ""); // no field.json
        assert_eq!(num(&unit.features[1], 1), 79.65);
        // The rate carries over to the following ticks.
        assert_eq!(num(&unit.features[5], 1), 79.65);
        assert_eq!(text(&unit.features[5], 6), "25/10/2026 20:07:15");

        // Heading north; with an f32 vector it can be 0 or almost 360.
        let heading = num(first, 5);
        assert!(heading < 0.01 || heading > 359.99, "heading {heading}");

        // Polygon of section 1: closed, clockwise, left of the axis, ~1 m
        // long and 0.5 m wide, shifted 1.5 m back.
        let Geometry::Polygon { rings } = &first.geometry else { panic!("expected a polygon") };
        let ring = &rings[0];
        assert_eq!(ring.len(), 5);
        assert_eq!(ring[0], ring[4]);
        let area: f64 = (0..4).map(|i| ring[i].0 * ring[i + 1].1 - ring[i + 1].0 * ring[i].1).sum();
        assert!(area < 0.0, "the ring must be clockwise");
        let m_per_deg_lon = 111_320.0 * LAT.to_radians().cos();
        let xs: Vec<f64> = ring.iter().map(|p| (p.0 - LON) * m_per_deg_lon).collect();
        let ys: Vec<f64> = ring.iter().map(|p| (p.1 - LAT) * 110_950.0).collect();
        let (xmin, xmax) = xs.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        let (ymin, ymax) = ys.iter().fold((f64::MAX, f64::MIN), |(a, b), &y| (a.min(y), b.max(y)));
        assert!((xmin + 0.5).abs() < 0.02 && xmax.abs() < 0.02, "x {xmin}..{xmax}");
        assert!((ymin + 1.5).abs() < 0.05 && (ymax + 0.5).abs() < 0.05, "y {ymin}..{ymax}");

        // With another time zone the time changes (and here the day too).
        let utc_plus_2 = parse_unit(&g.paths[0], g.sub_unit.as_deref(), &g.unit_name, Some(2 * 3600)).unwrap();
        assert_eq!(text(&utc_plus_2.features[0], 6), "26/10/2026 01:07:13");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn parses_guide_lines() {
        let dir = temp_dir("lines");
        good_jdp(&dir);
        let groups = RavenJdp.detect(&FileIndex::build(&dir));

        let unit = RavenJdp.parse(&groups[1]).unwrap();
        assert_eq!(unit.features.len(), 1);
        let Geometry::Polyline { parts } = &unit.features[0].geometry else { panic!("expected a line") };
        assert_eq!(parts[0].len(), 2);
        assert!((parts[0][0].0 - LON).abs() < 1e-9 && (parts[0][0].1 - LAT).abs() < 1e-9);
        match unit.features[0].values[0] {
            FieldValue::Number(n) => assert_eq!(n, 8.4005),
            ref other => panic!("ANCHO should be numeric: {other:?}"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn warns_when_rows_do_not_match_recorded_polygons() {
        let dir = temp_dir("mismatch");
        let path = dir.join("jobs").join("field1.jdp");
        write_jdp(
            &path,
            &[
                ("job.json", sample_job(JDF_GUID, 9).into_bytes()),
                (&format!("{JDF_GUID}.jdf"), sample_jdf()),
            ],
        );
        let groups = RavenJdp.detect(&FileIndex::build(&dir));
        let unit = RavenJdp.parse(&groups[0]).unwrap();
        assert_eq!(unit.warnings.len(), 1);
        assert!(unit.warnings[0].contains("6 polygons were rebuilt and the console recorded 9"));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn jdp_without_coverage_blob_is_listed_and_explained() {
        let dir = temp_dir("noblob");
        let path = dir.join("jobs").join("Field 1.jdp");
        write_jdp(&path, &[("job.json", sample_job(JDF_GUID, 2_283_548).into_bytes())]);

        // It shows up in the list (a single group) so the user sees the reason.
        let groups = RavenJdp.detect(&FileIndex::build(&dir));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].sub_unit, None);

        let err = RavenJdp.parse(&groups[0]).unwrap_err();
        assert!(err.starts_with("the .jdp doesn't contain the job data"), "{err}");
        assert!(err.contains("The console recorded 2,283,548 polygons in 1 sessions"), "{err}");
        assert!(err.contains("What to do: Export the job again"), "{err}");
        assert!(err.contains("it should be around 23 MB"), "{err}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn broken_files_give_explained_errors() {
        let dir = temp_dir("broken");

        let not_zip = dir.join("renamed.jdp");
        std::fs::write(&not_zip, b"this is not a zip, it is a renamed txt").unwrap();
        assert!(error_of(&not_zip).starts_with("it is not a valid .jdp file (it is not a zip)."));

        let good = std::fs::read(good_jdp(&dir)).unwrap();
        let cut = dir.join("cut.jdp");
        std::fs::write(&cut, &good[..good.len() / 2]).unwrap();
        assert!(error_of(&cut).contains("the zip is truncated"), "{}", error_of(&cut));

        let no_job = dir.join("no_job.jdp");
        write_jdp(&no_job, &[("other.json", b"{}".to_vec())]);
        assert!(error_of(&no_job).starts_with("it has no job.json"));

        let other_jdf = dir.join("other_jdf.jdp");
        write_jdp(
            &other_jdf,
            &[("job.json", sample_job(JDF_GUID, 6).into_bytes()), ("{other}.jdf", sample_jdf())],
        );
        assert!(error_of(&other_jdf).contains("doesn't belong to this job"));

        let mut jdf = sample_jdf();
        jdf.truncate(jdf.len() - 3);
        let truncated = dir.join("jdf_cut.jdp");
        write_jdp(
            &truncated,
            &[("job.json", sample_job(JDF_GUID, 6).into_bytes()), (&format!("{JDF_GUID}.jdf"), jdf)],
        );
        assert!(error_of(&truncated).contains("the block sequence breaks"), "{}", error_of(&truncated));

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn crc_mismatch_is_reported() {
        let dir = temp_dir("crc");
        let path = dir.join("jobs").join("field1.jdp");
        // Stored (uncompressed), so a data byte can be altered without
        // breaking the deflate stream.
        let mut zip = zip::ZipWriter::new(File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        zip.start_file("job.json", options).unwrap();
        zip.write_all(sample_job(JDF_GUID, 6).as_bytes()).unwrap();
        zip.finish().unwrap();

        let mut bytes = std::fs::read(&path).unwrap();
        let at = bytes.windows(9).position(|w| w == b"radFileId").unwrap();
        bytes[at] = b'R';
        std::fs::write(&path, &bytes).unwrap();

        assert!(error_of(&path).contains("fails the integrity check (CRC)"), "{}", error_of(&path));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn helpers() {
        assert_eq!(round_half_even(729.65625, 4), 729.6562);
        assert_eq!(round_half_even(0.125, 2), 0.12);
        assert_eq!(round_half_even(0.375, 2), 0.38);
        assert_eq!(round_half_even(2.5, 0), 2.0);
        assert_eq!(round_half_even(-2.5, 0), -2.0);
        assert_eq!(round_half_even(1.23456, 3), 1.235);
        assert!(round_half_even(f64::NAN, 2).is_nan());

        assert_eq!(fmt_int(2_283_548.0), "2,283,548");
        assert_eq!(fmt_int(999.0), "999");
        assert_eq!(fmt_size(22_835_480.0), "23 MB");
        assert_eq!(fmt_size(3_441_189.0), "3.4 MB");
        assert_eq!(fmt_size(3_000_000.0), "3 MB");
        assert_eq!(fmt_size(6_400.0), "6 KB");
        assert_eq!(fmt_size(200.0), "1 KB");

        assert_eq!(format_date_time(0.0), "01/01/1970 00:00:00");
        assert_eq!(format_date_time(1_792_969_633.9), "25/10/2026 23:07:13");

        assert_eq!(js_hypot(&[3.0, 4.0]), 5.0);
        assert_eq!(js_hypot(&[0.0, 0.0, 0.0]), 0.0);
    }
}
