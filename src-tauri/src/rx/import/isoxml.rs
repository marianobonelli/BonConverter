//! Reader for the ISOXML prescription (ISO 11783-10), the inverse of
//! [`crate::rx::native::isoxml`]: the `TASKDATA` folder with `TASKDATA.XML`
//! and, for grids, the `GRDnnnnn.BIN` binaries next to it.
//!
//! You can pick `TASKDATA.XML` (or any task `.xml`), the `TASKDATA` folder, a
//! folder containing it, or a `.zip` with a `TASKDATA.XML` at any depth (if
//! there are several, the shallowest). File names are matched
//! case-insensitively.
//!
//! What is read from the first task (`TSK`) with a prescription (if there
//! are several, a warning is given):
//! - `GRD` type 1: one byte per cell with the `TZN` code; the rates are that
//!   zone's `PDV`s.
//! - `GRD` type 2: per cell, one little-endian 32-bit integer for each `PDV`
//!   of the zone named by `GRD J` (if missing, `TSK H`), in that order; the
//!   value is the rate in the unit of that `PDV`'s DDI.
//! - The grid is in degrees: `A` latitude of the south edge, `B` longitude of
//!   the west edge, `C`/`D` cell height/width, `E` columns, `F` rows; cells
//!   go row by row from the southern one and from west to east (what our
//!   writer and the SMS ISOv4Plugin write).
//! - Vector: each `TZN` with `PLN` (`LSG` rings, type 1 outer and 2 hole,
//!   `PNT C` = latitude, `D` = longitude) is a zone with its `PDV`s.
//! - Products: `PDV C` → `PDT B`. One output product per product and rate
//!   kind (volume, mass, count or seed spacing).
//! - `XFR`: parts of the XML stored in separate files (`TSK00001.XML` with an
//!   `XFC` root) are read as if they were in the main one.
//! - Name: the task's (`TSK B`), otherwise the field's (`PFD C`), otherwise
//!   the folder's or file's.
//!
//! Units (ISO 11783-11): the per-area rate DDIs "setpoint", "default" and
//! "actual" of each family are used (if a zone carries more than one for the
//! same product, setpoint wins, then default):
//! - volume 0x0001/0x0003/0x0002, 0.01 mm³/m² → l/ha (÷ 10 000);
//! - mass 0x0006/0x0008/0x0007, mg/m² → kg/ha (÷ 100);
//! - count 0x000B/0x000D/0x000C, 0.001 seeds/m² → sem/ha (× 10);
//! - seed spacing 0x0010/0x0012/0x0011, mm → sem/m (1000 ÷ mm).
//!
//! The minimums and maximums of those families are ignored; any other DDI
//! gives a warning.
//!
//! Cells without a rate: the standard has no "no data" value in the grid.
//! Our writer puts 0 (type 2) or a zone at 0 (type 1) outside the field, and
//! SMS repeats the last value written. So, if the field (`PFD`) carries its
//! boundary (`PLN` type 1), every cell whose center falls outside the
//! boundary is left outside, and inside it rates are kept even if they are 0.
//! Without a boundary, every cell with all rates at 0 is left outside. Cells
//! with the code of the "out of field" (`TSK J`) or "lost GPS" (`TSK I`) zone
//! are also left outside.
//!
//! What is lost (with a warning): the "lost GPS", "out of field" and
//! "default" rates of a vector map (what the zones do not cover); the other
//! tasks in the file; DDIs that are not per-area rates. In grids the edges
//! are stair-stepped (whole cells). Products with no rate above 0 are not
//! included: our writer puts 0 where there was no rate, so a 0 read back may
//! have been "no rate".

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use roxmltree::{Document, Node, ParsingOptions};

use super::raster::{self, RateGrid};
use super::{build_map, ImportProduct, ImportZone};
use crate::rx::geom::{self, Polygon, Ring};
use crate::rx::read::RxMap;

/// Meters per degree of latitude (to state the cell size in meters).
const M_PER_DEG: f64 = 6_378_137.0 * std::f64::consts::PI / 180.0;
/// Cell cap for a grid: more than this is not a real prescription.
const MAX_CELLS: usize = 20_000_000;

