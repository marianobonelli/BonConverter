//! Reader for the Case IH AFS Pro 600 / New Holland IntelliView III
//! prescription on a Voyager 2 `.cn1` card (the inverse of
//! `rx::native::cnh_cn1`, which documents the format).
//!
//! The card is the `<SUID>.cn1/` folder with the `shared/` tree:
//! client → farm (`.fms`/`.fmd`) → field (`.fls`/`.fld`) → prescriptions.
//! Each file is a list of `CNH1` records (33-byte header with a checksum).
//! Each prescription is a `.prs` (type 113: name, product form, origin in
//! whole degrees, polygon count and the product SUID in `products.pds`) and a
//! `.prp` with one record per polygon (type 114: u32 rate = value per m² ×
//! 10⁷ + a ring of i32 lat/lon points in 10⁻⁸ degrees relative to the
//! origin). One prescription per product.
//!
//! What the reader does:
//!
//! - The path may be the `.cn1` folder, any file or folder inside it, or the
//!   folder that contains it (the USB drive root). If the path is inside a
//!   field folder (`.fld`), that field is preferred.
//! - **One field** is read: the first one with a prescription. The several
//!   prescriptions of that field are the products of the same prescription.
//!   Our writer (and SMS, which builds all of them from the same shapefile)
//!   repeats the same geometry for each product: polygons that match point by
//!   point are merged into one zone with the rate of each product. Those that
//!   do not match are left as separate zones with a rate in a single product
//!   (overlapping the others): intersecting them would change the geometry
//!   and is not needed for the maps known programs write. A warning is given
//!   when this happens.
//! - Rates: per m² on the card → per hectare, with the unit given by the
//!   product form (seed "sem/ha", solids and bulk seed "kg/ha", liquids
//!   "l/ha").
//! - Holes: the format has none; our writer and SMS join them to the outer
//!   ring with a zero-width "bridge" (the ring goes and comes back along the
//!   same edge). The reader undoes the bridges and recovers the outer ring and
//!   its holes; a ring without bridges is kept as is.
//!
//! What is lost: client and farm names, the default rate and the
//! outside-the-area mode (a warning is given if it is not "zero"), grid
//! prescriptions (type 126, with a warning) and those of the other fields
//! (the warning lists them).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use super::{build_map, ImportProduct, ImportZone};
use crate::rx::geom::{closed, rings_to_polygons, Polygon, Ring};
use crate::rx::read::RxMap;

const T_FIELD: u8 = 8;
const T_PRESCRIPTION: u8 = 113;
const T_POLYGON: u8 = 114;
const T_PRODUCT: u8 = 140;

/// Product form codes.
const FORM_SOLID: u8 = 1;
const FORM_LIQUID: u8 = 2;
const FORM_PLANT: u8 = 3;
const FORM_SEED: u8 = 4;
const FORM_BULK_SEED: u8 = 5;

/// u32 rate = value per m² × 10⁷; × 10 000 m²/ha → value per ha = u32 / 1000.
const RAW_PER_HA: f64 = 1e3;
/// Coordinates in 10⁻⁸ degrees.
const COORD_SCALE: f64 = 1e8;

/// Point in absolute 10⁻⁸ degrees (lon, lat): integers, for exact comparison.
type Pt = (i64, i64);

struct Record {
    kind: u8,
    version: u8,
    id: [u8; 8],
    body: Vec<u8>,
}

/// Record-reading problems reported once at the end.
#[derive(Default)]
struct Diag {
    bad_checksums: usize,
    truncated: usize,
}

