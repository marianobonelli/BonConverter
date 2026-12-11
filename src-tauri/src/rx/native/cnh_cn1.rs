//! Prescriptions for Case IH AFS Pro 600 / New Holland IntelliView III (and
//! AFS Pro 700 / IntelliView IV on older firmware): a Voyager 2 setup card,
//! i.e. the `<SUID>.cn1/` folder with `index.vy1` and the `shared/` tree
//! (grower → farm → field → prescriptions), the same card SMS writes with its
//! Case IH/New Holland "export setup to card" option.
//!
//! File layout:
//!
//! - Every file is a list of `CNH1` records: a 33-byte header (`"CNH1"`,
//!   body length u32 LE, checksum u8 = sum of the bytes from offset 9 to the
//!   end of the record, record type u8, version u8, SUID 8 bytes, parent SUID
//!   8 bytes, date 6 bytes: year−1970, month, day, h, m, s) followed by the
//!   body.
//! - Names are 18-byte ASCII fields, zero-padded, with no terminator when
//!   they fill the field.
//! - The prescription is **vector**: a `.prs` record (type 113 v3) with the
//!   name, product form, default rate, origin in whole degrees and polygon
//!   count, and a `.prp` file with one record per polygon (type 114 v1):
//!   rate u32 (value × 10⁷) + ring (u16 point count + i32 lat/lon pairs in
//!   10⁻⁸ degrees relative to the origin). One ring per polygon, no holes;
//!   one rate per polygon and one product per prescription → one
//!   prescription per product.
//! - Internal units: seed in seeds/m², solids in kg/m², liquids in l/m².
//!   Rates arrive per hectare and are divided by 10 000.
//!
//! Limits: at most 2000 points per polygon and fewer than 500 polygons per
//! prescription (larger maps need a grid prescription, which this writer
//! does not produce: it returns an error). Holes are removed by joining each
//! hole to the outer ring with a zero-width "bridge".
//!
//! Units this writer expects: seed in `sem/ha` (or `miles sem/ha`), solids
//! in `kg/ha`, liquids in `l/ha`.

use super::api::*;

pub const PARAMS: &[Param] = &[
    Param {
        id: "cliente",
        label: "Grower",
        unit: "",
        default: "BONCONVERTER",
        choices: &[],
        help: "Grower name the prescription is listed under on the monitor (Grower → Farm → Field). Up to 18 characters, no accents.",
    },
    Param {
        id: "campo",
        label: "Farm",
        unit: "",
        default: "CAMPO",
        choices: &[],
        help: "Farm name on the monitor. The field takes the prescription's name. Up to 18 characters, no accents.",
    },
    Param {
        id: "dosis_defecto",
        label: "Default rate",
        unit: "",
        default: "cero",
        choices: &[
            ("cero", "Zero"),
            ("minima", "The map's lowest rate"),
            ("maxima", "The map's highest rate"),
        ],
        help: "Default rate stored in each prescription (SMS asks for it in its export dialog). Outside the zones the monitor applies zero.",
    },
];

/// Maximum points per polygon.
const MAX_POINTS: usize = 2000;
/// A vector prescription must have fewer polygons than this.
const MAX_POLYGONS: usize = 500;
/// Rates are stored as u32 = value × 10⁷.
const RATE_SCALE: f64 = 1e7;
/// Coordinates are stored in 10⁻⁸ degrees.
const COORD_SCALE: f64 = 1e8;
/// Names take 18 bytes (ASCII), with no terminator when they fill the field.
const NAME_LEN: usize = 18;

// Record types and the version each one is written with.
const T_INDEX: u8 = 0; // card index, v1
const T_FIELD: u8 = 8; // field, v3
const T_FARM: u8 = 10; // farm, v2
const T_GROWER: u8 = 37; // grower, v2
const T_PRESCRIPTION: u8 = 113; // prescription, v3
const T_POLYGON: u8 = 114; // prescription polygons, v1
const T_PRODUCT: u8 = 140; // product, v4

/// Product form.
const FORM_SOLID: u8 = 1;
const FORM_LIQUID: u8 = 2;
const FORM_SEED: u8 = 4;
const FORM_BULK_SEED: u8 = 5;
/// Product usage.
const USAGE_GENERIC: u8 = 0;
const USAGE_FERTILIZER: u8 = 2;
const USAGE_SEED: u8 = 7;

pub fn write(rx: &NativeRx) -> Result<NativeOutput, String> {
    // Record dates are in local time.
    let ts = jiff::Timestamp::now();
    let tz = jiff::tz::TimeZone::system();
    let dt = tz.to_datetime(ts);
    let date = [
        (dt.year() - 1970).clamp(0, 255) as u8,
        dt.month() as u8,
        dt.day() as u8,
        dt.hour() as u8,
        dt.minute() as u8,
        dt.second() as u8,
    ];
    // SUIDs count milliseconds since 2000-01-01, local time.
    let local_ms = ts.as_millisecond() + i64::from(tz.to_offset(ts).seconds()) * 1000;
    write_with_clock(rx, date, local_ms - 946_684_800_000)
}

/// Product translated into what the monitor stores.
struct Input {
    form: u8,
    usage: u8,
    /// Factor from the profile unit to the internal one (per m²).
    to_m2: f64,
    label: &'static str,
}