pub fn read(path: &Path) -> Result<RxMap, String> {
    let mut warnings = Vec::new();
    let (mut src, main) = Source::open(path, &mut warnings)?;

    // The main XML and the external files it names (XFR).
    let mut texts = vec![("TASKDATA.XML".to_string(), decode(&main))];
    let external: Vec<String> = {
        let doc = parse(&texts[0].1).map_err(|e| format!("the TASKDATA.XML is damaged: {e}"))?;
        let root = doc.root_element();
        if !root.tag_name().name().eq_ignore_ascii_case("ISO11783_TaskData") {
            return Err("the XML is not an ISOXML TASKDATA (ISO 11783-10).".into());
        }
        children(root, "XFR").filter_map(|x| x.attribute("A")).map(|a| a.trim().to_string()).collect()
    };
    for name in external.iter().filter(|n| !n.is_empty()) {
        let file = if name.contains('.') { name.clone() } else { format!("{name}.XML") };
        match src.read(&file) {
            Some(b) => texts.push((file, decode(&b))),
            None => warnings.push(format!("The file {file} named in TASKDATA.XML is missing: its contents were not read.")),
        }
    }
    let mut docs = Vec::with_capacity(texts.len());
    for (file, text) in &texts {
        match parse(text) {
            Ok(d) => docs.push(d),
            Err(e) => warnings.push(format!("The file {file} is damaged and was not read: {e}")),
        }
    }
    let top: Vec<Node> = docs.iter().flat_map(|d| d.root_element().children().filter(Node::is_element)).collect();
    let of = |tag: &'static str| top.iter().copied().filter(move |n| n.tag_name().name() == tag);

    // The task with a prescription: with a grid or with zones with polygons.
    let tsks: Vec<Node> = of("TSK").collect();
    let with_rx: Vec<Node> = tsks
        .iter()
        .copied()
        .filter(|t| children(*t, "GRD").next().is_some() || children(*t, "TZN").any(|z| children(z, "PLN").next().is_some()))
        .collect();
    let Some(&tsk) = with_rx.first() else {
        if tsks.iter().any(|t| children(*t, "TLG").next().is_some()) {
            return Err("the TASKDATA carries logged work (what was applied), not a prescription: no task has a grid or rate zones.".into());
        }
        return Err("the TASKDATA has no prescription (tasks with a grid or rate zones).".into());
    };

    let pfd = match tsk.attribute("E").map(str::trim) {
        Some(id) => of("PFD").find(|p| p.attribute("A").map(str::trim) == Some(id)),
        None => None,
    }
    .or_else(|| {
        let all: Vec<Node> = of("PFD").collect();
        if all.len() == 1 {
            Some(all[0])
        } else {
            None
        }
    });
    let text_attr = |n: Option<Node>, a: &str| n.and_then(|n| n.attribute(a)).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let name = text_attr(Some(tsk), "B").or_else(|| text_attr(pfd, "C")).unwrap_or_else(|| fallback_name(path));
    if with_rx.len() > 1 {
        warnings.push(format!("The TASKDATA has {} prescriptions: the first one (\"{name}\") was read.", with_rx.len()));
    }

    let code = |n: Node, a: &str| n.attribute(a).and_then(|v| v.trim().parse::<u32>().ok());
    let default_code = code(tsk, "H");
    let lost_code = code(tsk, "I");
    let out_code = code(tsk, "J");
    let tzns: Vec<Node> = children(tsk, "TZN").collect();
    let tzn_of = |c: Option<u32>| c.and_then(|c| tzns.iter().copied().find(|t| code(*t, "A") == Some(c)));

    let mut ctx = Ctx::default();
    let pdt_name: HashMap<&str, &str> =
        of("PDT").filter_map(|p| Some((p.attribute("A")?.trim(), p.attribute("B").unwrap_or("").trim()))).collect();

    let grds: Vec<Node> = children(tsk, "GRD").collect();
    let (products_all, zones, layout_code): (Vec<(String, Kind)>, Vec<ImportZone>, Option<u32>) = if let Some(&grd) = grds.first() {
        if grds.len() > 1 {
            warnings.push(format!("The task has {} grids: the first one was read.", grds.len()));
        }
        // Field boundary, to know which cells are outside.
        let boundary: Vec<Vec<Ring>> = pfd.map(|p| children(p, "PLN").filter(|l| l.attribute("A").map(str::trim) == Some("1")).map(pln_rings).collect()).unwrap_or_default();
        let mut g = read_grid(grd, &tzns, &mut src, &mut ctx, default_code, [lost_code, out_code], &mut warnings)?;
        let gtype = grd.attribute("I").map(str::trim).unwrap_or("1").to_string();
        clear_outside(&mut g, &boundary, &mut warnings);
        // Only the products with some rate.
        let used = used_products(g.products, g.rates.chunks(g.products.max(1)));
        let keys: Vec<(String, Kind)> = ctx.keys.iter().zip(&used).filter(|(_, u)| **u).map(|(k, _)| k.clone()).collect();
        if !keys.is_empty() && keys.len() < g.products {
            g.rates = g.rates.chunks(g.products).flat_map(|c| c.iter().zip(&used).filter(|(_, u)| **u).map(|(r, _)| *r)).collect();
            g.products = keys.len();
        }
        warnings.push(format!(
            "The prescription is a grid (type {gtype}, cells of about {:.0} m): zone edges are stair-stepped.",
            (g.cell_lat * M_PER_DEG).min(g.cell_lon * M_PER_DEG * g.south.to_radians().cos())
        ));
        let zones = if keys.is_empty() { Vec::new() } else { raster::zones(&g) };
        let layout = if gtype == "2" { code(grd, "J").or(default_code) } else { None };
        (keys, zones, layout)
    } else {
        let mut zones: Vec<ImportZone> = Vec::new();
        for t in tzns.iter().copied().filter(|t| children(*t, "PLN").next().is_some()) {
            let rates = ctx.rates(t);
            let polygons: Vec<Polygon> = children(t, "PLN").flat_map(|p| geom::rings_to_polygons(pln_rings(p))).collect();
            zones.push(ImportZone { polygons, rates });
        }
        let n = ctx.keys.len();
        for z in zones.iter_mut() {
            z.rates.resize(n, None);
        }
        let used = used_products(n, zones.iter().map(|z| z.rates.as_slice()));
        let keys: Vec<(String, Kind)> = ctx.keys.iter().zip(&used).filter(|(_, u)| **u).map(|(k, _)| k.clone()).collect();
        for z in zones.iter_mut() {
            z.rates = z.rates.iter().zip(&used).filter(|(_, u)| **u).map(|(r, _)| *r).collect();
        }
        if let Some(t) = tzn_of(default_code).filter(|t| has_rate(*t) && children(*t, "PLN").next().is_none()) {
            warnings.push(format!(
                "The default rate (zone {}, for what the zones do not cover) is not read: the map has no rate there.",
                code(t, "A").unwrap_or(0)
            ));
        }
        (keys, zones, None)
    };

    // Special rates that have no place in the read map.
    if let Some(t) = tzn_of(lost_code).filter(|t| has_rate(*t) && code(*t, "A") != layout_code) {
        warnings.push(format!("The rate for when the GPS is lost (zone {}) is not read.", code(t, "A").unwrap_or(0)));
    }
    if let Some(t) = tzn_of(out_code).filter(|t| has_rate(*t) && code(*t, "A") != layout_code) {
        warnings.push(format!("The rate outside the field (zone {}) is not read.", code(t, "A").unwrap_or(0)));
    }
    if !ctx.unknown.is_empty() {
        let list: Vec<String> = ctx.unknown.iter().map(|d| format!("0x{d:04X}")).collect();
        warnings.push(format!("Rates with unknown DDIs ({}): they were not read.", list.join(", ")));
    }
    if ctx.limits {
        warnings.push("The minimum and maximum rates in the file are not read (only the rate).".into());
    }
    if ctx.bad > 0 {
        warnings.push(format!("{} rates with a value or DDI that cannot be understood: they were not read.", ctx.bad));
    }

    if products_all.is_empty() {
        return Err("the prescription has no readable rate (all at 0 or with unknown DDIs).".into());
    }
    if zones.iter().all(|z| z.polygons.is_empty()) {
        return Err("the prescription has no zones with rates.".into());
    }
    let products: Vec<ImportProduct> = products_all
        .iter()
        .map(|(pdt, kind)| ImportProduct {
            name: pdt_name.get(pdt.as_str()).copied().unwrap_or("").to_string(),
            unit: kind.unit().to_string(),
        })
        .collect();
    Ok(build_map(name, &products, zones, warnings))
}