pub fn read(path: &Path) -> Result<RxMap, String> {
    let mut warnings = Vec::new();
    let (card, preferred) = cn1_folder(path, &mut warnings)?;
    let mut diag = Diag::default();

    let mut files = Vec::new();
    list_files(&card, &mut files);
    files.sort();
    let with_ext = |e: &str| -> Vec<&PathBuf> {
        files.iter().filter(|p| p.extension().is_some_and(|x| x.to_string_lossy().eq_ignore_ascii_case(e))).collect()
    };

    // Products: SUID → (name, form).
    let mut products: HashMap<[u8; 8], (String, u8)> = HashMap::new();
    for pds in with_ext("pds") {
        for r in read_records(pds, &mut diag) {
            if r.kind == T_PRODUCT && r.body.len() >= 19 {
                products.insert(r.id, (text(&r.body[..18]), r.body[18]));
            }
        }
    }

    // Prescriptions grouped by field (the `.fld` folder that contains them).
    let mut fields: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
    for prs in with_ext("prs") {
        let fld = prs.parent().map(Path::to_path_buf).unwrap_or_default();
        fields.entry(fld).or_default().push(prs.clone());
    }
    // In creation order (the product order at export time).
    for v in fields.values_mut() {
        v.sort_by_key(|p| (p.file_stem().and_then(|s| suid_order(&s.to_string_lossy())), p.clone()));
    }
    if fields.is_empty() {
        return Err(format!(
            "the card {} has no prescriptions (it only carries the monitor's setup or data)",
            file_name(&card)
        ));
    }

    // Read in order; the field of the chosen path first.
    let mut order: Vec<PathBuf> = fields.keys().cloned().collect();
    if let Some(p) = &preferred {
        if let Some(i) = order.iter().position(|l| l == p) {
            let l = order.remove(i);
            order.insert(0, l);
        }
    }

    let mut chosen: Option<(String, Vec<Rx>)> = None;
    let mut others = Vec::new();
    for fld in &order {
        let field_name = field_name(fld, &mut diag);
        if chosen.is_some() {
            others.push(field_name);
            continue;
        }
        let mut rxs = Vec::new();
        for prs in &fields[fld] {
            if let Some(rx) = read_prescription(prs, &products, &mut diag, &mut warnings) {
                rxs.push(rx);
            }
        }
        if !rxs.is_empty() {
            chosen = Some((field_name, rxs));
        }
    }
    let Some((field_name, rxs)) = chosen else {
        return Err("the card has prescriptions but none can be read (empty or grid)".into());
    };
    if !others.is_empty() {
        warnings.push(format!(
            "The card has prescriptions for other fields that were not read: {}",
            others.iter().map(|o| format!("\"{o}\"")).collect::<Vec<_>>().join(", ")
        ));
    }

    // Same product in two prescriptions of the field: they stay as two products.
    for (i, a) in rxs.iter().enumerate() {
        if a.product_id.is_some() && rxs[..i].iter().any(|b| b.product_id == a.product_id) {
            warnings.push(format!("The field has two prescriptions for \"{}\": they are read as different products", a.product.name));
        }
    }

    let (zones, loose, bridges, dropped) = build_zones(&rxs);
    if loose > 0 {
        warnings.push(format!(
            "{loose} polygons do not match between the prescriptions of the different products: they are left as overlapping zones, each with a rate in a single product"
        ));
    }
    if bridges > 0 {
        warnings.push(format!("Recovered {bridges} holes that the card stored joined to the outer ring by a bridge"));
    }
    if dropped > 0 {
        warnings.push(format!("{dropped} polygons without area (fewer than 3 distinct points) were not read"));
    }
    if diag.bad_checksums > 0 {
        warnings.push(format!(
            "{} records on the card have a wrong checksum: they were read anyway (damaged card?)",
            diag.bad_checksums
        ));
    }
    if diag.truncated > 0 {
        warnings.push(format!(
            "{} files on the card end with incomplete data or data that are not CNH1 records: they were read up to that point",
            diag.truncated
        ));
    }

    // Name: the field's; if it does not store one, the prescription's (if
    // there is only one) or the card folder's.
    let name = if !field_name.trim().is_empty() {
        field_name
    } else if rxs.len() == 1 && !rxs[0].name.is_empty() {
        rxs[0].name.clone()
    } else {
        card.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
    };
    let products: Vec<ImportProduct> = rxs.into_iter().map(|r| r.product).collect();
    Ok(build_map(name, &products, zones, warnings))
}

/// A prescription that was read (one product).
struct Rx {
    name: String,
    product: ImportProduct,
    product_id: Option<[u8; 8]>,
    /// (rate per ha, open ring in absolute 10⁻⁸ degrees).
    polygons: Vec<(f64, Vec<Pt>)>,
}

