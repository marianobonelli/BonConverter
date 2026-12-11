//! Prescription for Verion Vcom 7.0 / Vcom 10.0: for each product, three
//! files with fixed names in the field folder (`<field>/product1.map`, `.dat`
//! and `.bmp`), as Verion's Agromapas 4.0 office software exports an
//! application map.
//!
//! It is a raster grid in WGS84 degrees with 0.0001° × 0.0001° cells
//! (≈ 11 m north-south × 9 m east-west at 34° S):
//!
//! - `productN.map`: ASCII text, CRLF lines:
//!   `[WGS84 Map]`, `MapName=`, `LatMin=`, `LatMax=`, `LonMin=`, `LonMax=`,
//!   `Width=` (columns), `Height=` (rows), `Size=` (Width·Height − 1) and
//!   `DefDose=` (average of the cells with data, truncated to 2 decimals).
//! - `productN.dat`: Width·Height little-endian `f32`, row by row starting
//!   from the **southern** one (LatMin) and each row from west to east. Cell
//!   (row r, column c) covers `[LatMin + r/10⁴, LatMin + (r+1)/10⁴)` ×
//!   `[LonMin + c/10⁴, …)`. `-1` = no data.
//! - `productN.bmp`: despite the extension it is an RGBA **PNG** of Width ×
//!   Height (one pixel per cell, north up) with a 6-class palette; it is the
//!   map preview.
//!
//! The layout was validated byte for byte against field files.
//!
//! Units: seed must arrive in **seeds per 10 m** (labelled "Semillas [s/10m]"
//! in Agromapas) and the rest (fertilizer, agrochemical) in kg/ha or l/ha, as
//! is. The monitor stores the rate as `f32`; rates are rounded to 2 decimals
//! before gridding.

use super::api::*;

pub const PARAMS: &[Param] = &[Param {
    id: "equipo",
    label: "Vcom software",
    unit: "",
    default: "siembra",
    choices: &[
        ("siembra", "Planter: Product 1 = seed, 2 and 3 = fertilizers"),
        ("orden", "Spreader or sprayer: products in prescription order"),
    ],
    help: "Sets which product number (product1, product2…) each input gets. In the Vcom planting software Product 1 is the seed (in seeds per 10 m) and 2 and 3 are fertilizers (kg/ha). In the fertilizing (FERTIL) or spraying software, Product 1 is the first input.",
}];

/// Cells per degree (the grid works with coordinates × 10⁴).
const SCALE: f64 = 10_000.0;
/// Empty cells left around the map (`Round(min·10⁴ − 2.5)` and
/// `Round(max·10⁴ + 2.5)` over the cell centres).
const MARGIN: i64 = 2;
/// The Vcom handles up to four products (P1…P4).
const MAX_PRODUCTS: usize = 4;
/// Safety limit: more than this is almost certainly a shapefile that is not
/// in degrees (or a field of tens of thousands of hectares).
const MAX_CELLS: usize = 20_000_000;
const NO_DATA: f32 = -1.0;
/// 0.0001° of latitude, in metres (approximate, only for the warning).
const M_PER_CELL: f64 = 11.132;

pub fn write(rx: &NativeRx) -> Result<NativeOutput, String> {
    let mut out = NativeOutput::default();
    if rx.products.is_empty() {
        return Err("the prescription has no products".into());
    }
    let field = if rx.name.trim().is_empty() { "Lote" } else { rx.name.trim() };

    let software = rx.params.get("equipo").map(|s| s.trim()).unwrap_or("siembra");
    let numbers = number_products(rx, software, &mut out.warnings)?;

    for (i, p) in rx.products.iter().enumerate() {
        if p.kind == NativeKind::Seed && !is_per_10m(&p.unit) {
            return Err(format!(
                "seed \"{}\" came in \"{}\": the Vcom needs it in seeds per 10 m",
                p.name, p.unit
            ));
        }
        for z in rx.zones {
            if let Some(Some(v)) = z.rates.get(i) {
                if !v.is_finite() || *v < 0.0 {
                    return Err(format!("invalid rate for \"{}\": {v}", p.name));
                }
            }
        }
    }

    let raster = Raster::from_zones(rx.zones)?;

    for &(idx, n) in &numbers {
        let p = &rx.products[idx];
        let values: Vec<Option<f64>> =
            rx.zones.iter().map(|z| z.rates.get(idx).copied().flatten().map(round2)).collect();
        let no_rate = values.iter().filter(|v| v.is_none()).count();
        if no_rate > 0 {
            out.warnings.push(format!(
                "\"{}\": {no_rate} zone(s) without a rate are left as \"no data\" (-1) in product{n}.",
                p.name
            ));
        }
        let map = raster
            .product_map(&values)
            .ok_or_else(|| format!("\"{}\" has no zone with a rate: product{n} can't be built", p.name))?;
        let base = format!("{field}/product{n}");
        out.files.push(OutFile { rel_path: format!("{base}.map"), bytes: map.map_txt(&map_name(&p.name)) });
        out.files.push(OutFile { rel_path: format!("{base}.dat"), bytes: map.dat() });
        out.files.push(OutFile { rel_path: format!("{base}.bmp"), bytes: map.png() });
        out.warnings.push(format!(
            "product{n} = \"{}\" ({}): grid of {} × {} cells of 0.0001° (≈ {:.0} × {:.0} m), default rate {}.",
            p.name,
            p.unit,
            map.width,
            map.height,
            M_PER_CELL,
            M_PER_CELL * map.lat_min().to_radians().cos(),
            fmt_num(map.def_dose()),
        ));
    }
    Ok(out)
}