// ---------------------------------------------------------------------
// File source: folder or .zip
// ---------------------------------------------------------------------

enum Source {
    /// Folder holding the TASKDATA.XML.
    Dir(PathBuf),
    /// `.zip`, with the folder (inside the zip, with `/`) of the TASKDATA.XML.
    Zip { zip: zip::ZipArchive<std::io::BufReader<std::fs::File>>, names: Vec<(usize, String)>, dir: String },
}

impl Source {
    /// Opens the chosen path and also returns the bytes of the TASKDATA.XML.
    fn open(path: &Path, warnings: &mut Vec<String>) -> Result<(Source, Vec<u8>), String> {
        if path.is_dir() {
            let dir = if find_file(path, "TASKDATA.XML").is_some() {
                path.to_path_buf()
            } else {
                find_dir(path, "TASKDATA")
                    .filter(|d| find_file(d, "TASKDATA.XML").is_some())
                    .ok_or("the folder has no TASKDATA.XML (nor a TASKDATA folder containing one).")?
            };
            let file = find_file(&dir, "TASKDATA.XML").ok_or("cannot find the TASKDATA.XML.")?;
            let bytes = std::fs::read(&file).map_err(|e| format!("cannot read the TASKDATA.XML: {e}"))?;
            return Ok((Source::Dir(dir), bytes));
        }
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if ext != "zip" {
            let bytes = std::fs::read(path).map_err(|e| format!("cannot read the file: {e}"))?;
            let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
            return Ok((Source::Dir(dir), bytes));
        }

        let file = std::fs::File::open(path).map_err(|e| format!("cannot open the .zip: {e}"))?;
        let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
            .map_err(|_| "the .zip is damaged or is not a .zip.".to_string())?;
        let names: Vec<(usize, String)> = (0..zip.len())
            .filter_map(|i| zip.name_for_index(i)?.ok().map(|n| (i, n.replace('\\', "/"))))
            .collect();
        let mut xmls: Vec<&(usize, String)> = names.iter().filter(|(_, n)| split(n).1.eq_ignore_ascii_case("TASKDATA.XML")).collect();
        xmls.sort_by_key(|(i, n)| (n.matches('/').count(), *i));
        let &&(index, ref name) = xmls.first().ok_or("the .zip has no TASKDATA.XML.")?;
        if xmls.len() > 1 {
            warnings.push(format!("The .zip has {} TASKDATA.XML files: {name} was read.", xmls.len()));
        }
        let dir = split(name).0.to_string();
        let bytes = read_entry(&mut zip, index).ok_or_else(|| format!("cannot extract {name} from the .zip."))?;
        Ok((Source::Zip { zip, names, dir }, bytes))
    }

    /// A file next to the TASKDATA.XML (case-insensitive).
    fn read(&mut self, file: &str) -> Option<Vec<u8>> {
        match self {
            Source::Dir(dir) => std::fs::read(find_file(dir, file)?).ok(),
            Source::Zip { zip, names, dir } => {
                let (index, _) = names.iter().find(|(_, n)| {
                    let (d, f) = split(n);
                    d.eq_ignore_ascii_case(dir) && f.eq_ignore_ascii_case(file)
                })?;
                read_entry(zip, *index)
            }
        }
    }
}

fn read_entry(zip: &mut zip::ZipArchive<std::io::BufReader<std::fs::File>>, index: usize) -> Option<Vec<u8>> {
    let mut f = zip.by_index(index).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    Some(buf)
}

/// Folder and name of a zip path (`a/b/C.XML` → `a/b`, `C.XML`).
fn split(name: &str) -> (&str, &str) {
    match name.rfind('/') {
        Some(i) => (&name[..i], &name[i + 1..]),
        None => ("", name),
    }
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.is_file() && p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name)))
}

fn find_dir(dir: &Path, name: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.is_dir() && p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(name)))
}

/// Name when the XML has none: the chosen folder or file, skipping those
/// named `TASKDATA`.
fn fallback_name(path: &Path) -> String {
    path.components()
        .rev()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .map(|s| {
            let l = s.to_ascii_lowercase();
            if l.ends_with(".xml") || l.ends_with(".zip") {
                s[..s.len() - 4].to_string()
            } else {
                s
            }
        })
        .find(|s| !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("taskdata"))
        .unwrap_or_else(|| "TASKDATA".into())
}

/// XML text: UTF-8 (with or without BOM), UTF-16 with BOM or, if it is not
/// valid UTF-8, Latin-1 (some programs write ISO-8859-1).
fn decode(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        let u: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&u);
    }
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        let u: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        return String::from_utf16_lossy(&u);
    }
    let b = b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b);
    match std::str::from_utf8(b) {
        Ok(s) => s.to_string(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

fn parse(text: &str) -> Result<Document<'_>, roxmltree::Error> {
    Document::parse_with_options(text, ParsingOptions { allow_dtd: true, ..ParsingOptions::default() })
}

fn children<'a, 'i>(n: Node<'a, 'i>, tag: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(move |c| c.is_element() && c.tag_name().name() == tag)
}

fn attr_f64(n: Node, a: &str) -> Option<f64> {
    n.attribute(a)?.trim().parse::<f64>().ok().filter(|v| v.is_finite())
}

// ---------------------------------------------------------------------
// Rates: DDIs, products and units
// ---------------------------------------------------------------------

/// Per-area rate kind (DDI family).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Volume,
    Mass,
    Count,
    Spacing,
}