fn read_prescription(
    prs: &Path,
    products: &HashMap<[u8; 8], (String, u8)>,
    diag: &mut Diag,
    warnings: &mut Vec<String>,
) -> Option<Rx> {
    let regs = read_records(prs, diag);
    let mut headers = regs.iter().filter(|r| r.kind == T_PRESCRIPTION);
    let Some(r) = headers.next() else {
        warnings.push(format!("{} has no prescription header: it is not read", file_name(prs)));
        return None;
    };
    if headers.next().is_some() {
        warnings.push(format!("{} carries more than one prescription: only the first is read", file_name(prs)));
    }
    let c = &r.body;
    if c.len() < 34 {
        warnings.push(format!("the header of {} is incomplete: it is not read", file_name(prs)));
        return None;
    }
    if r.version != 3 {
        warnings.push(format!("{} is a version {} prescription (version 3 is known): it is read anyway", file_name(prs), r.version));
    }
    let name = text(&c[..18]);
    let label = if name.is_empty() { file_name(prs) } else { name.clone() };
    if c[18] != 0 {
        warnings.push(format!("\"{label}\" is a grid prescription: it cannot be read yet"));
        return None;
    }
    let form = c[19];
    let default = u32::from_le_bytes([c[22], c[23], c[24], c[25]]);
    // Origin in whole degrees.
    let o_lat = i64::from(i16::from_le_bytes([c[26], c[27]])) * COORD_SCALE as i64;
    let o_lon = i64::from(i16::from_le_bytes([c[28], c[29]])) * COORD_SCALE as i64;
    let declared = u32::from_le_bytes([c[30], c[31], c[32], c[33]]) as usize;
    let product_id: Option<[u8; 8]> = c.get(34..42).map(|s| s.try_into().unwrap_or([0; 8]));
    let (product_name, product_form) = product_id.and_then(|id| products.get(&id).cloned()).unwrap_or_else(|| (String::new(), form));

    // Unit from the product form (the prescription's takes precedence; the
    // product's is used if the other one is unknown).
    let unit = match unit_of(form).or_else(|| unit_of(product_form)) {
        Some(u) => u,
        None => {
            warnings.push(format!("\"{label}\" has an unknown product form ({form}): rates are per ha with no unit"));
            ""
        }
    };
    if c[21] != 0 {
        warnings.push(format!(
            "\"{label}\" does not apply zero outside the zones (mode {}, default rate {}): this is not read, outside is left without a rate",
            c[21],
            default as f64 / RAW_PER_HA
        ));
    }

    let Some(prp) = sibling(prs, "prp") else {
        warnings.push(format!("the .prp of \"{label}\" (the polygons) is missing: it is not read"));
        return None;
    };
    let mut polygons = Vec::new();
    let mut incomplete = 0usize;
    for r in read_records(&prp, diag).into_iter().filter(|r| r.kind == T_POLYGON) {
        let c = &r.body;
        if c.len() < 6 {
            incomplete += 1;
            continue;
        }
        let rate = u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64 / RAW_PER_HA;
        let n = u16::from_le_bytes([c[4], c[5]]) as usize;
        let fit = (c.len() - 6) / 8;
        if fit < n {
            incomplete += 1;
        }
        let ring: Vec<Pt> = (0..n.min(fit))
            .map(|k| {
                let o = 6 + 8 * k;
                let lat = i32::from_le_bytes([c[o], c[o + 1], c[o + 2], c[o + 3]]);
                let lon = i32::from_le_bytes([c[o + 4], c[o + 5], c[o + 6], c[o + 7]]);
                (o_lon + i64::from(lon), o_lat + i64::from(lat))
            })
            .collect();
        polygons.push((rate, open(&ring)));
    }
    if incomplete > 0 {
        warnings.push(format!("{incomplete} polygons of \"{label}\" are incomplete: what was there was read"));
    }
    if polygons.len() != declared {
        warnings.push(format!("\"{label}\" says it has {declared} polygons and the .prp has {}", polygons.len()));
    }
    if polygons.is_empty() {
        return None;
    }
    let pname = if product_name.is_empty() { name.clone() } else { product_name };
    Some(Rx { name, product: ImportProduct { name: pname, unit: unit.to_string() }, product_id, polygons })
}

/// "Per ha" unit from the product form. Plants (seedlings) are a count like
/// seed: they go in "sem/ha", the count unit the UI understands.
fn unit_of(form: u8) -> Option<&'static str> {
    match form {
        FORM_SEED | FORM_PLANT => Some("sem/ha"),
        FORM_SOLID | FORM_BULK_SEED => Some("kg/ha"),
        FORM_LIQUID => Some("l/ha"),
        _ => None,
    }
}