fn input_for(p: &NativeProduct) -> Result<Input, String> {
    let u = p.unit.trim().to_lowercase().replace(' ', "");
    let input = match (p.kind, u.as_str()) {
        (NativeKind::Seed, "sem/ha") => Input { form: FORM_SEED, usage: USAGE_SEED, to_m2: 1e-4, label: "SEM" },
        (NativeKind::Seed, "milessem/ha") => Input { form: FORM_SEED, usage: USAGE_SEED, to_m2: 1e-1, label: "SEM" },
        // Wheat, broadcast soybean...: seed by mass (bulk seed).
        (NativeKind::Seed, "kg/ha") => {
            Input { form: FORM_BULK_SEED, usage: USAGE_SEED, to_m2: 1e-4, label: "SEM" }
        }
        (NativeKind::Other, "kg/ha") => {
            Input { form: FORM_SOLID, usage: USAGE_FERTILIZER, to_m2: 1e-4, label: "FERT" }
        }
        (_, "l/ha") => Input { form: FORM_LIQUID, usage: USAGE_GENERIC, to_m2: 1e-4, label: "LIQ" },
        _ => {
            return Err(format!(
                "\"{}\" came in \"{}\": the .cn1 card takes seed in sem/ha and everything else in kg/ha or l/ha",
                p.name, p.unit
            ))
        }
    };
    Ok(input)
}

/// Rate in the profile unit → the monitor's u32 (value per m² × 10⁷).
fn raw_rate(v: f64, input: &Input, product: &str) -> Result<u32, String> {
    if !v.is_finite() || v < 0.0 {
        return Err(format!("invalid rate for \"{product}\": {v}"));
    }
    let raw = (v * input.to_m2 * RATE_SCALE).round();
    if raw > f64::from(u32::MAX) {
        return Err(format!("rate {v} of \"{product}\" does not fit in the .cn1 card (maximum ≈ 429 per m²)"));
    }
    Ok(raw as u32)
}