impl Kind {
    fn unit(self) -> &'static str {
        match self {
            Kind::Volume => "l/ha",
            Kind::Mass => "kg/ha",
            Kind::Count => "sem/ha",
            Kind::Spacing => "sem/m",
        }
    }

    /// From the DDI integer to the unit of [`Kind::unit`].
    fn convert(self, raw: f64) -> f64 {
        let v = match self {
            // 0.01 mm³/m²: 1 l/ha = 10 000.
            Kind::Volume => raw / 10_000.0,
            // mg/m²: 1 kg/ha = 100.
            Kind::Mass => raw / 100.0,
            // 0.001 seeds/m² = 10 seeds/ha.
            Kind::Count => raw * 10.0,
            // mm between seeds → seeds per meter.
            Kind::Spacing if raw > 0.0 => 1000.0 / raw,
            Kind::Spacing => 0.0,
        };
        (v * 1e6).round() / 1e6
    }
}

enum Class {
    /// Rate, with its priority (0 setpoint, 1 default, 2 actual).
    Rate(Kind, u8),
    /// Minimum or maximum of a rate family.
    Limit,
    Unknown,
}

fn classify(ddi: u16) -> Class {
    use Kind::*;
    match ddi {
        0x0001 => Class::Rate(Volume, 0),
        0x0003 => Class::Rate(Volume, 1),
        0x0002 => Class::Rate(Volume, 2),
        0x0006 => Class::Rate(Mass, 0),
        0x0008 => Class::Rate(Mass, 1),
        0x0007 => Class::Rate(Mass, 2),
        0x000B => Class::Rate(Count, 0),
        0x000D => Class::Rate(Count, 1),
        0x000C => Class::Rate(Count, 2),
        0x0010 => Class::Rate(Spacing, 0),
        0x0012 => Class::Rate(Spacing, 1),
        0x0011 => Class::Rate(Spacing, 2),
        0x0004 | 0x0005 | 0x0009 | 0x000A | 0x000E | 0x000F | 0x0013 | 0x0014 => Class::Limit,
        _ => Class::Unknown,
    }
}

fn pdv_ddi(pdv: Node) -> Option<u16> {
    u16::from_str_radix(pdv.attribute("A")?.trim(), 16).ok()
}

fn pdv_value(pdv: Node) -> Option<f64> {
    attr_f64(pdv, "B")
}

/// Does the zone carry any non-zero rate? (without registering products)
fn has_rate(tzn: Node) -> bool {
    children(tzn, "PDV").any(|p| {
        matches!(pdv_ddi(p).map(classify), Some(Class::Rate(..))) && pdv_value(p).is_some_and(|v| v != 0.0)
    })
}

/// Products as they appear (`PDT` reference + rate kind) and what could
/// not be read.
#[derive(Default)]
struct Ctx {
    keys: Vec<(String, Kind)>,
    unknown: BTreeSet<u16>,
    limits: bool,
    bad: usize,
}

impl Ctx {
    fn product(&mut self, pdt: &str, kind: Kind) -> usize {
        match self.keys.iter().position(|(p, k)| p == pdt && *k == kind) {
            Some(i) => i,
            None => {
                self.keys.push((pdt.to_string(), kind));
                self.keys.len() - 1
            }
        }
    }

    /// Product, priority and kind of a `PDV` (or `None` if it is not a rate).
    fn column(&mut self, pdv: Node) -> Option<(usize, u8, Kind)> {
        let Some(ddi) = pdv_ddi(pdv) else {
            self.bad += 1;
            return None;
        };
        match classify(ddi) {
            Class::Rate(kind, prio) => Some((self.product(pdv.attribute("C").unwrap_or("").trim(), kind), prio, kind)),
            Class::Limit => {
                self.limits = true;
                None
            }
            Class::Unknown => {
                self.unknown.insert(ddi);
                None
            }
        }
    }

    /// A zone's rates, per product (the vector may end up shorter than the
    /// final product count).
    fn rates(&mut self, tzn: Node) -> Vec<Option<f64>> {
        let mut best: Vec<Option<(u8, f64)>> = Vec::new();
        for pdv in children(tzn, "PDV") {
            let Some((slot, prio, kind)) = self.column(pdv) else { continue };
            let Some(raw) = pdv_value(pdv) else {
                self.bad += 1;
                continue;
            };
            if best.len() <= slot {
                best.resize(slot + 1, None);
            }
            if best[slot].is_none_or(|(p, _)| prio < p) {
                best[slot] = Some((prio, kind.convert(raw)));
            }
        }
        best.into_iter().map(|b| b.map(|(_, v)| v)).collect()
    }
}

/// Which products have some rate above 0.
fn used_products<'a>(n: usize, rows: impl Iterator<Item = &'a [Option<f64>]>) -> Vec<bool> {
    let mut used = vec![false; n];
    for r in rows {
        for (u, v) in used.iter_mut().zip(r) {
            if v.is_some_and(|v| v > 0.0) {
                *u = true;
            }
        }
    }
    used
}

// ---------------------------------------------------------------------
// Polygons
// ---------------------------------------------------------------------

/// Rings (outer and holes, closed) of a `PLN`. `LSG`s of other types
/// (guidance lines, etc.) are skipped.
fn pln_rings(pln: Node) -> Vec<Ring> {
    children(pln, "LSG")
        .filter(|l| matches!(l.attribute("A").map(str::trim), None | Some("1") | Some("2")))
        .map(|l| {
            let ring: Ring = children(l, "PNT").filter_map(|p| Some((attr_f64(p, "D")?, attr_f64(p, "C")?))).collect();
            geom::closed(&ring)
        })
        .filter(|r| r.len() >= 4)
        .collect()
}

// ---------------------------------------------------------------------
// Grid
// ---------------------------------------------------------------------