/// File number (`productN`) of each product of the prescription:
/// `(index in rx.products, N)`.
fn number_products(rx: &NativeRx, software: &str, warnings: &mut Vec<String>) -> Result<Vec<(usize, usize)>, String> {
    let mut res = Vec::new();
    match software {
        "siembra" => {
            let seeds: Vec<usize> =
                (0..rx.products.len()).filter(|&i| rx.products[i].kind == NativeKind::Seed).collect();
            if seeds.len() > 1 {
                return Err("the Vcom planting software takes a single seed (Product 1)".into());
            }
            match seeds.first() {
                Some(&i) => res.push((i, 1)),
                None => warnings.push(
                    "There is no seed: Product 1 is left empty and the fertilizer goes as Product 2. If the Vcom runs the fertilizing software (FERTIL), choose \"Spreader or sprayer\".".into(),
                ),
            }
            let others = (0..rx.products.len()).filter(|&i| rx.products[i].kind != NativeKind::Seed);
            res.extend(others.zip(2..));
        }
        "orden" => res.extend((0..rx.products.len()).map(|i| (i, i + 1))),
        other => return Err(format!("unknown \"Vcom software\" option: \"{other}\"")),
    }
    if let Some(&(_, n)) = res.iter().find(|(_, n)| *n > MAX_PRODUCTS) {
        return Err(format!("the Vcom handles up to {MAX_PRODUCTS} products and {n} would be needed"));
    }
    Ok(res)
}

fn is_per_10m(unit: &str) -> bool {
    let u: String = unit.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    u.contains("10m") || u == "per_10m"
}

/// Each rate is rounded to 2 decimals before gridding.
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// `MapName`: Agromapas writes the DBF column name there (≤ 10 characters).
/// Here it is the input name, in ASCII and with the same maximum length.
fn map_name(input: &str) -> String {
    let clean: String = input
        .chars()
        .map(|c| match c {
            'á' | 'Á' => 'a',
            'é' | 'É' => 'e',
            'í' | 'Í' => 'i',
            'ó' | 'Ó' => 'o',
            'ú' | 'Ú' | 'ü' => 'u',
            'ñ' | 'Ñ' => 'n',
            c => c,
        })
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.'))
        .collect();
    let clean = clean.trim();
    if clean.is_empty() || clean.eq_ignore_ascii_case("-No asignado-") || clean.eq_ignore_ascii_case("No asignado") {
        return "Dosis".into();
    }
    clean.chars().take(10).collect::<String>().trim_end().to_string()
}

/// Number as written in the `.map`: the shortest representation that reads
/// back to the same value, with a decimal point.
fn fmt_num(v: f64) -> String {
    format!("{v}")
}

/// The global 0.0001° grid: which zone falls in each cell (by its centre).
struct Raster {
    /// Global index (coordinate · 10⁴, floor) of the first row/column.
    row0: i64,
    col0: i64,
    rows: usize,
    cols: usize,
    /// Zone of each cell (`-1` = none), row 0 = south.
    zone: Vec<i32>,
}

impl Raster {
    fn from_zones(zones: &[NativeZone]) -> Result<Raster, String> {
        let (mut xmin, mut xmax, mut ymin, mut ymax) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for z in zones {
            for p in &z.polygons {
                for &(x, y) in p.outer.iter().chain(p.holes.iter().flatten()) {
                    if !x.is_finite() || !y.is_finite() || x.abs() > 180.0 || y.abs() > 90.0 {
                        return Err(format!("coordinate out of range ({x}, {y}): the map must be in WGS84 degrees"));
                    }
                    xmin = xmin.min(x);
                    xmax = xmax.max(x);
                    ymin = ymin.min(y);
                    ymax = ymax.max(y);
                }
            }
        }
        if xmin > xmax {
            return Err("the prescription has no polygons".into());
        }
        let row0 = (ymin * SCALE).floor() as i64;
        let col0 = (xmin * SCALE).floor() as i64;
        let rows = ((ymax * SCALE).floor() as i64 - row0 + 1) as usize;
        let cols = ((xmax * SCALE).floor() as i64 - col0 + 1) as usize;
        if rows.saturating_mul(cols) > MAX_CELLS {
            return Err(format!(
                "the map takes {rows} × {cols} cells of 0.0001°: too large for the Vcom (is it in degrees?)"
            ));
        }
        let mut r = Raster { row0, col0, rows, cols, zone: vec![-1; rows * cols] };
        // Each record paints its cells in order; if two zones overlap, the
        // last one wins.
        for (zi, z) in zones.iter().enumerate() {
            for p in &z.polygons {
                r.paint(p, zi as i32);
            }
        }
        Ok(r)
    }