/// Merges the prescriptions' polygons: those matching point by point across
/// products go to the same zone. Returns the zones, the number of polygons
/// that did not match another product's (only with more than one product),
/// the bridges undone and the polygons dropped.
fn build_zones(rxs: &[Rx]) -> (Vec<ImportZone>, usize, usize, usize) {
    let n = rxs.len();
    // Key: the ring rotated to start at its smallest point.
    let mut index: HashMap<Vec<Pt>, Vec<usize>> = HashMap::new();
    let mut zones: Vec<(Vec<Pt>, Vec<Option<f64>>)> = Vec::new();
    for (p, rx) in rxs.iter().enumerate() {
        for (rate, ring) in &rx.polygons {
            let key = canonical(ring);
            let free = index.get(&key).and_then(|v| v.iter().copied().find(|&z| zones[z].1[p].is_none()));
            match free {
                Some(z) => zones[z].1[p] = Some(*rate),
                None => {
                    let mut rates = vec![None; n];
                    rates[p] = Some(*rate);
                    index.entry(key).or_default().push(zones.len());
                    zones.push((ring.clone(), rates));
                }
            }
        }
    }

    let loose = if n > 1 {
        // Per product: polygons of zones with a rate only in that product,
        // when another product does have its own non-matching polygons.
        let alone: Vec<usize> = (0..n)
            .map(|p| zones.iter().filter(|z| z.1[p].is_some() && z.1.iter().filter(|r| r.is_some()).count() == 1).count())
            .collect();
        let with_alone = (0..n).filter(|&p| alone[p] > 0).count();
        if with_alone > 1 { alone.iter().sum() } else { 0 }
    } else {
        0
    };

    let (mut bridges, mut dropped) = (0, 0);
    let mut out = Vec::with_capacity(zones.len());
    for (ring, rates) in zones {
        let (polys, b) = polygons_of(&ring);
        bridges += b;
        if polys.is_empty() {
            dropped += 1;
            continue;
        }
        out.push(ImportZone { polygons: polys, rates });
    }
    (out, loose, bridges, dropped)
}

fn canonical(r: &[Pt]) -> Vec<Pt> {
    let Some(k) = (0..r.len()).min_by_key(|&i| r[i]) else { return Vec::new() };
    r[k..].iter().chain(&r[..k]).copied().collect()
}

/// Card ring → polygons with holes, undoing the bridges. Also returns how
/// many bridges were undone (not counting out-and-back "spikes" to a single
/// point, which are only cleaned up).
fn polygons_of(ring: &[Pt]) -> (Vec<Polygon>, usize) {
    let mut done: Vec<Vec<Pt>> = Vec::new();
    let mut bridges = 0;
    let mut stack = vec![open(ring)];
    while let Some(r) = stack.pop() {
        let n = r.len();
        if n < 3 {
            continue;
        }
        // An edge a→b later traversed b→a: a bridge (or a spike).
        let mut edges: HashMap<(Pt, Pt), usize> = HashMap::with_capacity(n);
        let mut cut = None;
        for k in 0..n {
            let (a, b) = (r[k], r[(k + 1) % n]);
            if let Some(&j) = edges.get(&(b, a)) {
                cut = Some((j, k));
                break;
            }
            edges.entry((a, b)).or_insert(k);
        }
        let Some((k, m)) = cut else {
            if area2(&r) != 0 {
                done.push(r);
            }
            continue;
        };
        // Edge k = (a, b) and edge m = (b, a): on one side is b…(before coming
        // back to b) and on the other a…(before coming back to a).
        let t1 = open(&(k + 1..m).map(|i| r[i % n]).collect::<Vec<_>>());
        let t2 = open(&(m + 1..k + n).map(|i| r[i % n]).collect::<Vec<_>>());
        if t1.len() >= 3 && t2.len() >= 3 {
            bridges += 1;
        }
        stack.push(t1);
        stack.push(t2);
    }
    if done.is_empty() {
        // Nothing with area could be split off: the ring as is, if usable.
        let r = open(ring);
        if r.len() >= 3 && area2(&r) != 0 {
            done.push(r);
        } else {
            return (Vec::new(), 0);
        }
    }
    let rings: Vec<Ring> = done
        .iter()
        .map(|r| closed(&r.iter().map(|&(x, y)| (x as f64 / COORD_SCALE, y as f64 / COORD_SCALE)).collect::<Vec<_>>()))
        .collect();
    (rings_to_polygons(rings), bridges)
}

/// Without consecutive repeated points or the closing point.
fn open(r: &[Pt]) -> Vec<Pt> {
    let mut o: Vec<Pt> = Vec::with_capacity(r.len());
    for &p in r {
        if o.last() != Some(&p) {
            o.push(p);
        }
    }
    while o.len() > 1 && o.first() == o.last() {
        o.pop();
    }
    o
}

/// Twice the signed area (in integers: exact).
fn area2(r: &[Pt]) -> i128 {
    let n = r.len();
    (0..n)
        .map(|i| {
            let (a, b) = (r[i], r[(i + 1) % n]);
            i128::from(a.0) * i128::from(b.1) - i128::from(b.0) * i128::from(a.1)
        })
        .sum()
}

// ---------------------------------------------------------------------------
// Folders and records.