/// Reads the `GRD` and its binary as a rate grid (every product that
/// appears; cells without a known zone are `None`).
fn read_grid(
    grd: Node,
    tzns: &[Node],
    src: &mut Source,
    ctx: &mut Ctx,
    default_code: Option<u32>,
    special: [Option<u32>; 2],
    warnings: &mut Vec<String>,
) -> Result<RateGrid, String> {
    let dims = (attr_f64(grd, "A"), attr_f64(grd, "B"), attr_f64(grd, "C"), attr_f64(grd, "D"));
    let size = (
        grd.attribute("E").and_then(|v| v.trim().parse::<usize>().ok()),
        grd.attribute("F").and_then(|v| v.trim().parse::<usize>().ok()),
    );
    let ((Some(south), Some(west), Some(cell_lat), Some(cell_lon)), (Some(width), Some(height))) = (dims, size) else {
        return Err("the grid (GRD) does not properly state the origin, the cell size or the row and column counts.".into());
    };
    if cell_lat <= 0.0 || cell_lon <= 0.0 || width == 0 || height == 0 {
        return Err("the grid (GRD) has zero-size cells or no rows or columns.".into());
    }
    let cells = width.checked_mul(height).filter(|c| *c <= MAX_CELLS).ok_or("the grid (GRD) has too many cells.")?;

    let file = grd.attribute("G").map(str::trim).filter(|s| !s.is_empty()).ok_or("the grid (GRD) does not name its .BIN file.")?;
    let bin_name = if file.contains('.') { file.to_string() } else { format!("{file}.BIN") };
    let bin = src.read(&bin_name).ok_or_else(|| format!("the grid file {bin_name} is missing next to TASKDATA.XML."))?;

    let code = |n: Node| n.attribute("A").and_then(|v| v.trim().parse::<u32>().ok());
    let mut rates: Vec<Option<f64>> = Vec::new();
    let products;
    match grd.attribute("I").map(str::trim).unwrap_or("1") {
        "1" => {
            // One byte per cell = zone code.
            if bin.len() < cells {
                return Err(format!("the grid is {} bytes and should be {cells} (one byte per cell).", bin.len()));
            }
            let mut present = [false; 256];
            for &b in &bin[..cells] {
                present[b as usize] = true;
            }
            let mut by_code: HashMap<u8, Vec<Option<f64>>> = HashMap::new();
            for t in tzns {
                let Some(c) = code(*t).filter(|c| *c < 256 && present[*c as usize] && !special.contains(&Some(*c))) else { continue };
                // If two zones have the same code, the first one counts.
                by_code.entry(c as u8).or_insert_with(|| ctx.rates(*t));
            }
            products = ctx.keys.len();
            rates.reserve(cells * products);
            let mut missing = 0usize;
            for &b in &bin[..cells] {
                match by_code.get(&b) {
                    Some(r) => rates.extend((0..products).map(|p| r.get(p).copied().flatten())),
                    None => {
                        if b != 0 && !special.contains(&Some(b as u32)) {
                            missing += 1;
                        }
                        rates.extend(std::iter::repeat_n(None, products));
                    }
                }
            }
            if missing > 0 {
                warnings.push(format!("{missing} grid cell(s) have a zone code that is not in the task: they are left without a rate."));
            }
        }
        "2" => {
            // One i32 per cell and per PDV of the zone describing the grid.
            let layout_code = code_attr(grd, "J").or(default_code);
            let layout = layout_code
                .and_then(|c| tzns.iter().copied().find(|t| code(*t) == Some(c)))
                .or_else(|| if tzns.len() == 1 { Some(tzns[0]) } else { None })
                .ok_or("the type 2 grid does not say which rates each cell carries (the zone of the GRD's J attribute is missing).")?;
            let columns: Vec<Option<(usize, u8, Kind)>> = children(layout, "PDV").map(|p| ctx.column(p)).collect();
            let k = columns.len();
            if k == 0 {
                return Err("the zone describing the type 2 grid has no rates (PDV).".into());
            }
            let need = cells * k * 4;
            if bin.len() < need {
                return Err(format!(
                    "the type 2 grid is {} bytes and should be {need} ({width} × {height} cells × {k} rates × 4 bytes).",
                    bin.len()
                ));
            }
            if bin.len() > need {
                warnings.push(format!("The grid has {} extra bytes at the end: they were ignored.", bin.len() - need));
            }
            products = ctx.keys.len();
            rates.reserve(cells * products);
            let mut best: Vec<Option<(u8, f64)>> = vec![None; products];
            for i in 0..cells {
                best.fill(None);
                for (j, col) in columns.iter().enumerate() {
                    let Some((slot, prio, kind)) = *col else { continue };
                    let o = (i * k + j) * 4;
                    let raw = i32::from_le_bytes([bin[o], bin[o + 1], bin[o + 2], bin[o + 3]]) as f64;
                    if best[slot].is_none_or(|(p, _)| prio < p) {
                        best[slot] = Some((prio, kind.convert(raw)));
                    }
                }
                rates.extend(best.iter().map(|b| b.map(|(_, v)| v)));
            }
        }
        other => return Err(format!("unknown grid type: \"{other}\" (it must be 1 or 2).")),
    }
    Ok(RateGrid { west, south, cell_lon, cell_lat, width, height, products, rates })
}

fn code_attr(n: Node, a: &str) -> Option<u32> {
    n.attribute(a).and_then(|v| v.trim().parse::<u32>().ok())
}

/// Leaves out the cells not in the field: with a boundary, those whose
/// center is outside it; without one (or if the boundary touches no cell
/// with a rate), those with every rate at 0.
fn clear_outside(g: &mut RateGrid, boundary: &[Vec<Ring>], warnings: &mut Vec<String>) {
    let n = g.products.max(1);
    let mask = if boundary.iter().any(|r| !r.is_empty()) { Some(inside_mask(boundary, g)) } else { None };
    let mask = mask.filter(|m| {
        let ok = g.rates.chunks(n).zip(m).any(|(c, inside)| *inside && c.iter().any(|v| v.is_some_and(|v| v != 0.0)));
        if !ok {
            warnings.push("The field boundary does not match the grid: cells at 0 were taken as outside.".into());
        }
        ok
    });
    for (i, cell) in g.rates.chunks_mut(n).enumerate() {
        let outside = match &mask {
            Some(m) => !m[i],
            None => cell.iter().all(|v| v.is_none_or(|v| v == 0.0)),
        };
        if outside {
            cell.fill(None);
        }
    }
}