pub(crate) fn write_with_clock(rx: &NativeRx, date: [u8; 6], ms_2000: i64) -> Result<NativeOutput, String> {
    let mut out = NativeOutput::default();
    if rx.products.is_empty() {
        return Err("the prescription has no products".into());
    }
    let inputs = rx.products.iter().map(input_for).collect::<Result<Vec<_>, _>>()?;
    let default_mode = rx.params.get("dosis_defecto").map(|s| s.trim()).unwrap_or("cero");
    if !matches!(default_mode, "cero" | "minima" | "maxima") {
        return Err(format!("\"dosis_defecto\" must be cero, minima or maxima (got \"{default_mode}\")"));
    }

    let field = ascii_name(if rx.name.trim().is_empty() { "LOTE" } else { rx.name }, NAME_LEN);
    let grower = ascii_name(param_text(rx, "cliente", "BONCONVERTER"), NAME_LEN);
    let farm = ascii_name(param_text(rx, "campo", "CAMPO"), NAME_LEN);

    // Geometry: one ring without holes and with at most 2000 points per
    // polygon, shared by all products.
    let mut geo: Vec<Vec<Ring>> = Vec::with_capacity(rx.zones.len());
    let (mut holes_joined, mut max_tol) = (0usize, 0.0f64);
    for z in rx.zones {
        let mut rings = Vec::new();
        for p in &z.polygons {
            let (ring, holes, tol) = single_ring(p)?;
            holes_joined += holes;
            max_tol = max_tol.max(tol);
            if let Some(r) = ring {
                rings.push(r);
            }
        }
        geo.push(rings);
    }
    if holes_joined > 0 {
        out.warnings.push(format!(
            "{holes_joined} holes joined to the outer boundary with a zero-width bridge (the .cn1 card does not support polygons with holes)"
        ));
    }
    if max_tol > 0.0 {
        out.warnings.push(format!(
            "some polygons had more than {MAX_POINTS} points and were simplified (maximum deviation ≈ {max_tol:.1} m)"
        ));
    }

    let mut suids = Suids::new(ms_2000);
    let card = suids.next();
    let id_index = suids.next();
    let id_grower = suids.next();
    let id_farm = suids.next();
    let id_field = suids.next();
    let root = format!("{card}.cn1");
    let farm_dir = format!("{root}/shared/{id_farm}.fmd");
    let field_dir = format!("{farm_dir}/{id_field}.fld");
    let empty = [0u8; 8];

    let mut products = Vec::new();
    // Repeated labels (two fertilizers) → FERT1, FERT2.
    let mut labels: Vec<String> = inputs.iter().map(|i| i.label.to_string()).collect();
    for i in 0..labels.len() {
        let base = inputs[i].label;
        if inputs.iter().filter(|o| o.label == base).count() > 1 {
            let n = inputs[..=i].iter().filter(|o| o.label == base).count();
            labels[i] = format!("{base}{n}");
        }
    }

    for (i, (p, input)) in rx.products.iter().zip(&inputs).enumerate() {
        let mut polygons: Vec<(u32, &Ring)> = Vec::new();
        let mut rates: Vec<u32> = Vec::new();
        for (z, rings) in rx.zones.iter().zip(&geo) {
            let Some(Some(v)) = z.rates.get(i) else { continue };
            let raw = raw_rate(*v, input, &p.name)?;
            rates.push(raw);
            polygons.extend(rings.iter().map(|r| (raw, r)));
        }
        if polygons.is_empty() {
            out.warnings.push(format!("\"{}\" has no rate in any zone: not exported", p.name));
            continue;
        }
        if polygons.len() >= MAX_POLYGONS {
            return Err(format!(
                "\"{}\" ended up with {} polygons and a vector .cn1 card allows fewer than {MAX_POLYGONS}: smooth the map or merge more zones",
                p.name,
                polygons.len()
            ));
        }
        let default_rate = match default_mode {
            "minima" => rates.iter().copied().min().unwrap_or(0),
            "maxima" => rates.iter().copied().max().unwrap_or(0),
            _ => 0,
        };

        let id_product = suids.next();
        let id_rx = suids.next();
        let product_name = ascii_name(if p.name.trim().is_empty() { &labels[i] } else { &p.name }, NAME_LEN);
        products.extend(record(T_PRODUCT, 4, id_product.as_bytes(), &empty, &date, &product_body(&product_name, input)));

        // Origin: whole degrees (truncated) of the first point of the first
        // polygon.
        let (lon0, lat0) = polygons[0].1[0];
        let (o_lat, o_lon) = (lat0.trunc(), lon0.trunc());

        let field_len = NAME_LEN.saturating_sub(labels[i].len() + 1);
        let rx_name = format!("{} {}", cut(&field, field_len), labels[i]);
        let mut prs = Vec::with_capacity(42);
        prs.extend(name_field(&rx_name));
        prs.push(0); // prescription type: polygons
        prs.push(input.form);
        prs.push(0); // overlapping zones: weighted average
        prs.push(0); // outside the zones: zero
        prs.extend(default_rate.to_le_bytes());
        prs.extend((o_lat as i16).to_le_bytes());
        prs.extend((o_lon as i16).to_le_bytes());
        prs.extend((polygons.len() as u32).to_le_bytes());
        prs.extend(id_product.as_bytes());
        out.files.push(OutFile {
            rel_path: format!("{field_dir}/{id_rx}.prs"),
            bytes: record(T_PRESCRIPTION, 3, id_rx.as_bytes(), id_field.as_bytes(), &date, &prs),
        });

        let mut prp = Vec::new();
        for (k, (raw, ring)) in polygons.iter().enumerate() {
            let mut c = Vec::with_capacity(6 + ring.len() * 8);
            c.extend(raw.to_le_bytes());
            c.extend((ring.len() as u16).to_le_bytes());
            for &(lon, lat) in ring.iter() {
                c.extend(coord(lat, o_lat)?.to_le_bytes());
                c.extend(coord(lon, o_lon)?.to_le_bytes());
            }
            // Each polygon's "SUID" is its sequence number (u32).
            let mut id = [0u8; 8];
            id[..4].copy_from_slice(&(k as u32).to_le_bytes());
            prp.extend(record(T_POLYGON, 1, &id, id_field.as_bytes(), &date, &c));
        }
        out.files.push(OutFile { rel_path: format!("{field_dir}/{id_rx}.prp"), bytes: prp });
    }
    if products.is_empty() {
        return Err("no product has rates: there is nothing to export".into());
    }

    // Index: "not archived" + origin "DSKTP" (desktop).
    let mut index = vec![0u8];
    index.extend(b"DSKTP");
    let mut files = vec![
        OutFile { rel_path: format!("{root}/index.vy1"), bytes: record(T_INDEX, 1, id_index.as_bytes(), &empty, &date, &index) },
        OutFile {
            rel_path: format!("{root}/shared/growers.gws"),
            bytes: record(T_GROWER, 2, id_grower.as_bytes(), &empty, &date, &name_field(&grower)),
        },
    ];
    let mut fms = name_field(&farm);
    fms.extend(id_grower.as_bytes());
    fms.extend(name_field(&grower));
    files.push(OutFile {
        rel_path: format!("{root}/shared/{id_farm}.fms"),
        bytes: record(T_FARM, 2, id_farm.as_bytes(), id_grower.as_bytes(), &date, &fms),
    });
    let mut fls = name_field(&field);
    fls.extend(0u32.to_le_bytes()); // area × 10: left at 0 (the monitor fills it in)
    files.push(OutFile {
        rel_path: format!("{farm_dir}/{id_field}.fls"),
        bytes: record(T_FIELD, 3, id_field.as_bytes(), id_farm.as_bytes(), &date, &fls),
    });
    files.push(OutFile { rel_path: format!("{root}/shared/products.pds"), bytes: products });
    // Empty tables that a complete card also carries.
    for empty_table in ["containers.cns", "markers.mks", "operators.ops", "tags.tgs", "transports.tps"] {
        files.push(OutFile { rel_path: format!("{root}/shared/{empty_table}"), bytes: Vec::new() });
    }
    files.append(&mut out.files);
    out.files = files;
    out.warnings.push(format!(
        "copy the whole {root} folder to the root of the USB drive: there must be no other .cn1 folder (archive the monitor's data first)"
    ));
    Ok(out)
}