    /// Marks the cells whose centre falls inside the polygon (even-odd over
    /// all its rings: the exterior minus the holes).
    fn paint(&mut self, p: &Polygon, zone: i32) {
        let rings: Vec<&[(f64, f64)]> =
            std::iter::once(p.outer.as_slice()).chain(p.holes.iter().map(Vec::as_slice)).collect();
        let (ymin, ymax) = p.outer.iter().fold((f64::MAX, f64::MIN), |(a, b), &(_, y)| (a.min(y), b.max(y)));
        if ymin > ymax {
            return;
        }
        let g0 = ((ymin * SCALE).floor() as i64).max(self.row0);
        let g1 = ((ymax * SCALE).floor() as i64).min(self.row0 + self.rows as i64 - 1);
        let mut cuts: Vec<f64> = Vec::new();
        for g in g0..=g1 {
            let yc = (g as f64 + 0.5) / SCALE;
            cuts.clear();
            for ring in &rings {
                let n = ring.len();
                if n < 3 {
                    continue;
                }
                let mut j = n - 1;
                for i in 0..n {
                    let (xi, yi) = ring[i];
                    let (xj, yj) = ring[j];
                    if (yi > yc) != (yj > yc) {
                        cuts.push((xj - xi) * (yc - yi) / (yj - yi) + xi);
                    }
                    j = i;
                }
            }
            cuts.sort_by(f64::total_cmp);
            let row = (g - self.row0) as usize;
            for &[xa, xb] in cuts.as_chunks::<2>().0 {
                // Centres xc with xa <= xc < xb.
                let mut c = (xa * SCALE - 0.5).floor() as i64 - 1;
                while (c as f64 + 0.5) / SCALE < xa {
                    c += 1;
                }
                while (c as f64 + 0.5) / SCALE < xb {
                    let col = c - self.col0;
                    if col >= 0 && (col as usize) < self.cols {
                        self.zone[row * self.cols + col as usize] = zone;
                    }
                    c += 1;
                }
            }
        }
    }

    /// The grid of one product: cropped to the cells with a rate and with the
    /// 2-cell empty margin. `None` if no cell has a rate.
    fn product_map(&self, values: &[Option<f64>]) -> Option<ProductMap> {
        let value = |i: usize| -> Option<f64> {
            let z = self.zone[i];
            if z < 0 { None } else { values.get(z as usize).copied().flatten() }
        };
        let (mut r0, mut r1, mut c0, mut c1) = (usize::MAX, 0, usize::MAX, 0);
        for r in 0..self.rows {
            for c in 0..self.cols {
                if value(r * self.cols + c).is_some() {
                    r0 = r0.min(r);
                    r1 = r1.max(r);
                    c0 = c0.min(c);
                    c1 = c1.max(c);
                }
            }
        }
        if r0 == usize::MAX {
            return None;
        }
        let m = MARGIN as usize;
        let width = c1 - c0 + 1 + 2 * m;
        let height = r1 - r0 + 1 + 2 * m;
        let mut cells = vec![NO_DATA as f64; width * height];
        for r in r0..=r1 {
            for c in c0..=c1 {
                if let Some(v) = value(r * self.cols + c) {
                    cells[(r - r0 + m) * width + (c - c0 + m)] = v;
                }
            }
        }
        Some(ProductMap {
            row_min: self.row0 + r0 as i64 - MARGIN,
            col_min: self.col0 + c0 as i64 - MARGIN,
            width,
            height,
            cells,
        })
    }
}

/// A finished `productN`.
struct ProductMap {
    /// LatMin·10⁴ and LonMin·10⁴ (integers).
    row_min: i64,
    col_min: i64,
    width: usize,
    height: usize,
    /// Row 0 = south; `-1` = no data.
    cells: Vec<f64>,
}

impl ProductMap {
    fn lat_min(&self) -> f64 {
        self.row_min as f64 / SCALE
    }

    /// Average of the cells >= 0 (summed in order), truncated to 2 decimals.
    fn def_dose(&self) -> f64 {
        let (mut s, mut n) = (0.0f64, 0usize);
        for &v in &self.cells {
            if v >= 0.0 {
                s += v;
                n += 1;
            }
        }
        if n == 0 { 0.0 } else { (s / n as f64 * 100.0).floor() / 100.0 }
    }

    fn map_txt(&self, name: &str) -> Vec<u8> {
        let lines = [
            "[WGS84 Map]".to_string(),
            format!("MapName={name}"),
            format!("LatMin={}", fmt_num(self.row_min as f64 / SCALE)),
            format!("LatMax={}", fmt_num((self.row_min + self.height as i64) as f64 / SCALE)),
            format!("LonMin={}", fmt_num(self.col_min as f64 / SCALE)),
            format!("LonMax={}", fmt_num((self.col_min + self.width as i64) as f64 / SCALE)),
            format!("Width={}", self.width),
            format!("Height={}", self.height),
            format!("Size={}", self.width * self.height - 1),
            format!("DefDose={}", fmt_num(self.def_dose())),
        ];
        let mut s = String::new();
        for l in lines {
            s.push_str(&l);
            s.push_str("\r\n");
        }
        s.into_bytes()
    }