/// Cells whose center falls inside one of the boundary polygons (each with
/// its holes, even-odd rule), by row scanning.
fn inside_mask(boundary: &[Vec<Ring>], g: &RateGrid) -> Vec<bool> {
    let mut mask = vec![false; g.width * g.height];
    let mut xs: Vec<f64> = Vec::new();
    for rings in boundary {
        let edges: Vec<((f64, f64), (f64, f64))> = rings.iter().flat_map(|r| r.windows(2).map(|w| (w[0], w[1]))).collect();
        for row in 0..g.height {
            let y = g.south + (row as f64 + 0.5) * g.cell_lat;
            xs.clear();
            for &((x1, y1), (x2, y2)) in &edges {
                if (y1 > y) != (y2 > y) {
                    xs.push(x1 + (y - y1) * (x2 - x1) / (y2 - y1));
                }
            }
            xs.sort_by(f64::total_cmp);
            for &[a, b] in xs.as_chunks::<2>().0 {
                // Columns with center x = west + (c + ½)·cell_lon in [a, b).
                let c0 = ((a - g.west) / g.cell_lon - 0.5).ceil().max(0.0) as usize;
                let c1 = ((b - g.west) / g.cell_lon - 0.5).ceil().max(0.0) as usize;
                for m in mask[row * g.width..(row + 1) * g.width].iter_mut().take(c1).skip(c0) {
                    *m = true;
                }
            }
        }
    }
    mask
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::rx::native::api::{NativeKind, NativeOutput, NativeProduct, NativeRx, NativeZone};
    use crate::rx::native::isoxml as writer;
    use crate::rx::read::Attr;

    fn tmp(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("bonconverter-isoxml-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn save(out: &NativeOutput, dir: &Path) {
        for f in &out.files {
            let p = dir.join(&f.rel_path);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, &f.bytes).unwrap();
        }
    }

    fn params(p: &[(&str, &str)]) -> BTreeMap<String, String> {
        let mut m: BTreeMap<String, String> = writer::PARAMS.iter().map(|p| (p.id.to_string(), p.default.to_string())).collect();
        for (k, v) in p {
            m.insert(k.to_string(), v.to_string());
        }
        m
    }

    fn square(x0: f64, y0: f64, side: f64) -> Ring {
        vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side), (x0, y0)]
    }

    /// Three zones: a square with a hole, the island filling the hole and
    /// another square to the east without fertilizer. The third product has
    /// no rate in any zone.
    fn fixture() -> (Vec<NativeProduct>, Vec<NativeZone>) {
        let s = 0.002;
        let (x, y) = (-58.0, -38.0);
        let products = vec![
            NativeProduct { name: "Corn hybrid 1".into(), unit: "sem/ha".into(), kind: NativeKind::Seed },
            NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
            NativeProduct { name: "Herbicide".into(), unit: "l/ha".into(), kind: NativeKind::Other },
        ];
        let zones = vec![
            NativeZone {
                polygons: vec![Polygon { outer: square(x, y, s), holes: vec![square(x + 0.0005, y + 0.0005, 0.001)] }],
                rates: vec![Some(60000.0), Some(120.0), None],
            },
            NativeZone {
                polygons: vec![Polygon { outer: square(x + 0.0005, y + 0.0005, 0.001), holes: vec![] }],
                rates: vec![Some(80000.0), Some(150.0), None],
            },
            NativeZone {
                polygons: vec![Polygon { outer: square(x + s, y, s), holes: vec![] }],
                rates: vec![Some(70000.0), None, None],
            },
        ];
        (products, zones)
    }

    /// One point inside each fixture zone.
    const POINTS: [(f64, f64); 3] = [(-57.99975, -37.999), (-57.999, -37.999), (-57.997, -37.999)];

    fn n_products(map: &RxMap) -> usize {
        map.columns.iter().filter(|c| c.starts_with("Dosis Prescrita")).count()
    }

    /// Rates of the read map at a point.
    fn rates_at(map: &RxMap, p: (f64, f64)) -> Vec<Option<f64>> {
        let n = n_products(map);
        let f = map
            .features
            .iter()
            .find(|f| f.polygons.iter().any(|poly| geom::polygon_contains(p, poly)))
            .unwrap_or_else(|| panic!("no zone contains the point {p:?}"));
        f.attrs[..n].iter().map(Attr::as_f64).collect()
    }

    fn texts(map: &RxMap, from: usize) -> Vec<String> {
        let n = n_products(map);
        map.features[0].attrs[from * n..(from + 1) * n].iter().map(|a| a.as_text().unwrap_or_default()).collect()
    }

    fn area_ha(map: &RxMap) -> f64 {
        map.features.iter().flat_map(|f| &f.polygons).map(geom::polygon_area_ha).sum()
    }

    fn check(map: &RxMap, zones: &[NativeZone], tol: f64) {
        assert_eq!(map.name, "Field 12");
        assert_eq!(n_products(map), 2, "{:?}", map.columns);
        assert_eq!(texts(map, 1), ["Corn hybrid 1", "Urea"]);
        assert_eq!(texts(map, 2), ["sem/ha", "kg/ha"]);
        for (z, p) in zones.iter().zip(POINTS) {
            let got = rates_at(map, p);
            // Where there was no rate the writer puts 0.
            let want: Vec<f64> = z.rates[..2].iter().map(|r| r.unwrap_or(0.0)).collect();
            let got: Vec<f64> = got.iter().map(|r| r.unwrap_or(0.0)).collect();
            assert_eq!(got, want, "at {p:?}");
        }
        // Area: that of the zones (the island fills the hole).
        let got = area_ha(map);
        let total: f64 = zones.iter().flat_map(|z| &z.polygons).map(geom::polygon_area_ha).sum();
        assert!(((got - total) / total).abs() < tol, "area {got:.3} ha vs {total:.3} ha");
    }

    #[test]
    fn round_trip_grid2_v3() {
        let (products, zones) = fixture();
        let p = params(&[("celda", "5")]);
        let out = writer::write(&NativeRx { name: "Field 12", products: &products, zones: &zones, params: &p }).unwrap();
        let dir = tmp("g2");
        save(&out, &dir);
        // The three ways of picking it (the zip is in another test), and through the general entry point.
        for path in [dir.join("TASKDATA/TASKDATA.XML"), dir.join("TASKDATA"), dir.clone()] {
            let map = read(&path).unwrap();
            check(&map, &zones, 0.03);
            assert!(map.warnings.iter().any(|w| w.contains("grid (type 2")), "{:?}", map.warnings);
        }
        let map = crate::rx::read::read_rx(&dir).unwrap();
        check(&map, &zones, 0.03);
        println!("grid 2: {} zones, {:.3} ha, {:?}", map.features.len(), area_ha(&map), map.warnings);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn round_trip_grid1_v4_zip() {
        let (products, zones) = fixture();
        let p = params(&[("celda", "5"), ("tipo", "grilla1"), ("version", "4"), ("sin_gps", "promedio"), ("zip", "si")]);
        let out = writer::write(&NativeRx { name: "Field 12", products: &products, zones: &zones, params: &p }).unwrap();
        let dir = tmp("g1");
        save(&out, &dir);
        let map = read(&dir.join("TASKDATA.zip")).unwrap();
        check(&map, &zones, 0.03);
        assert!(map.warnings.iter().any(|w| w.contains("GPS is lost")), "{:?}", map.warnings);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn round_trip_vector() {
        let (products, zones) = fixture();
        let p = params(&[("tipo", "vectorial")]);
        let out = writer::write(&NativeRx { name: "Field 12", products: &products, zones: &zones, params: &p }).unwrap();
        let dir = tmp("vec");
        save(&out, &dir);
        let map = read(&dir.join("TASKDATA")).unwrap();
        check(&map, &zones, 0.001);
        assert_eq!(map.features.len(), 3);
        // The square with a hole keeps its hole.
        let z1 = map.features.iter().find(|f| f.attrs[0] == Attr::Num(60000.0)).unwrap();
        assert_eq!(z1.polygons[0].holes.len(), 1);
        assert!(map.warnings.is_empty(), "{:?}", map.warnings);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn liters_and_seeds_in_grid() {
        let (mut products, zones) = fixture();
        products[1].unit = "l/ha".into();
        let p = params(&[("celda", "5")]);
        let out = writer::write(&NativeRx { name: "L", products: &products, zones: &zones, params: &p }).unwrap();
        let dir = tmp("lha");
        save(&out, &dir);
        let map = read(&dir).unwrap();
        assert_eq!(rates_at(&map, POINTS[1]), [Some(80000.0), Some(150.0)]);
        assert_eq!(texts(&map, 2), ["sem/ha", "l/ha"]);
        std::fs::remove_dir_all(&dir).ok();
    }

    fn pnts(ring: &Ring) -> String {
        ring.iter().map(|(x, y)| format!("<PNT A=\"10\" C=\"{y}\" D=\"{x}\"/>")).collect()
    }

    /// A TASKDATA "from another program": version 4, the task in an external
    /// file (XFR), zone codes from 0, "default" mass DDI, PNT type 10,
    /// limits, an odd DDI, an "out of field" zone and a second task.
    #[test]
    fn foreign_vector_taskdata_with_xfr() {
        let a = square(-60.0, -34.0, 0.001);
        let b = square(-59.999, -34.0, 0.001);
        let hole = square(-59.9988, -33.9998, 0.0004);
        let main = "\u{feff}<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<!--Export created 2026-->\r\n\
            <ISO11783_TaskData VersionMajor=\"4\" VersionMinor=\"2\" ManagementSoftwareManufacturer=\"AgGateway\" \
            ManagementSoftwareVersion=\"1.0\" TaskControllerManufacturer=\"\" TaskControllerVersion=\"\" DataTransferOrigin=\"1\">\
            <CTR A=\"CTR1\" B=\"Customer\"/><PDT A=\"PDT1\" B=\"Granular urea\" F=\"1\"/><PDT A=\"PDT2\" B=\"Hybrid X\"/>\
            <PFD A=\"PFD1\" C=\"Field 7\" D=\"0\" E=\"CTR1\"/><XFR A=\"TSK00001\" B=\"1\"/></ISO11783_TaskData>";
        let ext = format!(
            "<?xml version=\"1.0\"?><XFC>\
             <TSK A=\"TSK1\" B=\"\" E=\"PFD1\" G=\"1\" J=\"254\">\
               <TZN A=\"0\" B=\"TreatmentZone 0\"><PDV A=\"0008\" B=\"12000\" C=\"PDT1\"/><PDV A=\"000B\" B=\"6500\" C=\"PDT2\"/>\
                 <PDV A=\"0004\" B=\"1\" C=\"PDT1\"/><PDV A=\"DFFE\" B=\"5\" C=\"PDT1\"/>\
                 <PLN A=\"2\"><LSG A=\"1\">{}</LSG></PLN></TZN>\
               <TZN A=\"1\" B=\"TreatmentZone 1\"><PDV A=\"0006\" B=\"15000\" C=\"PDT1\"/><PDV A=\"0008\" B=\"99900\" C=\"PDT1\"/>\
                 <PDV A=\"000B\" B=\"7000\" C=\"PDT2\"/>\
                 <PLN A=\"2\"><LSG A=\"1\">{}</LSG><LSG A=\"2\">{}</LSG></PLN></TZN>\
               <TZN A=\"254\" B=\"Out of Field\"><PDV A=\"0008\" B=\"5000\" C=\"PDT1\"/></TZN>\
             </TSK>\
             <TSK A=\"TSK2\" B=\"Other\"><TZN A=\"0\"><PDV A=\"0006\" B=\"1\" C=\"PDT1\"/><PLN A=\"2\"><LSG A=\"1\">{}</LSG></PLN></TZN></TSK>\
             </XFC>",
            pnts(&a),
            pnts(&b),
            pnts(&hole),
            pnts(&a)
        );
        let dir = tmp("foreign");
        let td = dir.join("TASKDATA");
        std::fs::create_dir_all(&td).unwrap();
        std::fs::write(td.join("taskdata.xml"), main).unwrap();
        std::fs::write(td.join("tsk00001.xml"), ext).unwrap();
        let map = read(&dir).unwrap();
        assert_eq!(map.name, "Field 7");
        assert_eq!(texts(&map, 1), ["Granular urea", "Hybrid X"]);
        assert_eq!(texts(&map, 2), ["kg/ha", "sem/ha"]);
        assert_eq!(rates_at(&map, (-59.9995, -33.9995)), [Some(120.0), Some(65000.0)]);
        // The setpoint (0006) wins over the default (0008).
        assert_eq!(rates_at(&map, (-59.99815, -33.9995)), [Some(150.0), Some(70000.0)]);
        assert_eq!(map.features[1].polygons[0].holes.len(), 1);
        let w = map.warnings.join(" | ");
        for s in ["2 prescriptions", "outside the field", "0xDFFE", "minimum and maximum"] {
            assert!(w.contains(s), "\"{s}\" is missing from {w}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Foreign type 1 grid inside a zip with folders: lower-case binary, GRD
    /// before the TZNs, zone 254 "out of field" in some cells, a code without
    /// a zone and no field boundary.
    #[test]
    fn foreign_grid1_in_zip() {
        use std::io::Write;
        let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
            <ISO11783_TaskData VersionMajor=\"3\" VersionMinor=\"3\" DataTransferOrigin=\"1\">\
            <PDT A=\"PDT7\" B=\"MAP\"/>\
            <TSK A=\"TSK1\" B=\"Fertilizing\" G=\"1\" J=\"254\">\
              <GRD A=\"-34.0\" B=\"-60.0\" C=\"0.0001\" D=\"0.0001\" E=\"3\" F=\"2\" G=\"GRD00001\" H=\"6\" I=\"1\"/>\
              <TZN A=\"1\"><PDV A=\"0006\" B=\"10000\" C=\"PDT7\"/></TZN>\
              <TZN A=\"2\"><PDV A=\"0006\" B=\"20000\" C=\"PDT7\"/></TZN>\
              <TZN A=\"254\"><PDV A=\"0006\" B=\"0\" C=\"PDT7\"/></TZN>\
            </TSK></ISO11783_TaskData>";
        // South row: 1 1 2; north row: 254 2 9.
        let bin = [1u8, 1, 2, 254, 2, 9];
        let dir = tmp("zip1");
        let zpath = dir.join("usb.zip");
        let mut w = zip::ZipWriter::new(std::fs::File::create(&zpath).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("export/USB/TASKDATA/TASKDATA.XML", o).unwrap();
        w.write_all(xml.as_bytes()).unwrap();
        w.start_file("export/USB/TASKDATA/grd00001.bin", o).unwrap();
        w.write_all(&bin).unwrap();
        w.finish().unwrap();

        let map = read(&zpath).unwrap();
        assert_eq!(map.name, "Fertilizing");
        assert_eq!(texts(&map, 1), ["MAP"]);
        assert_eq!(texts(&map, 2), ["kg/ha"]);
        assert_eq!(map.features.len(), 2);
        let c = |col: f64, row: f64| (-60.0 + (col + 0.5) * 0.0001, -34.0 + (row + 0.5) * 0.0001);
        assert_eq!(rates_at(&map, c(0.0, 0.0)), [Some(100.0)]);
        assert_eq!(rates_at(&map, c(2.0, 0.0)), [Some(200.0)]);
        assert_eq!(rates_at(&map, c(1.0, 1.0)), [Some(200.0)]);
        // 4 cells with a rate.
        let cell = geom::ring_area_m2(&square(-60.0, -34.0, 0.0001)) / 10_000.0;
        assert!((area_ha(&map) - 4.0 * cell).abs() < 1e-6);
        assert!(map.warnings.iter().any(|w| w.starts_with("1 grid cell(s)")), "{:?}", map.warnings);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn ddi_units() {
        let conv = |ddi: u16, raw: f64| match classify(ddi) {
            Class::Rate(k, _) => (k.unit(), k.convert(raw)),
            _ => panic!("{ddi:04X} is not a rate"),
        };
        assert_eq!(conv(0x0001, 1_200_000.0), ("l/ha", 120.0));
        assert_eq!(conv(0x0006, 12_345.0), ("kg/ha", 123.45));
        assert_eq!(conv(0x000D, 4_600.0), ("sem/ha", 46_000.0));
        assert_eq!(conv(0x0010, 200.0), ("sem/m", 5.0));
        assert!(matches!(classify(0x0005), Class::Limit));
        assert!(matches!(classify(0x0043), Class::Unknown));
    }

    #[test]
    fn no_prescription() {
        let dir = tmp("tlg");
        std::fs::write(
            dir.join("TASKDATA.XML"),
            "<ISO11783_TaskData VersionMajor=\"4\"><TSK A=\"TSK1\" B=\"x\"><TLG A=\"TLG00001\"/></TSK></ISO11783_TaskData>",
        )
        .unwrap();
        assert!(read(&dir).unwrap_err().contains("not a prescription"));
        std::fs::write(dir.join("TASKDATA.XML"), "<Other/>").unwrap();
        assert!(read(&dir).unwrap_err().contains("not an ISOXML TASKDATA"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Every `TASKDATA.XML` under `BONCONVERTER_SAMPLES` (run with
    /// `-- --ignored`): it must read with some area and plausible rates, or
    /// give a clear "no prescription" error (logged work exports).
    #[test]
    #[ignore]
    fn sample_taskdata() {
        let files = super::super::sample_paths(|p| {
            p.is_file() && p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case("TASKDATA.XML"))
        });
        for path in &files {
            match read(path) {
                Ok(map) => {
                    let n = n_products(&map);
                    println!("{} zones, {:.2} ha, {} warning(s)", map.features.len(), area_ha(&map), map.warnings.len());
                    assert!(area_ha(&map) > 0.0);
                    for f in &map.features {
                        for a in &f.attrs[..n] {
                            if let Some(v) = a.as_f64() {
                                assert!((0.0..1_000_000.0).contains(&v), "rate {v}");
                            }
                        }
                    }
                }
                Err(e) => {
                    println!("{e}");
                    assert!(e.contains("prescription"), "{e}");
                }
            }
        }
    }
}