/// The `.cn1` folder of the chosen path and, if the path is inside a field
/// folder (`.fld`), that folder.
fn cn1_folder(path: &Path, warnings: &mut Vec<String>) -> Result<(PathBuf, Option<PathBuf>), String> {
    let ends_with = |p: &Path, ext: &str| p.file_name().is_some_and(|f| f.to_string_lossy().to_ascii_lowercase().ends_with(ext));
    let preferred = path.ancestors().find(|a| a.is_dir() && ends_with(a, ".fld")).map(Path::to_path_buf);
    if let Some(a) = path.ancestors().find(|a| a.is_dir() && ends_with(a, ".cn1")) {
        return Ok((a.to_path_buf(), preferred));
    }
    let dir = if path.is_dir() { path } else { path.parent().unwrap_or(path) };
    // A renamed card: recognized by its index.vy1.
    if children(dir).iter().any(|p| p.is_file() && p.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case("index.vy1"))) {
        return Ok((dir.to_path_buf(), preferred));
    }
    // The USB drive root: one or more .cn1 folders.
    let cards: Vec<PathBuf> = children(dir).into_iter().filter(|p| p.is_dir() && ends_with(p, ".cn1")).collect();
    if cards.is_empty() {
        return Err("no .cn1 card was found: pick the XXXXXXXX.cn1 folder or a file inside it".into());
    }
    let has_rx = |t: &PathBuf| {
        let mut a = Vec::new();
        list_files(t, &mut a);
        a.iter().any(|p| p.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case("prs")))
    };
    let chosen = cards.iter().find(|t| has_rx(t)).unwrap_or(&cards[0]).clone();
    if cards.len() > 1 {
        warnings.push(format!("There are {} .cn1 cards in the folder: reading {}", cards.len(), file_name(&chosen)));
    }
    Ok((chosen, preferred))
}

fn children(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> =
        std::fs::read_dir(dir).map(|it| it.filter_map(Result::ok).map(|e| e.path()).collect()).unwrap_or_default();
    v.sort();
    v
}