fn param_text<'a>(rx: &'a NativeRx, id: &str, def: &'a str) -> &'a str {
    match rx.params.get(id).map(|s| s.trim()) {
        Some(s) if !s.is_empty() => s,
        _ => def,
    }
}

/// `CNH1` record: 33-byte header + body, with the checksum filled in.
fn record(kind: u8, version: u8, id: &[u8], parent: &[u8], date: &[u8; 6], body: &[u8]) -> Vec<u8> {
    let mut r = Vec::with_capacity(33 + body.len());
    r.extend(b"CNH1");
    r.extend((body.len() as u32).to_le_bytes());
    r.push(0); // checksum, filled in below
    r.push(kind);
    r.push(version);
    let mut eight = [0u8; 8];
    eight[..id.len().min(8)].copy_from_slice(&id[..id.len().min(8)]);
    r.extend(eight);
    let mut eight = [0u8; 8];
    eight[..parent.len().min(8)].copy_from_slice(&parent[..parent.len().min(8)]);
    r.extend(eight);
    r.extend(date);
    r.extend(body);
    r[8] = r[9..].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    r
}

/// Product body, version 4 (163 bytes), with the values a new product
/// carries.
fn product_body(name: &str, input: &Input) -> Vec<u8> {
    let mut c = vec![0u8; 163];
    c[..18].copy_from_slice(&name_field(name));
    c[18] = input.form;
    c[19] = input.usage;
    // Unit codes by form (bytes 75, 76 and 94): liquid 0/0/0, seed
    // 16/32/16, plants 16/48/16, everything else 16/16/16.
    let (u75, u76, u94) = match input.form {
        FORM_LIQUID => (0, 0, 0),
        FORM_SEED => (16, 32, 16),
        3 => (16, 48, 16),
        _ => (16, 16, 16),
    };
    c[75] = u75;
    c[76] = u76;
    c[94] = u94;
    c[81..85].copy_from_slice(&10_000_000u32.to_le_bytes());
    c[99..103].copy_from_slice(&10_000u32.to_le_bytes());
    c
}

/// Offset from the origin in 10⁻⁸ degrees: the difference is rounded to 8
/// decimals (ties to even) and then truncated to an integer.
fn coord(v: f64, origin: f64) -> Result<i32, String> {
    let d = ((v - origin) * COORD_SCALE).round_ties_even() / COORD_SCALE;
    let r = d / (1.0 / COORD_SCALE);
    if !r.is_finite() || r.abs() > f64::from(i32::MAX) {
        return Err(format!("coordinate out of range: {v} (is the map in WGS84 degrees?)"));
    }
    Ok(r as i32)
}

/// 18-byte name, zero-padded.
fn name_field(s: &str) -> Vec<u8> {
    let mut b = vec![0u8; 18];
    let s = cut(s, NAME_LEN);
    b[..s.len()].copy_from_slice(s.as_bytes());
    b
}

fn cut(s: &str, n: usize) -> &str {
    // Only ASCII by now: cutting by bytes is safe.
    s.get(..s.len().min(n)).unwrap_or(s).trim_end()
}

/// Printable ASCII (the monitor does not use UTF-8): strips accents and
/// replaces anything else with `_`.
fn ascii_name(s: &str, max: usize) -> String {
    let mut o = String::new();
    for ch in s.trim().chars() {
        let c = match ch {
            'á' | 'à' | 'ä' | 'â' => 'a',
            'é' | 'è' | 'ë' | 'ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' => 'u',
            'Á' | 'À' | 'Ä' | 'Â' => 'A',
            'É' | 'È' | 'Ë' | 'Ê' => 'E',
            'Í' | 'Ì' | 'Ï' | 'Î' => 'I',
            'Ó' | 'Ò' | 'Ö' | 'Ô' => 'O',
            'Ú' | 'Ù' | 'Ü' | 'Û' => 'U',
            'ñ' => 'n',
            'Ñ' => 'N',
            c if c.is_ascii_graphic() || c == ' ' => c,
            _ => '_',
        };
        o.push(c);
    }
    o.truncate(max);
    let o = o.trim_end().to_string();
    if o.is_empty() {
        "_".into()
    } else {
        o
    }
}

/// SUID generator. A SUID is 8 base-36 characters built from v =
/// milliseconds since 2000-01-01 local time (strictly increasing within a
/// card): `hi = 26911744 + (v >> 15)` in 5 digits and `lo = v & 0x7FFF` in
/// 3, each with the least significant digit first.
struct Suids {
    prev: i64,
}

impl Suids {
    fn new(ms_2000: i64) -> Self {
        Suids { prev: ms_2000.max(1) - 1 }
    }

    fn next(&mut self) -> String {
        self.prev += 1;
        let v = (self.prev % 1_099_511_627_775) as u64;
        let mut s = base36(26_911_744 + (v >> 15), 5);
        s.push_str(&base36(v & 0x7FFF, 3));
        s
    }
}

fn base36(mut v: u64, digits: usize) -> String {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    let mut s = String::with_capacity(digits);
    for _ in 0..digits {
        s.push(ALPHABET[(v % 36) as usize] as char);
        v /= 36;
    }
    s
}