    /// One `f32` per cell, cells 0 … Size.
    fn dat(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(self.cells.len() * 4);
        for &v in &self.cells {
            b.extend_from_slice(&(v as f32).to_le_bytes());
        }
        b
    }

    /// Limits of the 6 colour classes: the lowest value above zero, the
    /// highest, and 5 even cuts in between.
    fn class_limits(&self) -> [f64; 7] {
        let mut min = 1_000_000.0f64;
        let mut max = 0.0f64;
        for &v in &self.cells {
            if v > 0.0 && v < min {
                min = v;
            }
            if v > max {
                max = v;
            }
        }
        if min == 1_000_000.0 {
            min = 0.0;
        }
        let mut l = [0.0; 7];
        for (i, x) in l.iter_mut().enumerate() {
            *x = if max == 0.0 { (3 + 2 * i) as f64 } else { min + i as f64 * (max - min) / 6.0 };
        }
        l
    }

    /// Preview: RGBA PNG, one pixel per cell, north up (the `.bmp` file holds
    /// PNG data despite its name).
    fn png(&self) -> Vec<u8> {
        let lim = self.class_limits();
        let mut raw = Vec::with_capacity(self.height * (self.width * 4 + 1));
        for y in 0..self.height {
            raw.push(0); // "None" filter
            let r = self.height - 1 - y;
            for c in 0..self.width {
                raw.extend_from_slice(&color(self.cells[r * self.width + c], &lim));
            }
        }
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&(self.width as u32).to_be_bytes());
        ihdr.extend_from_slice(&(self.height as u32).to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"sRGB", &[0]);
        chunk(&mut png, b"gAMA", &45_455u32.to_be_bytes());
        let mut phys = Vec::new();
        phys.extend_from_slice(&3779u32.to_be_bytes()); // 96 dpi
        phys.extend_from_slice(&3779u32.to_be_bytes());
        phys.push(1);
        chunk(&mut png, b"pHYs", &phys);
        chunk(&mut png, b"IDAT", &zlib(&raw));
        chunk(&mut png, b"IEND", &[]);
        png
    }
}

/// Preview palette and classes. No data = transparent.
fn color(v: f64, l: &[f64; 7]) -> [u8; 4] {
    const PALETTE: [[u8; 3]; 9] = [
        [128, 128, 128],
        [0, 128, 128],
        [0, 128, 0],
        [0, 255, 0],
        [255, 255, 0],
        [255, 128, 0],
        [255, 0, 0],
        [0, 0, 128],
        [255, 0, 128],
    ];
    if v < 0.0 {
        return [0, 0, 0, 0];
    }
    let i = if v == 0.0 {
        0
    } else if v >= 0.01 && v <= l[0] - 0.01 {
        7
    } else {
        (1..=6).find(|&k| v >= l[k - 1] && v <= l[k]).unwrap_or(8)
    };
    let [r, g, b] = PALETTE[i];
    [r, g, b, 255]
}