fn list_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for p in children(dir) {
        if p.is_dir() {
            list_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// The file next to it with the same name and another extension
/// (case-insensitive).
fn sibling(p: &Path, ext: &str) -> Option<PathBuf> {
    let stem = p.file_stem()?.to_string_lossy().to_ascii_lowercase();
    children(p.parent()?).into_iter().find(|q| {
        q.is_file()
            && q.file_stem().is_some_and(|s| s.to_string_lossy().to_ascii_lowercase() == stem)
            && q.extension().is_some_and(|e| e.to_string_lossy().eq_ignore_ascii_case(ext))
    })
}

/// Creation order of a SUID: 5 base-36 digits of the high part and 3 of the
/// low part (milliseconds), each with the least significant digit first.
/// `None` if it is not a SUID.
fn suid_order(s: &str) -> Option<(u64, u64)> {
    let d: Vec<u64> = s.chars().map(|c| c.to_digit(36).map(u64::from)).collect::<Option<_>>()?;
    if d.len() != 8 {
        return None;
    }
    let num = |ds: &[u64]| ds.iter().rev().fold(0u64, |a, &x| a * 36 + x);
    Some((num(&d[..5]), num(&d[5..])))
}

/// Field name: the one in the `.fls` next to the `.fld` folder; if missing,
/// the SUID (the folder name).
fn field_name(fld: &Path, diag: &mut Diag) -> String {
    if let Some(fls) = sibling(fld, "fls") {
        if let Some(r) = read_records(&fls, diag).into_iter().find(|r| r.kind == T_FIELD && r.body.len() >= 18) {
            let n = text(&r.body[..18]);
            if !n.is_empty() {
                return n;
            }
        }
    }
    fld.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

fn read_records(p: &Path, diag: &mut Diag) -> Vec<Record> {
    let Ok(b) = std::fs::read(p) else {
        diag.truncated += 1;
        return Vec::new();
    };
    records(&b, diag)
}

/// `CNH1` records of a file. A wrong checksum is counted and the record is
/// read anyway; if the file continues with something that is not a record or
/// the last one is truncated, it is read up to that point.
fn records(b: &[u8], diag: &mut Diag) -> Vec<Record> {
    let mut v = Vec::new();
    let mut o = 0;
    while o < b.len() {
        if b.len() - o < 33 || &b[o..o + 4] != b"CNH1" {
            diag.truncated += 1;
            break;
        }
        let len = u32::from_le_bytes([b[o + 4], b[o + 5], b[o + 6], b[o + 7]]) as usize;
        let Some(end) = (o + 33).checked_add(len).filter(|&f| f <= b.len()) else {
            diag.truncated += 1;
            break;
        };
        let ck = b[o + 9..end].iter().fold(0u8, |a, &x| a.wrapping_add(x));
        if ck != b[o + 8] {
            diag.bad_checksums += 1;
        }
        let mut id = [0u8; 8];
        id.copy_from_slice(&b[o + 11..o + 19]);
        v.push(Record { kind: b[o + 9], version: b[o + 10], id, body: b[o + 33..end].to_vec() });
        o = end;
    }
    v
}

/// 18-byte text: up to the first zero, in Latin-1 (cards from the monitor
/// may carry accented letters that way).
fn text(b: &[u8]) -> String {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    b[..end].iter().map(|&c| c as char).collect::<String>().trim().to_string()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rx::geom::{point_in_ring, polygon_area_ha, ring_area_m2};
    use crate::rx::native::api::{NativeKind, NativeProduct, NativeRx, NativeZone};
    use crate::rx::native::cnh_cn1::{write, PARAMS};
    use crate::rx::read::Attr;

    fn square(x0: f64, y0: f64, side: f64) -> Ring {
        vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side), (x0, y0)]
    }

    /// A unique temporary folder for each test.
    fn temp(name: &str) -> PathBuf {
        let ns = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("bonconverter-cn1-{name}-{}-{ns}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Writes the card into `dir` and returns the `.cn1` folder.
    fn write_card(dir: &Path, name: &str, prods: &[NativeProduct], zones: &[NativeZone]) -> PathBuf {
        let params = PARAMS.iter().map(|p| (p.id.to_string(), p.default.to_string())).collect();
        let o = write(&NativeRx { name, products: prods, zones, params: &params }).unwrap();
        for f in &o.files {
            let path = dir.join(&f.rel_path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &f.bytes).unwrap();
        }
        dir.join(o.files[0].rel_path.split('/').next().unwrap())
    }

    fn files_with(cn1: &Path, ext: &str) -> Vec<PathBuf> {
        let mut v = Vec::new();
        list_files(cn1, &mut v);
        v.into_iter().filter(|p| p.extension().is_some_and(|e| e == ext)).collect()
    }

    /// Field with: a zone with a hole and another zone (island) filling it, a
    /// zone without fertilizer and a polygon with two holes.
    fn sample() -> (Vec<NativeProduct>, Vec<NativeZone>) {
        let prods = vec![
            NativeProduct { name: "Seed".into(), unit: "sem/ha".into(), kind: NativeKind::Seed },
            NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let hole = square(-59.996, -33.996, 0.002);
        let h1 = square(-59.985, -33.996, 0.002);
        let h2 = square(-59.985, -33.992, 0.002);
        let zones = vec![
            NativeZone {
                polygons: vec![Polygon { outer: square(-60.0, -34.0, 0.01), holes: vec![hole.clone()] }],
                rates: vec![Some(70_000.0), Some(100.0)],
            },
            NativeZone { polygons: vec![Polygon { outer: hole, holes: vec![] }], rates: vec![Some(90_000.0), Some(150.0)] },
            NativeZone {
                polygons: vec![Polygon { outer: square(-59.99, -34.0, 0.01), holes: vec![h1, h2] }],
                rates: vec![Some(80_000.0), None],
            },
        ];
        (prods, zones)
    }

    fn original_area(zones: &[NativeZone]) -> f64 {
        zones.iter().flat_map(|z| &z.polygons).map(polygon_area_ha).sum()
    }

    fn read_area(m: &RxMap) -> f64 {
        m.features.iter().flat_map(|f| &f.polygons).map(polygon_area_ha).sum()
    }

    fn num(a: &Attr) -> Option<f64> {
        match a {
            Attr::Num(v) => Some(*v),
            _ => None,
        }
    }

    #[test]
    fn round_trip_with_the_writer() {
        let dir = temp("rt");
        let (prods, zones) = sample();
        let cn1 = write_card(&dir, "Field 12", &prods, &zones);
        let m = read(&cn1).unwrap();
        assert_eq!(m.name, "Field 12");
        assert_eq!(m.columns, ["Dosis Prescrita 1", "Dosis Prescrita 2", "Insumo 1", "Insumo 2", "Unidad 1", "Unidad 2"]);
        assert_eq!(m.features.len(), 3);
        let rates: Vec<(Option<f64>, Option<f64>)> = m.features.iter().map(|f| (num(&f.attrs[0]), num(&f.attrs[1]))).collect();
        assert_eq!(rates, [(Some(70_000.0), Some(100.0)), (Some(90_000.0), Some(150.0)), (Some(80_000.0), None)]);
        let f0 = &m.features[0];
        assert_eq!(f0.attrs[2], Attr::Text("Seed".into()));
        assert_eq!(f0.attrs[3], Attr::Text("Urea".into()));
        assert_eq!(f0.attrs[4], Attr::Text("sem/ha".into()));
        assert_eq!(f0.attrs[5], Attr::Text("kg/ha".into()));
        // Holes become holes again.
        assert_eq!(f0.polygons.len(), 1);
        assert_eq!(f0.polygons[0].holes.len(), 1);
        assert!(point_in_ring((-59.995, -33.995), &f0.polygons[0].holes[0]));
        assert_eq!(m.features[2].polygons.len(), 1);
        assert_eq!(m.features[2].polygons[0].holes.len(), 2);
        let (a0, a1) = (original_area(&zones), read_area(&m));
        assert!((a0 - a1).abs() < 1e-4 * a0, "area {a0} vs {a1}");
        assert!(m.warnings.iter().any(|w| w.contains("Recovered 3 holes")), "{:?}", m.warnings);
        assert!(!m.warnings.iter().any(|w| w.contains("do not match")), "{:?}", m.warnings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn accepts_a_file_inside_or_the_usb_root() {
        let dir = temp("paths");
        let (prods, zones) = sample();
        let cn1 = write_card(&dir, "Field 12", &prods, &zones);
        let prp = files_with(&cn1, "prp").remove(0);
        for path in [cn1.join("index.vy1"), cn1.join("shared"), prp, dir.clone()] {
            let m = read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert_eq!(m.features.len(), 3, "{}", path.display());
        }
        // Through the general dispatch (detects the format and validates coordinates).
        assert_eq!(crate::rx::read::read_rx(&cn1).unwrap().features.len(), 3);
        assert_eq!(crate::rx::read::read_rx(&cn1.join("index.vy1")).unwrap().features.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_liquid_product_with_zero_rate() {
        let dir = temp("liq");
        let prods = vec![NativeProduct { name: "UAN".into(), unit: "l/ha".into(), kind: NativeKind::Other }];
        let zones = vec![
            NativeZone { polygons: vec![Polygon { outer: square(-60.0, -34.0, 0.01), holes: vec![] }], rates: vec![Some(55.5)] },
            NativeZone { polygons: vec![Polygon { outer: square(-59.99, -34.0, 0.01), holes: vec![] }], rates: vec![Some(0.0)] },
        ];
        // Non-ASCII letters are written without accents.
        let cn1 = write_card(&dir, "Ñandú Paddock", &prods, &zones);
        let m = read(&cn1).unwrap();
        assert_eq!(m.name, "Nandu Paddock");
        assert_eq!(m.columns.len(), 3);
        assert_eq!(m.features.len(), 2);
        assert_eq!(num(&m.features[0].attrs[0]), Some(55.5));
        assert_eq!(num(&m.features[1].attrs[0]), Some(0.0));
        assert_eq!(m.features[0].attrs[1], Attr::Text("UAN".into()));
        assert_eq!(m.features[0].attrs[2], Attr::Text("l/ha".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_checksum_warns_and_still_reads() {
        let dir = temp("ck");
        let (prods, zones) = sample();
        let cn1 = write_card(&dir, "Field 12", &prods, &zones);
        let prp = files_with(&cn1, "prp").remove(0);
        let mut b = std::fs::read(&prp).unwrap();
        b[8] = b[8].wrapping_add(1);
        b.extend_from_slice(b"garbage");
        std::fs::write(&prp, b).unwrap();
        let m = read(&cn1).unwrap();
        assert!(m.warnings.iter().any(|w| w.contains("checksum")), "{:?}", m.warnings);
        assert!(m.warnings.iter().any(|w| w.contains("incomplete data")), "{:?}", m.warnings);
        assert_eq!(m.features.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn different_geometries_per_product_stay_overlapping() {
        // Two cards with one product each and different zones; the second
        // card's prescription is moved into the first card's field.
        let dir = temp("diff");
        let seed = vec![NativeProduct { name: "Seed".into(), unit: "sem/ha".into(), kind: NativeKind::Seed }];
        let urea = vec![NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let z = |x: f64, v: f64| NativeZone { polygons: vec![Polygon { outer: square(x, -34.0, 0.01), holes: vec![] }], rates: vec![Some(v)] };
        let a = write_card(&dir.join("a"), "Field", &seed, &[z(-60.0, 70_000.0)]);
        // SUIDs come from the clock (ms): keep the names from repeating.
        std::thread::sleep(std::time::Duration::from_millis(30));
        let b = write_card(&dir.join("b"), "Field", &urea, &[z(-60.005, 120.0)]);
        let fld = files_with(&a, "prs").remove(0).parent().unwrap().to_path_buf();
        for ext in ["prs", "prp"] {
            let f = files_with(&b, ext).remove(0);
            std::fs::copy(&f, fld.join(f.file_name().unwrap())).unwrap();
        }
        // Without the other card's products.pds, the name comes from the prescription.
        let m = read(&a).unwrap();
        assert_eq!(m.features.len(), 2);
        assert_eq!(m.columns.len(), 6);
        assert_eq!((num(&m.features[0].attrs[0]), num(&m.features[0].attrs[1])), (Some(70_000.0), None));
        assert_eq!((num(&m.features[1].attrs[0]), num(&m.features[1].attrs[1])), (None, Some(120.0)));
        assert_eq!(m.features[1].attrs[3], Attr::Text("Field FERT".into()));
        assert!(m.warnings.iter().any(|w| w.contains("do not match")), "{:?}", m.warnings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_prescriptions_is_a_clear_error() {
        let dir = temp("empty");
        let (prods, zones) = sample();
        let cn1 = write_card(&dir, "Field 12", &prods, &zones);
        for ext in ["prs", "prp"] {
            for p in files_with(&cn1, ext) {
                std::fs::remove_file(p).unwrap();
            }
        }
        let e = read(&cn1).unwrap_err();
        assert!(e.contains("has no prescriptions"), "{e}");
        let nothing = temp("nothing");
        assert!(read(&nothing).unwrap_err().contains("no .cn1 card was found"));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&nothing);
    }

    #[test]
    fn bridges_and_spikes() {
        let e = 100_000_000i64; // 1 degree in 10⁻⁸
        // 10 × 10 outer ring and a 2 × 2 hole joined by a bridge to (0, 0).
        let ext = [(0, 0), (10 * e, 0), (10 * e, 10 * e), (0, 10 * e)];
        let hole = [(6 * e, 4 * e), (4 * e, 4 * e), (4 * e, 6 * e), (6 * e, 6 * e)];
        let mut r: Vec<Pt> = vec![ext[0]];
        r.extend(hole);
        r.push(hole[0]);
        r.extend(ext);
        let (p, b) = polygons_of(&r);
        assert_eq!((p.len(), b), (1, 1));
        assert_eq!(p[0].holes.len(), 1);
        let expected = ring_ha(&ext) - ring_ha(&hole);
        assert!((polygon_area_ha(&p[0]) - expected).abs() < 1e-6 * expected);
        // Spike: a→b→a is cleaned up without counting as a bridge.
        let r = vec![(0, 0), (5 * e, 0), (5 * e, -e), (5 * e, 0), (10 * e, 0), (10 * e, 10 * e)];
        let (p, b) = polygons_of(&r);
        assert_eq!((p.len(), b, p[0].outer.len()), (1, 0, 5)); // 4 points + the closing one
        // Degenerate: nothing.
        assert!(polygons_of(&[(0, 0), (e, 0), (0, 0)]).0.is_empty());
    }

    #[test]
    fn suid_sorts_by_date() {
        // Least significant digit first: "Z0000" = 35 < "01000" = 36.
        assert!(suid_order("Z0000000") < suid_order("01000000"));
        assert!(suid_order("00000Z00") < suid_order("00000010"));
        assert_eq!(suid_order("index"), None);
    }

    fn ring_ha(r: &[Pt]) -> f64 {
        let ring: Ring = r.iter().map(|&(x, y)| (x as f64 / COORD_SCALE, y as f64 / COORD_SCALE)).collect();
        ring_area_m2(&ring) / 10_000.0
    }

    /// Every `.cn1` card folder under `BONCONVERTER_SAMPLES` (run with
    /// `-- --ignored`): all its records must read with a valid checksum, and
    /// the card must either give zones with area or the clear "no
    /// prescriptions" error, by any of the accepted paths.
    #[test]
    #[ignore]
    fn sample_cards() {
        let cards = super::super::sample_paths(|p| {
            p.is_dir() && p.file_name().is_some_and(|f| f.to_string_lossy().to_ascii_lowercase().ends_with(".cn1"))
        });
        for root in &cards {
            for path in [root.to_path_buf(), root.join("index.vy1"), root.parent().unwrap().to_path_buf()] {
                match read(&path) {
                    Ok(m) => {
                        eprintln!("{} zones, {:.2} ha, {} warning(s)", m.features.len(), read_area(&m), m.warnings.len());
                        assert!(!m.features.is_empty() && read_area(&m) > 0.0);
                    }
                    Err(e) => {
                        eprintln!("{e}");
                        assert!(e.contains("has no prescriptions"), "{e}");
                    }
                }
            }
            let mut v = Vec::new();
            list_files(root, &mut v);
            let (mut n, mut diag) = (0, Diag::default());
            for p in &v {
                let b = std::fs::read(p).unwrap();
                if b.starts_with(b"CNH1") {
                    n += records(&b, &mut diag).len();
                }
            }
            eprintln!("{n} records, {} with a bad checksum, {} truncated", diag.bad_checksums, diag.truncated);
            assert!(n > 0 && diag.bad_checksums == 0);
        }
    }
}