// ---------------------------------------------------------------------------
// Geometry: one ring per polygon, without holes and with at most 2000 points.

/// Returns the closed ring (lon, lat), the number of holes joined and the
/// simplification tolerance used (m, 0 if none was needed).
fn single_ring(p: &Polygon) -> Result<(Option<Ring>, usize, f64), String> {
    let outer = open(&p.outer);
    if outer.len() < 3 {
        return Ok((None, 0, 0.0));
    }
    let holes: Vec<Ring> = p.holes.iter().map(|h| open(h)).filter(|h| h.len() >= 3).collect();

    // Local projection in metres, for simplifying and for the bridges.
    let lat0 = outer[0].1.to_radians().cos();
    let m_lat = 111_320.0;
    let m_lon = m_lat * lat0;
    let to_m = |r: &Ring| -> Vec<(f64, f64)> { r.iter().map(|&(x, y)| (x * m_lon, y * m_lat)).collect() };
    let mut ext = to_m(&outer);
    let mut hs: Vec<Vec<(f64, f64)>> = holes.iter().map(to_m).collect();

    let total = |e: &[(f64, f64)], hs: &[Vec<(f64, f64)>]| e.len() + hs.iter().map(|h| h.len() + 2).sum::<usize>() + 1;
    let mut tol = 0.0;
    if total(&ext, &hs) > MAX_POINTS {
        let (e0, h0) = (ext.clone(), hs.clone());
        tol = 0.05;
        loop {
            ext = simplify(&e0, tol);
            hs = h0.iter().map(|h| simplify(h, tol)).collect();
            if total(&ext, &hs) <= MAX_POINTS {
                break;
            }
            tol *= 1.5;
            if tol > 50.0 {
                return Err(format!("a polygon has {} points and could not be reduced to {MAX_POINTS}", total(&e0, &h0)));
            }
        }
    }

    // Outer ring counter-clockwise, holes clockwise: that way the bridge
    // does not cross itself.
    if area2(&ext) < 0.0 {
        ext.reverse();
    }
    for h in &mut hs {
        if area2(h) > 0.0 {
            h.reverse();
        }
    }
    let n_holes = hs.len();
    // As earcut does: rightmost hole first.
    hs.sort_by(|a, b| max_x(b).total_cmp(&max_x(a)));
    for i in 0..hs.len() {
        let (hole, rest) = (&hs[i], &hs[i + 1..]);
        ext = join_hole(&ext, hole, rest);
    }
    let mut ring: Ring = ext.iter().map(|&(x, y)| (x / m_lon, y / m_lat)).collect();
    ring.push(ring[0]);
    Ok((Some(ring), n_holes, tol))
}

/// Without the closing point or consecutive repeated points.
fn open(r: &[(f64, f64)]) -> Ring {
    let mut o: Ring = Vec::with_capacity(r.len());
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

fn area2(r: &[(f64, f64)]) -> f64 {
    let n = r.len();
    (0..n).map(|i| r[i].0 * r[(i + 1) % n].1 - r[(i + 1) % n].0 * r[i].1).sum()
}

fn max_x(r: &[(f64, f64)]) -> f64 {
    r.iter().map(|p| p.0).fold(f64::MIN, f64::max)
}

/// Joins the hole to the outer ring with a zero-width bridge: from the
/// hole's rightmost vertex to the nearest outer vertex that is "visible"
/// (the segment crosses no edge and its midpoint lies inside the polygon).
fn join_hole(ext: &[(f64, f64)], hole: &[(f64, f64)], others: &[Vec<(f64, f64)>]) -> Vec<(f64, f64)> {
    let hi = (0..hole.len()).max_by(|&a, &b| hole[a].0.total_cmp(&hole[b].0)).unwrap_or(0);
    let h = hole[hi];
    let mut candidates: Vec<usize> = (0..ext.len()).collect();
    candidates.sort_by(|&a, &b| d2(ext[a], h).total_cmp(&d2(ext[b], h)));
    let rings: Vec<&[(f64, f64)]> =
        std::iter::once(ext).chain(std::iter::once(hole)).chain(others.iter().map(Vec::as_slice)).collect();
    let visible = |v: (f64, f64)| -> bool {
        for r in &rings {
            let n = r.len();
            for k in 0..n {
                let (a, b) = (r[k], r[(k + 1) % n]);
                if a == h || b == h || a == v || b == v {
                    continue;
                }
                if segments_touch(h, v, a, b) {
                    return false;
                }
            }
        }
        let m = ((h.0 + v.0) / 2.0, (h.1 + v.1) / 2.0);
        inside(m, ext) && !inside(m, hole) && !others.iter().any(|o| inside(m, o))
    };
    let vi = candidates.iter().copied().find(|&c| visible(ext[c])).unwrap_or(candidates[0]);

    let mut o = Vec::with_capacity(ext.len() + hole.len() + 2);
    o.extend_from_slice(&ext[..=vi]);
    o.extend((0..hole.len()).map(|k| hole[(hi + k) % hole.len()]));
    o.push(h);
    o.push(ext[vi]);
    o.extend_from_slice(&ext[vi + 1..]);
    o
}

fn d2(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)
}