fn chunk(png: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    png.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = png.len();
    png.extend_from_slice(kind);
    png.extend_from_slice(data);
    let crc = crc32(&png[start..]);
    png.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(data: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// zlib stream with fixed-Huffman deflate and only distance-4 repeats (the
/// previous pixel): enough for an image with few flat colours.
fn zlib(data: &[u8]) -> Vec<u8> {
    let mut w = Bits::default();
    w.bytes.extend_from_slice(&[0x78, 0x01]);
    w.put(1, 1); // BFINAL
    w.put(1, 2); // BTYPE = 01 (fixed Huffman)
    let mut i = 0;
    while i < data.len() {
        let mut len = 0;
        if i >= 4 {
            while len < 258 && i + len < data.len() && data[i + len] == data[i + len - 4] {
                len += 1;
            }
        }
        if len >= 3 {
            w.length(len);
            w.put_rev(3, 5); // distance code 3 = distance 4, no extra bits
            i += len;
        } else {
            w.literal(data[i] as u16);
            i += 1;
        }
    }
    w.literal(256);
    if w.n > 0 {
        w.bytes.push(w.acc as u8);
    }
    let mut out = w.bytes;
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits {
    /// Raw bits, least significant first.
    fn put(&mut self, v: u32, n: u32) {
        self.acc |= v << self.n;
        self.n += n;
        while self.n >= 8 {
            self.bytes.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// Huffman code: written from the most significant bit to the least.
    fn put_rev(&mut self, code: u32, n: u32) {
        let mut r = 0;
        for k in 0..n {
            r |= ((code >> k) & 1) << (n - 1 - k);
        }
        self.put(r, n);
    }

    fn literal(&mut self, v: u16) {
        let v = v as u32;
        match v {
            0..=143 => self.put_rev(0x30 + v, 8),
            144..=255 => self.put_rev(0x190 + v - 144, 9),
            256..=279 => self.put_rev(v - 256, 7),
            _ => self.put_rev(0xC0 + v - 280, 8),
        }
    }

    fn length(&mut self, len: usize) {
        const BASE: [u16; 29] =
            [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
        const EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
        let k = (0..29).rev().find(|&k| BASE[k] as usize <= len).unwrap_or(0);
        self.literal(257 + k as u16);
        if EXTRA[k] > 0 {
            self.put((len - BASE[k] as usize) as u32, EXTRA[k] as u32);
        }
    }
}

fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &x in data {
        a = (a + x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Polygon {
        Polygon { outer: vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], holes: vec![] }
    }

    fn test_products() -> Vec<NativeProduct> {
        vec![
            NativeProduct { name: "Maíz".into(), unit: "sem/10m".into(), kind: NativeKind::Seed },
            NativeProduct { name: "MAP".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ]
    }

    fn params(software: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("equipo".to_string(), software.to_string())])
    }

    fn file<'a>(o: &'a NativeOutput, path: &str) -> &'a [u8] {
        &o.files.iter().find(|f| f.rel_path == path).unwrap_or_else(|| panic!("missing {path}")).bytes
    }

    fn read_map(b: &[u8]) -> BTreeMap<String, String> {
        String::from_utf8(b.to_vec())
            .unwrap()
            .split("\r\n")
            .filter_map(|l| l.split_once('=').map(|(k, v)| (k.to_string(), v.to_string())))
            .collect()
    }

    fn floats(b: &[u8]) -> Vec<f32> {
        b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
    }

    #[test]
    fn two_zones_south_and_north() {
        // 10 × 10 cells; the south half at 30.04 seeds/10m and the north at 35.
        let zones = vec![
            NativeZone { polygons: vec![rect(-60.0010, -34.0010, -60.0000, -34.0005)], rates: vec![Some(30.04), Some(100.0)] },
            NativeZone { polygons: vec![rect(-60.0010, -34.0005, -60.0000, -34.0000)], rates: vec![Some(35.0), Some(150.0)] },
        ];
        let prods = test_products();
        let p = params("siembra");
        let rx = NativeRx { name: "Lote 7", products: &prods, zones: &zones, params: &p };
        let o = write(&rx).unwrap();
        assert_eq!(o.files.len(), 6);
        let m = read_map(file(&o, "Lote 7/product1.map"));
        assert!(file(&o, "Lote 7/product1.map").starts_with(b"[WGS84 Map]\r\nMapName=Maiz\r\n"));
        assert_eq!(m["Width"], "14");
        assert_eq!(m["Height"], "14");
        assert_eq!(m["Size"], "195");
        assert_eq!(m["LatMin"], "-34.0012");
        assert_eq!(m["LatMax"], "-33.9998");
        assert_eq!(m["LonMin"], "-60.0012");
        assert_eq!(m["LonMax"], "-59.9998");
        // (30.04 + 35) / 2 = 32.52, but the floating-point sum gives
        // 32.519999… and DefDose is truncated: 32.51.
        assert_eq!(m["DefDose"], "32.51");
        let d = floats(file(&o, "Lote 7/product1.dat"));
        assert_eq!(d.len(), 14 * 14);
        // 2-cell no-data margin all around.
        assert!(d[..28].iter().all(|&v| v == -1.0));
        assert!(d[14 * 12..].iter().all(|&v| v == -1.0));
        // Row 2 (the first one with data) is the southern one.
        assert_eq!(d[2 * 14 + 1], -1.0);
        assert_eq!(d[2 * 14 + 2], 30.04f32);
        assert_eq!(d[11 * 14 + 11], 35.0);
        let m2 = read_map(file(&o, "Lote 7/product2.map"));
        assert_eq!(m2["DefDose"], "125");
        assert_eq!(&file(&o, "Lote 7/product2.bmp")[..4], b"\x89PNG");
    }

    #[test]
    fn hole_is_no_data_and_def_dose_truncates() {
        let mut p = rect(-60.0010, -34.0010, -60.0000, -34.0000);
        p.holes.push(vec![(-60.0006, -34.0006), (-60.0004, -34.0006), (-60.0004, -34.0004), (-60.0006, -34.0004)]);
        let zones = vec![NativeZone { polygons: vec![p], rates: vec![Some(10.0), Some(33.335)] }];
        let prods = test_products();
        let pm = params("siembra");
        let o = write(&NativeRx { name: "L", products: &prods, zones: &zones, params: &pm }).unwrap();
        let d = floats(file(&o, "L/product2.dat"));
        assert_eq!(d.iter().filter(|&&v| v >= 0.0).count(), 96);
        assert_eq!(d[(2 + 4) * 14 + 2 + 4], -1.0);
        assert_eq!(d[(2 + 4) * 14 + 2 + 3], 33.34f32); // rounded to 2 decimals
        assert_eq!(read_map(file(&o, "L/product2.map"))["DefDose"], "33.34");
    }

    #[test]
    fn numbering_by_software() {
        let zones = vec![NativeZone { polygons: vec![rect(-60.001, -34.001, -60.0, -34.0)], rates: vec![Some(120.0)] }];
        let ferti = vec![NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let p = params("orden");
        let o = write(&NativeRx { name: "A", products: &ferti, zones: &zones, params: &p }).unwrap();
        assert!(o.files.iter().any(|f| f.rel_path == "A/product1.dat"));
        let p = params("siembra");
        let o = write(&NativeRx { name: "A", products: &ferti, zones: &zones, params: &p }).unwrap();
        assert!(o.files.iter().any(|f| f.rel_path == "A/product2.dat"));
        assert!(o.warnings.iter().any(|w| w.contains("FERTIL")));
    }

    #[test]
    fn seed_per_hectare_is_rejected() {
        let zones = vec![NativeZone { polygons: vec![rect(-60.001, -34.001, -60.0, -34.0)], rates: vec![Some(70000.0)] }];
        let prods = vec![NativeProduct { name: "Maíz".into(), unit: "sem/ha".into(), kind: NativeKind::Seed }];
        let p = params("siembra");
        assert!(write(&NativeRx { name: "A", products: &prods, zones: &zones, params: &p }).is_err());
    }

    #[test]
    fn png_well_formed() {
        let zones = vec![NativeZone { polygons: vec![rect(-60.003, -34.002, -60.0, -34.0)], rates: vec![Some(120.0)] }];
        let ferti = vec![NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let p = params("orden");
        let o = write(&NativeRx { name: "A", products: &ferti, zones: &zones, params: &p }).unwrap();
        let png = file(&o, "A/product1.bmp");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // Walk the chunks checking the CRC.
        let mut i = 8;
        let mut kinds = Vec::new();
        while i < png.len() {
            let n = u32::from_be_bytes(png[i..i + 4].try_into().unwrap()) as usize;
            let crc = u32::from_be_bytes(png[i + 8 + n..i + 12 + n].try_into().unwrap());
            assert_eq!(crc32(&png[i + 4..i + 8 + n]), crc);
            kinds.push(String::from_utf8_lossy(&png[i + 4..i + 8]).to_string());
            i += 12 + n;
        }
        assert_eq!(kinds, ["IHDR", "sRGB", "gAMA", "pHYs", "IDAT", "IEND"]);
        assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 34); // 30 + 2·2
        assert_eq!(u32::from_be_bytes(png[20..24].try_into().unwrap()), 24);
    }

    #[test]
    fn known_crc_and_adler() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn palette_classes() {
        // Minimum 120, maximum 240 → cuts every 20.
        let l = [120.0, 140.0, 160.0, 180.0, 200.0, 220.0, 240.0];
        assert_eq!(color(137.0, &l), [0, 128, 128, 255]);
        assert_eq!(color(171.0, &l), [0, 255, 0, 255]);
        assert_eq!(color(200.0, &l), [255, 255, 0, 255]);
        assert_eq!(color(240.0, &l), [255, 0, 0, 255]);
        assert_eq!(color(-1.0, &l), [0, 0, 0, 0]);
    }

    /// Files under `dir` (recursively) for which `pred` returns true.
    fn find_files(dir: &Path, pred: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(dir) else { return out };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                out.extend(find_files(&p, pred));
            } else if pred(&p) {
                out.push(p);
            }
        }
        out
    }

    fn has_ext(p: &Path, ext: &str) -> bool {
        p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case(ext))
    }

    /// `BONCONVERTER_SAMPLES`, or `None` (with a note) if it is not set.
    fn samples_dir() -> Option<PathBuf> {
        match std::env::var("BONCONVERTER_SAMPLES") {
            Ok(d) => Some(PathBuf::from(d)),
            Err(_) => {
                eprintln!("BONCONVERTER_SAMPLES is not set: skipping");
                None
            }
        }
    }

    /// Reads the file next to `path` with the same stem and extension `ext`
    /// (in any letter case).
    fn sibling(path: &Path, ext: &str) -> Option<Vec<u8>> {
        let stem = path.file_stem()?.to_str()?.to_lowercase();
        let dir = path.parent()?;
        std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find_map(|p| {
            let same_stem = p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.to_lowercase() == stem);
            if same_stem && has_ext(&p, ext) { std::fs::read(&p).ok() } else { None }
        })
    }

    /// Rebuilds each sample prescription (`productN.map` + `.dat` under
    /// `BONCONVERTER_SAMPLES`; one zone per rate, one square per cell) and
    /// writes it again: the `.map` and the `.dat` must come out byte for byte
    /// identical.
    #[test]
    #[ignore]
    fn reproduces_sample_files() {
        let Some(dir) = samples_dir() else { return };
        let is_product_map = |p: &Path| {
            has_ext(p, "map")
                && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.to_lowercase().starts_with("product"))
        };
        for (i, path) in find_files(&dir, &is_product_map).into_iter().enumerate() {
            let Some(dat) = sibling(&path, "dat") else {
                eprintln!("file {i}: no .dat next to the .map, skipped");
                continue;
            };
            let map = std::fs::read(&path).unwrap();
            let kv = read_map(&map);
            let width: usize = kv["Width"].parse().unwrap();
            let lat0: f64 = kv["LatMin"].parse().unwrap();
            let lon0: f64 = kv["LonMin"].parse().unwrap();
            let (f0, c0) = ((lat0 * SCALE).round() as i64, (lon0 * SCALE).round() as i64);
            let mut by_value: BTreeMap<u32, Vec<Polygon>> = BTreeMap::new();
            for (k, v) in floats(&dat).into_iter().enumerate() {
                if v >= 0.0 {
                    let (r, c) = ((k / width) as i64, (k % width) as i64);
                    let y = (f0 + r) as f64 / SCALE;
                    let x = (c0 + c) as f64 / SCALE;
                    by_value.entry(v.to_bits()).or_default().push(rect(x, y, x + 1e-4, y + 1e-4));
                }
            }
            let zones: Vec<NativeZone> = by_value
                .into_iter()
                .map(|(v, polygons)| NativeZone { polygons, rates: vec![Some(f32::from_bits(v) as f64)] })
                .collect();
            let prods = vec![NativeProduct { name: kv["MapName"].clone(), unit: "kg/ha".into(), kind: NativeKind::Other }];
            let p = params("orden");
            let o = write(&NativeRx { name: "X", products: &prods, zones: &zones, params: &p }).unwrap();
            assert_eq!(String::from_utf8_lossy(file(&o, "X/product1.map")), String::from_utf8_lossy(&map), "file {i}");
            assert!(file(&o, "X/product1.dat") == dat.as_slice(), "file {i}: the .dat doesn't match");
            eprintln!("file {i}: {} zones, {} × {} cells", zones.len(), width, kv["Height"]);
        }
    }

    /// Reads a prescription fixture: JSON with `products` (`name`, `unit`,
    /// `kind`) and `zones` (`rates`, `polygons` with `outer` and `holes`).
    /// `None` if the file doesn't have that shape.
    fn load_fixture(path: &Path) -> Option<(Vec<NativeProduct>, Vec<NativeZone>)> {
        let txt = std::fs::read_to_string(path).ok()?;
        let v: serde_json::Value = serde_json::from_str(&txt).ok()?;
        let prods = v["products"]
            .as_array()?
            .iter()
            .map(|p| NativeProduct {
                name: p["name"].as_str().unwrap_or("").into(),
                unit: p["unit"].as_str().unwrap_or("").into(),
                kind: if p["kind"] == "seed" { NativeKind::Seed } else { NativeKind::Other },
            })
            .collect();
        let ring = |a: &serde_json::Value| -> Option<Ring> {
            a.as_array()?.iter().map(|p| Some((p[0].as_f64()?, p[1].as_f64()?))).collect()
        };
        let zones = v["zones"]
            .as_array()?
            .iter()
            .map(|z| {
                Some(NativeZone {
                    rates: z["rates"].as_array()?.iter().map(|r| r.as_f64()).collect(),
                    polygons: z["polygons"]
                        .as_array()?
                        .iter()
                        .map(|p| {
                            Some(Polygon {
                                outer: ring(&p["outer"])?,
                                holes: p["holes"]
                                    .as_array()
                                    .map(|h| h.iter().filter_map(ring).collect())
                                    .unwrap_or_default(),
                            })
                        })
                        .collect::<Option<Vec<_>>>()?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some((prods, zones))
    }

    /// Prescription fixtures (`*.json`, see `load_fixture`) found recursively
    /// under `BONCONVERTER_SAMPLES`.
    fn sample_fixtures() -> Vec<(PathBuf, Vec<NativeProduct>, Vec<NativeZone>)> {
        let Some(dir) = samples_dir() else { return Vec::new() };
        find_files(&dir, &|p| has_ext(p, "json"))
            .into_iter()
            .filter_map(|p| load_fixture(&p).map(|(pr, z)| (p, pr, z)))
            .collect()
    }

    /// Writes each sample fixture with the seed converted to seeds per 10 m
    /// (52.5 cm rows, 1 decimal) and the fertilizer in kg/ha, and checks
    /// generic facts of the output.
    #[test]
    #[ignore]
    fn sample_prescriptions() {
        for (i, (_, mut prods, mut zones)) in sample_fixtures().into_iter().enumerate() {
            if let Some(s) = prods.iter().position(|p| p.kind == NativeKind::Seed) {
                for z in &mut zones {
                    if let Some(Some(v)) = z.rates.get_mut(s) {
                        *v = (*v * 0.525 / 1000.0 * 10.0).round() / 10.0;
                    }
                }
                prods[s].unit = "sem/10m".into();
            }
            let p = params(if prods.iter().any(|p| p.kind == NativeKind::Seed) { "siembra" } else { "orden" });
            let o = match write(&NativeRx { name: "sample", products: &prods, zones: &zones, params: &p }) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("sample {i}: {e}");
                    continue;
                }
            };
            for f in o.files.iter().filter(|f| f.rel_path.ends_with(".map")) {
                let kv = read_map(&f.bytes);
                let (w, h): (usize, usize) = (kv["Width"].parse().unwrap(), kv["Height"].parse().unwrap());
                let dat = file(&o, &f.rel_path.replace(".map", ".dat"));
                assert_eq!(dat.len(), w * h * 4, "sample {i}: {}", f.rel_path);
                let def: f64 = kv["DefDose"].parse().unwrap();
                assert!(def > 0.0, "sample {i}: DefDose {def}");
                assert!(floats(dat).iter().any(|v| *v >= 0.0), "sample {i}: no cell with data");
            }
            for w in &o.warnings {
                eprintln!("sample {i}: {w}");
            }
        }
    }

    /// Compares against what Agromapas exports from the same field: put each
    /// fixture (`*.json`) and the reference `product1.*` (first product, seed
    /// in seeds/ha as in the shapefile) and `product2.*` (second product,
    /// kg/ha) in one folder under `BONCONVERTER_SAMPLES`.
    ///
    /// Legitimate differences: `MapName` (Agromapas writes the column name),
    /// and isolated edge cells of each zone, because Agromapas decides
    /// "centre inside" by filling the polygon into a bitmap (rounded to pixels)
    /// while here it is computed in floating point. That can shift
    /// LatMin/LonMin/Width/Height by one cell and change DefDose by
    /// hundredths. Required: same grid ±1 cell and ≥ 98 % matching cells.
    #[test]
    #[ignore]
    fn compare_with_reference_export() {
        for (i, (path, mut prods, zones)) in sample_fixtures().into_iter().enumerate() {
            let folder = path.parent().unwrap();
            let refs: Vec<PathBuf> = (1..=prods.len().min(MAX_PRODUCTS))
                .map_while(|n| {
                    let name = format!("product{n}");
                    find_files(folder, &|p| {
                        has_ext(p, "map")
                            && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(&name))
                    })
                    .into_iter()
                    .next()
                })
                .collect();
            if refs.is_empty() {
                eprintln!("sample {i}: no reference productN.map next to it, skipped");
                continue;
            }
            for p in &mut prods {
                p.kind = NativeKind::Other; // the reference keeps the seed in seeds/ha, unconverted
            }
            let p = params("orden");
            let o = write(&NativeRx { name: "R", products: &prods, zones: &zones, params: &p }).unwrap();
            for (k, refmap) in refs.iter().enumerate() {
                let n = k + 1;
                let rdat = floats(&sibling(refmap, "dat").unwrap_or_else(|| panic!("sample {i}: missing product{n}.dat")));
                let rmap = read_map(&std::fs::read(refmap).unwrap());
                let (mmap, mdat) = (read_map(file(&o, &format!("R/product{n}.map"))), floats(file(&o, &format!("R/product{n}.dat"))));
                for key in ["Width", "Height", "LatMin", "LonMin"] {
                    let (a, b): (f64, f64) = (rmap[key].parse().unwrap(), mmap[key].parse().unwrap());
                    let tol = if key.starts_with("L") { 1.5e-4 } else { 1.0 };
                    assert!((a - b).abs() <= tol, "sample {i} product{n} {key}: reference {a} / BonConverter {b}");
                }
                // Cell by cell, in global coordinates.
                let w_r: i64 = rmap["Width"].parse().unwrap();
                let w_m: i64 = mmap["Width"].parse().unwrap();
                let f_r = (rmap["LatMin"].parse::<f64>().unwrap() * SCALE).round() as i64;
                let c_r = (rmap["LonMin"].parse::<f64>().unwrap() * SCALE).round() as i64;
                let f_m = (mmap["LatMin"].parse::<f64>().unwrap() * SCALE).round() as i64;
                let c_m = (mmap["LonMin"].parse::<f64>().unwrap() * SCALE).round() as i64;
                let cell = |d: &[f32], w: i64, f0: i64, c0: i64, g: (i64, i64)| -> f32 {
                    let (r, c) = (g.0 - f0, g.1 - c0);
                    if r < 0 || c < 0 || c >= w || (r * w + c) as usize >= d.len() { -1.0 } else { d[(r * w + c) as usize] }
                };
                let mut cells = std::collections::BTreeSet::new();
                for (j, v) in rdat.iter().enumerate() {
                    if *v >= 0.0 {
                        cells.insert((f_r + j as i64 / w_r, c_r + j as i64 % w_r));
                    }
                }
                for (j, v) in mdat.iter().enumerate() {
                    if *v >= 0.0 {
                        cells.insert((f_m + j as i64 / w_m, c_m + j as i64 % w_m));
                    }
                }
                let different = cells
                    .iter()
                    .filter(|&&g| (cell(&rdat, w_r, f_r, c_r, g) - cell(&mdat, w_m, f_m, c_m, g)).abs() > 0.005)
                    .count();
                eprintln!(
                    "sample {i} product{n}: {different} of {} cells differ; DefDose {} / {}",
                    cells.len(),
                    rmap["DefDose"],
                    mmap["DefDose"]
                );
                assert!(different * 50 <= cells.len(), "sample {i} product{n}: too many cells differ");
            }
        }
    }
}