fn orient(a: (f64, f64), b: (f64, f64), c: (f64, f64)) -> f64 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn on_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> bool {
    p.0 >= a.0.min(b.0) && p.0 <= a.0.max(b.0) && p.1 >= a.1.min(b.1) && p.1 <= a.1.max(b.1)
}

/// Segments pq and ab touch (including touching an endpoint or overlapping).
fn segments_touch(p: (f64, f64), q: (f64, f64), a: (f64, f64), b: (f64, f64)) -> bool {
    let (o1, o2, o3, o4) = (orient(p, q, a), orient(p, q, b), orient(a, b, p), orient(a, b, q));
    if ((o1 > 0.0 && o2 < 0.0) || (o1 < 0.0 && o2 > 0.0)) && ((o3 > 0.0 && o4 < 0.0) || (o3 < 0.0 && o4 > 0.0)) {
        return true;
    }
    (o1 == 0.0 && on_segment(a, p, q))
        || (o2 == 0.0 && on_segment(b, p, q))
        || (o3 == 0.0 && on_segment(p, a, b))
        || (o4 == 0.0 && on_segment(q, a, b))
}

fn inside(p: (f64, f64), r: &[(f64, f64)]) -> bool {
    let mut is_in = false;
    let n = r.len();
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = r[i];
        let (xj, yj) = r[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            is_in = !is_in;
        }
        j = i;
    }
    is_in
}

/// Douglas-Peucker on an open ring (metres), keeping at least 3 points so
/// small holes are not lost.
fn simplify(r: &[(f64, f64)], tol: f64) -> Vec<(f64, f64)> {
    let n = r.len();
    if n <= 4 {
        return r.to_vec();
    }
    // Split at point 0 and at the point farthest from it.
    let far = (1..n).max_by(|&a, &b| d2(r[0], r[a]).total_cmp(&d2(r[0], r[b]))).unwrap_or(n / 2);
    let mut keep = vec![false; n + 1];
    keep[0] = true;
    keep[far] = true;
    keep[n] = true;
    let pts: Vec<(f64, f64)> = r.iter().copied().chain(std::iter::once(r[0])).collect();
    let mut stack = vec![(0usize, far), (far, n)];
    while let Some((i, j)) = stack.pop() {
        if j <= i + 1 {
            continue;
        }
        let (mut kmax, mut dmax) = (i, -1.0);
        for k in i + 1..j {
            let d = seg_dist(pts[k], pts[i], pts[j]);
            if d > dmax {
                dmax = d;
                kmax = k;
            }
        }
        if dmax > tol {
            keep[kmax] = true;
            stack.push((i, kmax));
            stack.push((kmax, j));
        }
    }
    let mut o: Vec<(f64, f64)> = (0..n).filter(|&k| keep[k]).map(|k| r[k]).collect();
    if o.len() < 3 {
        // A third point: the one farthest from the line between the two kept.
        let k = (1..n)
            .filter(|&k| k != far)
            .max_by(|&a, &b| seg_dist(r[a], r[0], r[far]).total_cmp(&seg_dist(r[b], r[0], r[far])))
            .unwrap_or(1);
        let mut idx = vec![0, far, k];
        idx.sort_unstable();
        o = idx.into_iter().map(|k| r[k]).collect();
    }
    o
}

fn seg_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    if l2 == 0.0 {
        return d2(p, a).sqrt();
    }
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0);
    d2(p, (a.0 + t * dx, a.1 + t * dy)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// 2026-12-03 18:30:25 and its equivalent in ms since 2000.
    const DATE: [u8; 6] = [56, 12, 3, 18, 30, 25];
    const MS: i64 = 849_637_825_000;

    fn params() -> BTreeMap<String, String> {
        PARAMS.iter().map(|p| (p.id.to_string(), p.default.to_string())).collect()
    }

    fn square(x0: f64, y0: f64, side: f64) -> Polygon {
        Polygon {
            outer: vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side), (x0, y0)],
            holes: vec![],
        }
    }

    /// Records of a file: (type, version, id, parent, body), checking the
    /// magic, length and checksum.
    fn records(b: &[u8]) -> Vec<(u8, u8, Vec<u8>, Vec<u8>, Vec<u8>)> {
        let mut o = 0;
        let mut v = Vec::new();
        while o < b.len() {
            assert_eq!(&b[o..o + 4], b"CNH1");
            let len = u32::from_le_bytes(b[o + 4..o + 8].try_into().unwrap()) as usize;
            let end = o + 33 + len;
            let ck = b[o + 9..end].iter().fold(0u8, |a, &x| a.wrapping_add(x));
            assert_eq!(ck, b[o + 8], "checksum");
            v.push((b[o + 9], b[o + 10], b[o + 11..o + 19].to_vec(), b[o + 19..o + 27].to_vec(), b[o + 33..end].to_vec()));
            o = end;
        }
        v
    }

    fn file<'a>(o: &'a NativeOutput, ext: &str) -> &'a OutFile {
        o.files.iter().find(|f| f.rel_path.ends_with(ext)).unwrap_or_else(|| panic!("missing {ext}"))
    }

    #[test]
    fn checksum_and_header_match_reference() {
        // Reference growers.gws record for grower "BONCONV".
        let r = record(T_GROWER, 2, b"C3KGVI2I", &[0; 8], &DATE, &name_field("BONCONV"));
        let expected: Vec<u8> = vec![
            0x43, 0x4e, 0x48, 0x31, 0x12, 0, 0, 0, 0xee, 0x25, 0x02, 0x43, 0x33, 0x4b, 0x47, 0x56, 0x49, 0x32, 0x49, 0, 0, 0,
            0, 0, 0, 0, 0, 0x38, 0x0c, 0x03, 0x12, 0x1e, 0x19, 0x42, 0x4f, 0x4e, 0x43, 0x4f, 0x4e, 0x56, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 0, 0,
        ];
        assert_eq!(r, expected);
    }

    #[test]
    fn suid_generation() {
        let mut s = Suids::new(0x1234_5678);
        let a = s.next();
        assert_eq!(a.len(), 8);
        assert!(a.bytes().all(|c| c.is_ascii_digit() || c.is_ascii_uppercase()));
        assert_ne!(a, s.next());
        // A card created on 2026-12-03 at 18:30 (local time) has SUIDs
        // starting with "C3KGV": hi = 26911744 + v >> 15, least significant
        // digit first.
        assert!(Suids::new(MS).next().starts_with("C3KGV"));
        assert_eq!(base36(36, 3), "010");
    }

    #[test]
    fn coordinates_and_rates() {
        // lat -38.3750132 with origin -38 → -37501320 (0xFDC3C678).
        assert_eq!(coord(-38.3750132, -38.0).unwrap(), -37_501_320);
        assert_eq!(coord(-58.1455233, -58.0).unwrap(), -14_552_330);
        let seed = input_for(&NativeProduct { name: "S".into(), unit: "sem/ha".into(), kind: NativeKind::Seed }).unwrap();
        assert_eq!(raw_rate(46_000.0, &seed, "S").unwrap(), 46_000_000); // 4.6 seeds/m²
        let fert = input_for(&NativeProduct { name: "F".into(), unit: "kg/ha".into(), kind: NativeKind::Other }).unwrap();
        assert_eq!(raw_rate(120.0, &fert, "F").unwrap(), 120_000); // 0.012 kg/m²
        assert!(input_for(&NativeProduct { name: "S".into(), unit: "sem/m".into(), kind: NativeKind::Seed }).is_err());
    }

    #[test]
    fn full_card_two_products() {
        let prods = vec![
            NativeProduct { name: "Seed".into(), unit: "sem/ha".into(), kind: NativeKind::Seed },
            NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ];
        let zones = vec![
            NativeZone { polygons: vec![square(-60.0, -34.0, 0.001)], rates: vec![Some(70_000.0), Some(100.0)] },
            NativeZone { polygons: vec![square(-59.999, -34.0, 0.001)], rates: vec![Some(80_000.0), None] },
        ];
        let p = params();
        let o = write_with_clock(&NativeRx { name: "Field 12", products: &prods, zones: &zones, params: &p }, DATE, MS).unwrap();
        let root = o.files[0].rel_path.split('/').next().unwrap().to_string();
        assert!(root.ends_with(".cn1") && root.len() == 12, "{root}");
        assert!(o.files.iter().all(|f| f.rel_path.starts_with(&root)));
        assert_eq!(o.files.iter().filter(|f| f.rel_path.ends_with(".prs")).count(), 2);

        let idx = records(&file(&o, "index.vy1").bytes);
        assert_eq!(idx[0].4, b"\0DSKTP");
        let prod = records(&file(&o, "products.pds").bytes);
        assert_eq!(prod.len(), 2);
        assert_eq!((prod[0].4[18], prod[0].4[19], prod[0].4[76]), (FORM_SEED, USAGE_SEED, 32));
        assert_eq!((prod[1].4[18], prod[1].4[19], prod[1].4[76]), (FORM_SOLID, USAGE_FERTILIZER, 16));

        let prs: Vec<_> = o.files.iter().filter(|f| f.rel_path.ends_with(".prs")).collect();
        let r0 = &records(&prs[0].bytes)[0];
        assert_eq!(&r0.4[..12], b"Field 12 SEM");
        assert_eq!(i16::from_le_bytes([r0.4[26], r0.4[27]]), -34);
        assert_eq!(i16::from_le_bytes([r0.4[28], r0.4[29]]), -60);
        assert_eq!(u32::from_le_bytes(r0.4[30..34].try_into().unwrap()), 2);
        assert_eq!(&r0.4[34..42], prod[0].2.as_slice()); // product SUID
        let r1 = &records(&prs[1].bytes)[0];
        assert_eq!(u32::from_le_bytes(r1.4[30..34].try_into().unwrap()), 1); // the zone without a rate is left out

        let prp = records(&file(&o, ".prp").bytes);
        assert_eq!(prp.len(), 2);
        assert_eq!(u32::from_le_bytes(prp[0].4[..4].try_into().unwrap()), 70_000_000);
        assert_eq!(u32::from_le_bytes(prp[1].2[..4].try_into().unwrap()), 1); // id = sequence number
        assert_eq!(u16::from_le_bytes([prp[0].4[4], prp[0].4[5]]), 5); // closed
    }

    #[test]
    fn hole_is_bridged_and_covers_the_same_area() {
        let mut p = square(-60.0, -34.0, 0.01);
        p.holes.push(vec![(-59.996, -33.996), (-59.994, -33.996), (-59.994, -33.994), (-59.996, -33.994)]);
        let (a, n, tol) = single_ring(&p).unwrap();
        let a = a.unwrap();
        assert_eq!((n, tol), (1, 0.0));
        assert_eq!(a.len(), 5 + 4 + 2);
        let ab = &a[..a.len() - 1];
        // Probe points: inside the hole → outside; on the ring → inside.
        assert!(!inside((-59.995, -33.995), ab));
        assert!(inside((-59.999, -33.999), ab));
        assert!(inside((-59.991, -33.995), ab));
        assert!(inside((-59.995, -33.991), ab));
    }

    #[test]
    fn simplifies_above_2000_points() {
        let n = 3000;
        let outer: Ring = (0..n)
            .map(|i| {
                let t = i as f64 / n as f64 * std::f64::consts::TAU;
                (-60.0 + 0.01 * t.cos(), -34.0 + 0.01 * t.sin())
            })
            .collect();
        let (a, _, tol) = single_ring(&Polygon { outer, holes: vec![] }).unwrap();
        let a = a.unwrap();
        assert!(a.len() <= MAX_POINTS && tol > 0.0, "{} {tol}", a.len());
    }

    #[test]
    fn too_many_polygons_is_an_error() {
        let prods = vec![NativeProduct { name: "S".into(), unit: "sem/ha".into(), kind: NativeKind::Seed }];
        let zones = vec![NativeZone {
            polygons: (0..MAX_POLYGONS).map(|i| square(-60.0 + i as f64 * 0.001, -34.0, 0.0005)).collect(),
            rates: vec![Some(1.0)],
        }];
        let p = params();
        assert!(write_with_clock(&NativeRx { name: "L", products: &prods, zones: &zones, params: &p }, DATE, MS).is_err());
    }

    #[test]
    fn ascii_names_of_18() {
        assert_eq!(ascii_name("Cañada Río Último Norte", 18), "Canada Rio Ultimo");
        assert_eq!(name_field("North_Paddock_12_B").len(), 18);
        assert_eq!(&name_field("North_Paddock_12_B")[17..], b"B");
    }

    // --- Real cards (set BONCONVERTER_SAMPLES; run with `--ignored`) -------

    /// Every path under `dir` (recursively, files or folders) with extension
    /// `ext`.
    fn find_by_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x.eq_ignore_ascii_case(ext)) {
                out.push(p.clone());
            }
            if p.is_dir() {
                find_by_ext(&p, ext, out);
            }
        }
    }

    fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                files_under(&p, out);
            } else {
                out.push(p);
            }
        }
    }

    /// Every `.cn1` card found under `BONCONVERTER_SAMPLES` has valid
    /// records, and each prescription has as many polygon records as it
    /// declares, each with a ring of at least 3 points.
    #[test]
    #[ignore]
    fn sample_cards_have_valid_records() {
        let Some(dir) = std::env::var_os("BONCONVERTER_SAMPLES").map(PathBuf::from) else { return };
        let mut cards = Vec::new();
        find_by_ext(&dir, "cn1", &mut cards);
        cards.retain(|p| p.is_dir());
        for card in &cards {
            let mut files = Vec::new();
            files_under(card, &mut files);
            for f in &files {
                let b = std::fs::read(f).unwrap();
                if b.len() >= 4 && &b[..4] == b"CNH1" {
                    records(&b);
                }
            }
            let (mut n_rx, mut n_polys) = (0usize, 0usize);
            let (mut min_rate, mut max_rate) = (u32::MAX, 0u32);
            for prs_path in files.iter().filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("prs"))) {
                let prs = records(&std::fs::read(prs_path).unwrap()).remove(0);
                assert_eq!(prs.0, T_PRESCRIPTION);
                let declared = u32::from_le_bytes(prs.4[30..34].try_into().unwrap()) as usize;
                let Ok(prp) = std::fs::read(prs_path.with_extension("prp")) else { continue };
                let polys = records(&prp);
                assert_eq!(polys.len(), declared, "polygon count");
                for p in &polys {
                    assert_eq!(p.0, T_POLYGON);
                    let rate = u32::from_le_bytes(p.4[..4].try_into().unwrap());
                    min_rate = min_rate.min(rate);
                    max_rate = max_rate.max(rate);
                    let n = u16::from_le_bytes([p.4[4], p.4[5]]) as usize;
                    assert!(n >= 3, "ring with {n} points");
                    assert!(p.4.len() >= 6 + 8 * n, "ring length");
                }
                n_rx += 1;
                n_polys += polys.len();
            }
            if n_polys > 0 {
                eprintln!("card: {n_rx} prescriptions, {n_polys} polygons, raw rates {min_rate}..{max_rate} (×10⁻⁷ per m²)");
            } else {
                eprintln!("card: no prescription polygons");
            }
        }
        eprintln!("{} cards checked", cards.len());
    }
}
