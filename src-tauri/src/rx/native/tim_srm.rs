//! Prescription for TIM (and Agrometal) CS-Oro Color GPS / CS-Oro Max and the
//! TS-Oro Droid app: the `.srm` rate map ("Mapa de Dosificación") that the
//! proMAP-Siembra office software (PROTONIC) produces. It goes in the root of
//! the card (`Lote12.srm`).
//!
//! It is a raster grid in WGS84 degrees, in units of **0.1″** (1/36 000 of a
//! degree ≈ 3.1 m north-south × 2.5 m east-west at 34° S), little-endian, with
//! no compression, no checksum and nothing tied to the monitor's serial
//! number:
//!
//! - 512-byte header: `B8 43`, north-west corner (`X0`, `Y0`, 24 bits each,
//!   `lon·36000 + 6 480 000` and `lat·36000 + 3 240 000`), cell side (1 =
//!   0.1″, doubled while the field has more than 5 M cells), number of 8 × 8
//!   blocks, south-east corner, width and height in cells (multiples of 8)
//!   and, at 0x20, the base and scale of each of the four products.
//! - Then 8 × 8-cell blocks (512 bytes), row of blocks by row of blocks
//!   starting from the **north**, each from west to east; inside the block,
//!   row by row (north first) and each cell in 8 bytes:
//!   `[p1, p2, p3, p4, 00, 00, 01, 01]`.
//! - Each `pN` is an 8-bit code: `FF` = outside the map (no data), `00` =
//!   rate 0, otherwise `rate = ((code·scale + 15) >> 4) + base`. Base and
//!   scale come from the product's rate range (see `base_and_scale`), so rates
//!   are integers and get quantized.
//!
//! The layout was validated against field `.srm` files written by proMAP and
//! returned by the monitor.
//!
//! Units (those of proMAP's import wizard): Product 1 is coarse-grain seed in
//! **seeds per 10 m** (converted from seeds/ha with the row spacing and
//! truncated to an integer; maximum 500); Products 2 to 4 are "other inputs"
//! in kg/ha (integers, maximum 9999). Here rates arrive already converted by
//! the profile and are truncated to integers the same way.

use super::api::*;

pub const PARAMS: &[Param] = &[Param {
    id: "canal_insumos",
    label: "First channel for fertilizers",
    unit: "",
    default: "2",
    choices: &[
        ("2", "Product 2 (fertilizer goes to channel 2, the second one to 3...)"),
        ("3", "Product 3 (keeps 2 for small grain)"),
    ],
    help: "Seed always goes to Product 1 (seeds per 10 m). The other inputs (kg/ha) go, in prescription order, from this channel on. Check on the planter computer which meter is set up for each product: real maps coming out of the CS-Oro usually carry the fertilizer in Product 2.",
}];

/// Units per degree: the `.srm` works in tenths of an arc second.
const UNITS_PER_DEGREE: f64 = 36_000.0;
/// `180·36000` and `90·36000`: shift longitude and latitude to positive.
const LON_OFFSET: i64 = 6_480_000;
const LAT_OFFSET: i64 = 3_240_000;
const MAX_24_BITS: i64 = 0xFF_FFFF;
/// The map rectangle is the zones' bounding box grown by 10 % per side.
const MARGIN: f64 = 0.1;
/// The cell is doubled while the grid has more than 5 M cells and the cell is
/// smaller than 128 tenths of a second.
const MAX_CELLS: i64 = 5_000_000;
const MAX_CELL: i64 = 128;
/// Maps larger than 1° per side are not allowed (3600″).
const MAX_SIDE_DEG: f64 = 1.0;
/// Maps smaller than 1″ per side are not allowed.
const MIN_SIDE_DEG: f64 = 1.0 / 3600.0;
const CHANNELS: usize = 4;
/// Rate limits: seed 500 seeds/10 m, the rest 9999.
const SEED_MAX: i64 = 500;
const OTHER_MAX: i64 = 9_999;
const NO_DATA: u8 = 0xFF;
/// The 4 trailing bytes of each cell (readers ignore them).
const CELL_TAIL: [u8; 4] = [0, 0, 1, 1];

pub fn write(rx: &NativeRx) -> Result<NativeOutput, String> {
    let mut out = NativeOutput::default();
    if rx.products.is_empty() {
        return Err("the prescription has no products".into());
    }
    if rx.zones.is_empty() {
        return Err("the prescription has no zones".into());
    }
    let field = if rx.name.trim().is_empty() { "Lote" } else { rx.name.trim() };

    // 1. Which product goes to each channel.
    let channels = assign_channels(rx, &mut out.warnings)?;

    // 2. Integer rates per zone and channel (truncated).
    let mut rates: Vec<[u32; CHANNELS]> = Vec::with_capacity(rx.zones.len());
    for z in rx.zones {
        let mut d = [0u32; CHANNELS];
        for (channel, prod) in channels.iter().enumerate() {
            let Some(i) = *prod else { continue };
            let p = &rx.products[i];
            let Some(Some(v)) = z.rates.get(i) else { continue };
            if !v.is_finite() || *v < 0.0 {
                return Err(format!("invalid rate for \"{}\": {v}", p.name));
            }
            let int = (v + 1e-9).trunc() as i64;
            let max = if channel == 0 { SEED_MAX } else { OTHER_MAX };
            if int > max {
                return Err(if channel == 0 {
                    format!(
                        "seed \"{}\" has {int} {}: the CS-Oro allows up to {SEED_MAX} seeds per 10 m. Is the rate in seeds/ha, or is the row spacing missing?",
                        p.name, p.unit
                    )
                } else {
                    format!("\"{}\" has {int} {}: the .srm allows up to {OTHER_MAX}", p.name, p.unit)
                });
            }
            d[channel] = int.max(0) as u32;
        }
        rates.push(d);
    }

    // 3. Base and scale per channel.
    let mut base = [0u32; CHANNELS];
    let mut scale = [0u32; CHANNELS];
    for c in 0..CHANNELS {
        (base[c], scale[c]) = base_and_scale(rates.iter().map(|d| d[c]));
        if scale[c] > 255 {
            let name = channels[c].map(|i| rx.products[i].name.as_str()).unwrap_or("");
            return Err(format!(
                "the rate range of \"{name}\" (Product {}) is too wide for the .srm: the difference between the lowest and the highest rate can't exceed about 4000 units",
                c + 1
            ));
        }
    }
    let codes: Vec<[u8; CHANNELS]> =
        rates.iter().map(|d| std::array::from_fn(|c| encode(d[c], base[c], scale[c]))).collect();

    // Quantization warning: what the monitor will read versus what was asked.
    for (c, prod) in channels.iter().enumerate() {
        let Some(i) = *prod else { continue };
        let mut worst = 0i64;
        for (d, k) in rates.iter().zip(&codes) {
            let read = decode(k[c], base[c], scale[c]).unwrap_or(0) as i64;
            worst = worst.max((read - d[c] as i64).abs());
        }
        if worst > 0 {
            let p = &rx.products[i];
            out.warnings.push(format!(
                "\"{}\" (Product {}): the .srm stores the rate in 254 steps; the monitor will read some zones up to {worst} {} off (same as files made with proMAP).",
                p.name,
                c + 1,
                p.unit
            ));
        }
    }

    // 4. Grid.
    let g = Grid::new(rx.zones)?;

    // 5. Rasterize: each cell takes the last zone that contains its centre
    // (zones are painted in order and the last one covers the previous ones).
    let mut cells = vec![[NO_DATA; CHANNELS]; (g.width8 * g.height8) as usize];
    // Inside = inside the exterior ring and outside every hole (like
    // `geom::polygon_contains`), each ring with its own parity.
    let mut crossings: Vec<f64> = Vec::new();
    let mut holes: Vec<(i64, i64)> = Vec::new();
    for r in 0..g.height {
        let y = g.y0 as f64 - (r as f64 + 0.5) * g.cell as f64; // in units
        for (z, zone) in rx.zones.iter().enumerate() {
            for pol in &zone.polygons {
                holes.clear();
                for h in &pol.holes {
                    spans(h, y, &g, &mut crossings, &mut holes);
                }
                let mut outer = Vec::new();
                spans(&pol.outer, y, &g, &mut crossings, &mut outer);
                for (from, to) in outer {
                    for c in from..to {
                        if !holes.iter().any(|&(a, b)| (a..b).contains(&c)) {
                            cells[(r * g.width8 + c) as usize] = codes[z];
                        }
                    }
                }
            }
        }
    }
    let painted = cells.iter().filter(|c| **c != [NO_DATA; CHANNELS]).count();
    if painted == 0 {
        return Err("no zone covers a cell of the .srm grid".into());
    }

    // 6. File.
    let mut bytes = header(&g, &base, &scale);
    bytes.reserve((g.width8 * g.height8 * 8) as usize);
    for bf in (0..g.height8).step_by(8) {
        for bc in (0..g.width8).step_by(8) {
            for f in bf..bf + 8 {
                for c in bc..bc + 8 {
                    bytes.extend_from_slice(&cells[(f * g.width8 + c) as usize]);
                    bytes.extend_from_slice(&CELL_TAIL);
                }
            }
        }
    }

    let side_ns = g.cell as f64 / UNITS_PER_DEGREE * 111_320.0;
    let side_ew = side_ns * (g.lat_center.to_radians().cos());
    out.warnings.push(format!(
        "Grid of {} × {} cells of {:.1} m (east-west) × {:.1} m (north-south), as proMAP builds it.",
        g.width8, g.height8, side_ew, side_ns
    ));
    out.files.push(OutFile { rel_path: format!("{field}.srm"), bytes });
    Ok(out)
}

/// Product (index in `rx.products`) of each channel: the first seed to
/// Product 1 and the rest, in order, from the channel set in the parameter.
fn assign_channels(rx: &NativeRx, warnings: &mut Vec<String>) -> Result<[Option<usize>; CHANNELS], String> {
    let first: usize = match rx.params.get("canal_insumos").map(|s| s.trim()) {
        None | Some("") | Some("2") => 1,
        Some("3") => 2,
        Some(other) => return Err(format!("invalid fertilizer channel: \"{other}\" (2 or 3)")),
    };
    let mut channels = [None; CHANNELS];
    let seed = rx.products.iter().position(|p| p.kind == NativeKind::Seed);
    if let Some(i) = seed {
        let p = &rx.products[i];
        if !is_per_10m(&p.unit) {
            return Err(format!(
                "seed \"{}\" came in \"{}\": the CS-Oro needs it in seeds per 10 m",
                p.name, p.unit
            ));
        }
        channels[0] = Some(i);
    }
    let mut next = first;
    for (i, p) in rx.products.iter().enumerate() {
        if Some(i) == seed {
            continue;
        }
        if next >= CHANNELS {
            return Err(format!(
                "the prescription has {} products and the .srm allows 4 (seed + {} inputs from Product {})",
                rx.products.len(),
                CHANNELS - first,
                first + 1
            ));
        }
        if p.kind == NativeKind::Seed {
            warnings.push(format!(
                "\"{}\" is a second seed: it goes to Product {} in {}; check that this monitor channel expects it that way.",
                p.name,
                next + 1,
                p.unit
            ));
        }
        channels[next] = Some(i);
        next += 1;
    }
    Ok(channels)
}

fn is_per_10m(unit: &str) -> bool {
    let u: String = unit.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    matches!(u.as_str(), "sem/10m" | "semillas/10m" | "s/10m" | "p/10m" | "pl/10m" | "per_10m")
}

/// Base and scale of a product from its integer rates: lowest (> 0, capped at
/// 254) and highest; scale = ⌈(max − min)·16 / 253⌉ (at least 1) and base =
/// min − ⌈scale/16⌉ (at least 1). No positive rates: (0, 0).
fn base_and_scale(rates: impl Iterator<Item = u32>) -> (u32, u32) {
    let mut min = u32::MAX;
    let mut max = 0;
    for d in rates {
        if d > 0 {
            min = min.min(d);
            max = max.max(d);
        }
    }
    let min = min.min(0xFE);
    if min > max {
        return (0, 0);
    }
    let scale = ((max - min) * 16).div_ceil(0xFD);
    let base = (min as i64 - ((scale as i64 + 15) >> 4)).max(1) as u32;
    let scale = scale.max(1);
    if base > max {
        return (0, 0);
    }
    (base, scale)
}

/// 8-bit code of a rate: 0 = rate 0; otherwise ⌈(rate − base)·16 / scale⌉
/// between 1 and 254 (rounds up, so the monitor never reads less than asked).
fn encode(rate: u32, base: u32, scale: u32) -> u8 {
    if rate == 0 {
        return 0;
    }
    let d = rate.max(base);
    if scale == 0 {
        return (d - base).min(0xFE) as u8;
    }
    let v = ((d - base) * 16).div_ceil(scale);
    v.clamp(1, 0xFE) as u8
}

/// The rate a reader decodes from a code: `None` = no data.
fn decode(code: u8, base: u32, scale: u32) -> Option<u32> {
    match code {
        0xFF => None,
        0 => Some(0),
        k => Some(((k as u32 * scale + 15) >> 4) + base),
    }
}

/// The `.srm` grid, in units of 0.1″ shifted to positive.
struct Grid {
    /// North-west corner (edge, not cell centre).
    x0: i64,
    y0: i64,
    /// Cell side in units (1 = 0.1″).
    cell: i64,
    /// Cells that can hold data.
    width: i64,
    height: i64,
    /// Rounded up to a multiple of 8 (what goes in the file).
    width8: i64,
    height8: i64,
    lat_center: f64,
}

impl Grid {
    /// Zones' bounding box grown 10 % per side, cell of 1 (doubled while there
    /// are more than 5 M cells), and corner at `trunc(min·36000 − 0.5)` /
    /// `trunc(max·36000 + 0.5)`.
    fn new(zones: &[NativeZone]) -> Result<Grid, String> {
        let (mut x_min, mut x_max, mut y_min, mut y_max) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for z in zones {
            for p in &z.polygons {
                for &(x, y) in &p.outer {
                    x_min = x_min.min(x);
                    x_max = x_max.max(x);
                    y_min = y_min.min(y);
                    y_max = y_max.max(y);
                }
            }
        }
        if x_min > x_max || y_min > y_max {
            return Err("the zones have no vertices".into());
        }
        if !(-180.0..=180.0).contains(&x_min)
            || !(-180.0..=180.0).contains(&x_max)
            || !(-85.0..=85.0).contains(&y_min)
            || !(-85.0..=85.0).contains(&y_max)
        {
            return Err("the coordinates don't look like WGS84 degrees (the .srm uses latitude/longitude)".into());
        }
        let (dx, dy) = (x_max - x_min, y_max - y_min);
        if dx < MIN_SIDE_DEG || dy < MIN_SIDE_DEG {
            return Err("the field is too small for the .srm (less than 1″ per side)".into());
        }
        let (x_min, x_max) = (x_min - dx * MARGIN, x_max + dx * MARGIN);
        let (y_min, y_max) = (y_min - dy * MARGIN, y_max + dy * MARGIN);
        let (dx, dy) = (x_max - x_min, y_max - y_min);
        if dx > MAX_SIDE_DEG || dy > MAX_SIDE_DEG {
            return Err("the map is more than 1° per side: the .srm doesn't allow maps that large".into());
        }
        let side = |d: f64, cell: i64| ((d * UNITS_PER_DEGREE + cell as f64 * 0.5) / cell as f64).trunc() as i64;
        let mut cell = 1;
        let (mut width, mut height) = (side(dx, cell), side(dy, cell));
        while width * height > MAX_CELLS && cell < MAX_CELL {
            width /= 2;
            height /= 2;
            cell *= 2;
        }
        let (width, height) = (side(dx, cell).max(1), side(dy, cell).max(1));
        let width8 = (width + 7) & !7;
        let height8 = (height + 7) & !7;
        let x0 = (x_min * UNITS_PER_DEGREE - 0.5).trunc() as i64 + LON_OFFSET - (cell >> 1);
        let y0 = (y_max * UNITS_PER_DEGREE + 0.5).trunc() as i64 + LAT_OFFSET + (cell >> 1);
        if x0 < 0 || x0 + cell * width8 > MAX_24_BITS || y0 > MAX_24_BITS || y0 - cell * height8 < 0 {
            return Err("coordinates out of range for the .srm".into());
        }
        if width8 / 8 > u16::MAX as i64 || height8 / 8 > u16::MAX as i64 {
            return Err("grid too large for the .srm".into());
        }
        Ok(Grid { x0, y0, cell, width, height, width8, height8, lat_center: (y_min + y_max) / 2.0 })
    }
}

/// Columns `[from, to)` of the row (horizontal line `y`, in units) whose
/// centre falls inside the ring (even-odd rule).
fn spans(ring: &Ring, y: f64, g: &Grid, crossings: &mut Vec<f64>, out: &mut Vec<(i64, i64)>) {
    crossings.clear();
    ring_crossings(ring, y, crossings);
    crossings.sort_by(f64::total_cmp);
    for pair in crossings.as_chunks::<2>().0 {
        let from = ((pair[0] - g.x0 as f64) / g.cell as f64 - 0.5).ceil().max(0.0) as i64;
        let to = ((pair[1] - g.x0 as f64) / g.cell as f64 - 0.5).ceil().min(g.width as f64) as i64;
        if from < to {
            out.push((from, to));
        }
    }
}

/// X coordinates (in `.srm` units) where the ring crosses the horizontal line
/// `y` (in units), with the half-open rule of `point_in_ring`.
fn ring_crossings(ring: &Ring, y: f64, crossings: &mut Vec<f64>) {
    let n = ring.len();
    if n < 3 {
        return;
    }
    let u = |p: (f64, f64)| {
        ((p.0 * UNITS_PER_DEGREE) + LON_OFFSET as f64, (p.1 * UNITS_PER_DEGREE) + LAT_OFFSET as f64)
    };
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = u(ring[i]);
        let (xj, yj) = u(ring[j]);
        if (yi > y) != (yj > y) {
            crossings.push((xj - xi) * (y - yi) / (yj - yi) + xi);
        }
        j = i;
    }
}

fn header(g: &Grid, base: &[u32; CHANNELS], scale: &[u32; CHANNELS]) -> Vec<u8> {
    let mut h = vec![0u8; 512];
    let u24 = |h: &mut [u8], o: usize, v: i64| h[o..o + 3].copy_from_slice(&(v as u32).to_le_bytes()[..3]);
    h[0] = 0xB8;
    h[1] = 0x43;
    u24(&mut h, 2, g.x0);
    u24(&mut h, 5, g.y0);
    h[8] = g.cell as u8;
    h[9..11].copy_from_slice(&((g.cell << 3) as u16).to_le_bytes());
    h[11..13].copy_from_slice(&((g.width8 / 8) as u16).to_le_bytes());
    h[13..15].copy_from_slice(&((g.height8 / 8) as u16).to_le_bytes());
    u24(&mut h, 15, g.x0 + g.cell * g.width8);
    u24(&mut h, 18, g.y0 - g.cell * g.height8);
    h[21..23].copy_from_slice(&(g.width8 as u16).to_le_bytes());
    h[23..25].copy_from_slice(&(g.height8 as u16).to_le_bytes());
    for c in 0..CHANNELS {
        h[0x20 + c] = base[c] as u8;
        h[0x24 + c] = scale[c] as u8;
    }
    // Office-generated files carry 0 and −1 here. In files that come back
    // from the monitor, 0x30 holds the offset of a second section added by
    // the device; readers don't use it.
    h[0x30..0x34].copy_from_slice(&0u32.to_le_bytes());
    h[0x34..0x38].copy_from_slice(&u32::MAX.to_le_bytes());
    h
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rx::geom::polygon_contains;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    /// Which zone (the last one, matching the painting order) contains the point?
    fn zone_at(zones: &[NativeZone], p: (f64, f64)) -> Option<usize> {
        zones.iter().rposition(|z| z.polygons.iter().any(|pol| polygon_contains(p, pol)))
    }

    /// A decoded `.srm`, read the way a reader does.
    struct Decoded {
        x0: i64,
        y0: i64,
        cell: i64,
        width8: i64,
        height8: i64,
        base: [u32; 4],
        scale: [u32; 4],
        /// Codes per cell, row 0 = north.
        cells: Vec<[u8; 4]>,
        tail: Vec<[u8; 4]>,
    }

    impl Decoded {
        fn from(b: &[u8]) -> Decoded {
            assert!(b.len() >= 512, "short file");
            assert!(
                (b[0], b[1]) == (0xB8, 0x43) || (b[0], b[1]) == (0xB9, 0x45),
                "signature {:02X} {:02X}",
                b[0],
                b[1]
            );
            let u24 = |o: usize| (b[o] as i64) | (b[o + 1] as i64) << 8 | (b[o + 2] as i64) << 16;
            let u16_ = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as i64;
            let (width8, height8) = (u16_(0x15), u16_(0x17));
            assert!(b.len() as i64 >= width8 * height8 * 8 + 512, "the file is too short for the grid");
            let mut cells = vec![[0u8; 4]; (width8 * height8) as usize];
            let mut tail = vec![[0u8; 4]; (width8 * height8) as usize];
            let mut o = 512;
            for bf in (0..height8).step_by(8) {
                for bc in (0..width8).step_by(8) {
                    for f in bf..bf + 8 {
                        for c in bc..bc + 8 {
                            let i = (f * width8 + c) as usize;
                            cells[i].copy_from_slice(&b[o..o + 4]);
                            tail[i].copy_from_slice(&b[o + 4..o + 8]);
                            o += 8;
                        }
                    }
                }
            }
            Decoded {
                x0: u24(2),
                y0: u24(5),
                cell: b[8] as i64,
                width8,
                height8,
                base: std::array::from_fn(|i| b[0x20 + i] as u32),
                scale: std::array::from_fn(|i| b[0x24 + i] as u32),
                cells,
                tail,
            }
        }

        fn rate(&self, f: i64, c: i64, channel: usize) -> Option<u32> {
            decode(self.cells[(f * self.width8 + c) as usize][channel], self.base[channel], self.scale[channel])
        }

        /// Cell centre in degrees.
        fn centre(&self, f: i64, c: i64) -> (f64, f64) {
            (
                (self.x0 as f64 + (c as f64 + 0.5) * self.cell as f64) / UNITS_PER_DEGREE - 180.0,
                (self.y0 as f64 - (f as f64 + 0.5) * self.cell as f64) / UNITS_PER_DEGREE - 90.0,
            )
        }
    }

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Polygon {
        Polygon { outer: vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)], holes: vec![] }
    }

    fn test_products() -> Vec<NativeProduct> {
        vec![
            NativeProduct { name: "Maíz".into(), unit: "sem/10m".into(), kind: NativeKind::Seed },
            NativeProduct { name: "MAP".into(), unit: "kg/ha".into(), kind: NativeKind::Other },
        ]
    }

    fn params(channel: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("canal_insumos".to_string(), channel.to_string())])
    }

    #[test]
    fn base_scale_and_codes_match_field_files() {
        // Field files: 80/100/110 kg/ha in Product 2 → base 79, scale 2,
        // codes 08, A8, F8.
        let (b, e) = base_and_scale([80, 100, 110, 0].into_iter());
        assert_eq!((b, e), (79, 2));
        assert_eq!([encode(80, b, e), encode(100, b, e), encode(110, b, e)], [0x08, 0xA8, 0xF8]);
        // 106/123/163 → base 105, scale 4, 04, 48, E8.
        let (b, e) = base_and_scale([106, 123, 163].into_iter());
        assert_eq!((b, e), (105, 4));
        assert_eq!([encode(106, b, e), encode(123, b, e), encode(163, b, e)], [0x04, 0x48, 0xE8]);
        // 88/150/185 → base 87, scale 7, 03, 90, E0 (the monitor reads 89
        // instead of 88: the code rounds up).
        let (b, e) = base_and_scale([88, 150, 185].into_iter());
        assert_eq!((b, e), (87, 7));
        assert_eq!([encode(88, b, e), encode(150, b, e), encode(185, b, e)], [0x03, 0x90, 0xE0]);
        assert_eq!(decode(0x03, b, e), Some(89));
        // A single rate: base = rate and scale 1, and the lowest code is 1,
        // so it is stored as rate + 1.
        let (b, e) = base_and_scale([80].into_iter());
        assert_eq!((b, e), (80, 1));
        assert_eq!(decode(encode(80, b, e), b, e), Some(81));
        assert_eq!(decode(0xF8, 79, 2), Some(110));
        assert_eq!(decode(0, 79, 2), Some(0));
        assert_eq!(decode(0xFF, 79, 2), None);
        // Product without rates.
        assert_eq!(base_and_scale([0, 0].into_iter()), (0, 0));
        assert_eq!(encode(0, 0, 0), 0);
    }

    #[test]
    fn code_never_reads_less_than_asked() {
        for (min, max) in [(1, 2), (24, 38), (40, 120), (46, 74), (200, 900), (5, 4000)] {
            let (b, e) = base_and_scale([min, max].into_iter());
            assert!(e <= 255);
            for d in min..=max {
                let read = decode(encode(d, b, e), b, e).unwrap();
                assert!(read >= d && read - d <= e.div_ceil(16), "{min}-{max}: {d} → {read}");
            }
        }
    }

    #[test]
    fn header_and_orientation() {
        // North half 30 seeds/10m + 100 kg/ha; south half 40 + 120.
        let zones = vec![
            NativeZone { polygons: vec![rect(-60.010, -34.005, -60.000, -34.000)], rates: vec![Some(30.0), Some(100.0)] },
            NativeZone { polygons: vec![rect(-60.010, -34.010, -60.000, -34.005)], rates: vec![Some(40.9), Some(120.0)] },
        ];
        let prods = test_products();
        let p = params("2");
        let o = write(&NativeRx { name: "Lote12", products: &prods, zones: &zones, params: &p }).unwrap();
        assert_eq!(o.files.len(), 1);
        assert_eq!(o.files[0].rel_path, "Lote12.srm");
        let b = &o.files[0].bytes;
        let l = Decoded::from(b);
        assert_eq!(&b[..2], &[0xB8, 0x43]);
        assert_eq!(l.cell, 1);
        assert_eq!(u16::from_le_bytes([b[9], b[10]]), 8);
        assert_eq!(b.len() as i64, 512 + l.width8 * l.height8 * 8);
        // 0.010° + 20 % = 0.012° = 432 units → 432 cells (already a multiple of 8).
        assert_eq!((l.width8, l.height8), (432, 432));
        // 0.001° (36 units) margin per side. Corner: trunc(−60.011·36000 − 0.5)
        // = −2 160 396; trunc(−33.999·36000 + 0.5) = −1 223 963.
        assert_eq!(l.x0, -2_160_396 + LON_OFFSET);
        assert_eq!(l.y0, -1_223_963 + LAT_OFFSET);
        let u24 = |o: usize| (b[o] as i64) | (b[o + 1] as i64) << 8 | (b[o + 2] as i64) << 16;
        assert_eq!(u24(15), l.x0 + 432);
        assert_eq!(u24(18), l.y0 - 432);
        assert_eq!(&b[0x30..0x38], &[0, 0, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]);
        // Seed truncated to an integer (40.9 → 40) and fertilizer in channel 2.
        assert_eq!((l.base[0], l.scale[0]), base_and_scale([30, 40].into_iter()));
        assert_eq!((l.base[1], l.scale[1]), base_and_scale([100, 120].into_iter()));
        assert_eq!((l.base[2], l.scale[2], l.base[3], l.scale[3]), (0, 0, 0, 0));
        // A northern and a southern cell, halfway across.
        let c = 216;
        let north = 36 + 40; // 36 = 0.001° margin in units
        let south = 36 + 180 + 40;
        assert_eq!(l.rate(north, c, 0), Some(30));
        assert_eq!(l.rate(north, c, 1), Some(100));
        assert_eq!(l.rate(north, c, 2), Some(0));
        assert_eq!(l.rate(south, c, 0), Some(40));
        assert_eq!(l.rate(south, c, 1), Some(120));
        // Margin: no data, with the 00 00 01 01 tail in every cell.
        assert_eq!(l.cells[0], [0xFF; 4]);
        assert!(l.tail.iter().all(|k| *k == CELL_TAIL));
        // The geography of each cell centre matches the zone.
        for f in (0..l.height8).step_by(7) {
            for c in (0..l.width8).step_by(7) {
                let expected = zone_at(&zones, l.centre(f, c)).map(|z| [30, 40][z]);
                assert_eq!(l.rate(f, c, 0), expected, "cell {f},{c}");
            }
        }
    }

    #[test]
    fn holes_channels_and_errors() {
        // Fertilizer only, in channel 3; zone with a hole.
        let zones = vec![NativeZone {
            polygons: vec![Polygon {
                outer: vec![(-60.01, -34.01), (-60.0, -34.01), (-60.0, -34.0), (-60.01, -34.0)],
                holes: vec![vec![(-60.006, -34.006), (-60.004, -34.006), (-60.004, -34.004), (-60.006, -34.004)]],
            }],
            rates: vec![Some(80.0)],
        }];
        let prods = vec![NativeProduct { name: "Urea".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let p = params("3");
        let o = write(&NativeRx { name: "U", products: &prods, zones: &zones, params: &p }).unwrap();
        let l = Decoded::from(&o.files[0].bytes);
        let mid = l.width8 / 2;
        let (hole_row, full_row) = (l.height8 / 2, 36 + 20);
        assert_eq!(l.rate(hole_row, mid, 2), None);
        // Single rate: stored as 81 (see base_scale_and_codes...).
        assert_eq!(l.rate(full_row, mid, 2), Some(81));
        assert_eq!(l.rate(full_row, mid, 0), Some(0));
        assert_eq!(l.rate(full_row, mid, 1), Some(0));

        // Seed in seeds/ha: clear error.
        let mut prods = test_products();
        prods[0].unit = "sem/ha".into();
        let z = vec![NativeZone { polygons: vec![rect(-60.01, -34.01, -60.0, -34.0)], rates: vec![Some(70000.0), Some(1.0)] }];
        assert!(write(&NativeRx { name: "X", products: &prods, zones: &z, params: &p }).unwrap_err().contains("per 10 m"));
        // Seed over the limit.
        let prods = test_products();
        let z = vec![NativeZone { polygons: vec![rect(-60.01, -34.01, -60.0, -34.0)], rates: vec![Some(700.0), Some(1.0)] }];
        assert!(write(&NativeRx { name: "X", products: &prods, zones: &z, params: &p }).unwrap_err().contains("500"));
        // Five products with inputs from channel 3 don't fit.
        let mut prods = test_products();
        prods.push(NativeProduct { name: "B".into(), unit: "kg/ha".into(), kind: NativeKind::Other });
        prods.push(NativeProduct { name: "C".into(), unit: "kg/ha".into(), kind: NativeKind::Other });
        let z = vec![NativeZone { polygons: vec![rect(-60.01, -34.01, -60.0, -34.0)], rates: vec![Some(1.0); 4] }];
        assert!(write(&NativeRx { name: "X", products: &prods, zones: &z, params: &p }).is_err());
        assert!(write(&NativeRx { name: "X", products: &prods, zones: &z, params: &params("2") }).is_ok());
        // More than 1° per side.
        let z = vec![NativeZone { polygons: vec![rect(-61.0, -34.5, -60.0, -34.0)], rates: vec![Some(1.0); 4] }];
        assert!(write(&NativeRx { name: "X", products: &prods, zones: &z, params: &params("2") }).unwrap_err().contains("1°"));
    }

    #[test]
    fn cell_doubles_on_large_fields() {
        // 0.5° × 0.5° → 21 600 × 21 600 cells of 0.1″: goes up to 1.6″.
        let z = vec![NativeZone { polygons: vec![rect(-60.5, -34.5, -60.0, -34.0)], rates: vec![Some(50.0)] }];
        let prods = vec![NativeProduct { name: "F".into(), unit: "kg/ha".into(), kind: NativeKind::Other }];
        let g = Grid::new(&z).unwrap();
        assert_eq!(g.cell, 16);
        assert!(g.width * g.height <= MAX_CELLS);
        let o = write(&NativeRx { name: "G", products: &prods, zones: &z, params: &params("2") }).unwrap();
        let b = &o.files[0].bytes;
        assert_eq!(b[8], 16);
        assert_eq!(u16::from_le_bytes([b[9], b[10]]), 128);
    }

    /// Row spacing (mm) used to turn the fixtures' seeds/ha into seeds per
    /// 10 m; a reference `.srm` must have been made with the same spacing.
    const ROW_SPACING_MM: f64 = 525.0;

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

    /// Sample fixtures (`*.json`) under `BONCONVERTER_SAMPLES`, with the seed
    /// (if it comes in seeds/ha) converted to seeds per 10 m with
    /// `ROW_SPACING_MM` and no rounding (the writer truncates).
    fn sample_fixtures_per_10m() -> Vec<(PathBuf, Vec<NativeProduct>, Vec<NativeZone>)> {
        let Some(dir) = samples_dir() else { return Vec::new() };
        let mut out = Vec::new();
        for path in find_files(&dir, &|p| has_ext(p, "json")) {
            let Some((mut prods, mut zones)) = load_fixture(&path) else { continue };
            if let Some(s) = prods.iter().position(|p| p.kind == NativeKind::Seed) {
                let u: String = prods[s].unit.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
                if u == "sem/ha" {
                    for z in &mut zones {
                        if let Some(Some(v)) = z.rates.get_mut(s) {
                            *v *= ROW_SPACING_MM * 1e-6;
                        }
                    }
                    prods[s].unit = "sem/10m".into();
                }
            }
            out.push((path, prods, zones));
        }
        out
    }

    /// Writes each sample fixture and reads it back: every cell with data has
    /// its centre in the zone it claims. Exact ties are tolerated: some
    /// shapefile vertices fall right on the 0.1″ grid and there the centre
    /// lies on the shared edge of two zones.
    #[test]
    #[ignore]
    fn sample_prescriptions_round_trip() {
        for (i, (_, prods, zones)) in sample_fixtures_per_10m().into_iter().enumerate() {
            let p = params("2");
            let o = match write(&NativeRx { name: "sample", products: &prods, zones: &zones, params: &p }) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("sample {i}: {e}");
                    continue;
                }
            };
            for w in &o.warnings {
                eprintln!("sample {i}: {w}");
            }
            let Some(seed) = prods.iter().position(|p| p.kind == NativeKind::Seed) else { continue };
            let l = Decoded::from(&o.files[0].bytes);
            let (mut with_data, mut different) = (0, 0);
            for f in 0..l.height8 {
                for c in 0..l.width8 {
                    let z = zone_at(&zones, l.centre(f, c));
                    let expected =
                        z.map(|z| (zones[z].rates.get(seed).copied().flatten().unwrap_or(0.0) + 1e-9).trunc() as u32);
                    let read = l.rate(f, c, 0);
                    if read.is_some() {
                        with_data += 1;
                    }
                    let ok = match (read, expected) {
                        (None, None) => true,
                        (Some(s), Some(p)) => s == p,
                        _ => false,
                    };
                    if !ok {
                        different += 1;
                    }
                }
            }
            assert!(different * 1000 <= with_data, "sample {i}: {different} cells differ out of {with_data}");
            eprintln!("sample {i}: {} × {} cells, {with_data} with data, {different} edge ties", l.width8, l.height8);
        }
    }

    /// Compares against a `.srm` exported by proMAP from the same field: put
    /// each fixture (`*.json`) and the reference `.srm` (seed in Product 1
    /// with `ROW_SPACING_MM` row spacing, fertilizer in Product 2) in one
    /// folder under `BONCONVERTER_SAMPLES`.
    ///
    /// Legitimate differences: the grid corner and size by one unit (the
    /// office software computes the map rectangle with its own rounding
    /// order) and the edge cells of each zone (it fills polygons into a bitmap
    /// with its own routine, while here the cell centre is decided in
    /// floating point). Base, scale and the set of codes must be identical.
    /// At least 97 % of cells must match in geographic coordinates.
    #[test]
    #[ignore]
    fn compare_with_reference_srm() {
        for (i, (path, prods, zones)) in sample_fixtures_per_10m().into_iter().enumerate() {
            let Some(reference) = find_files(path.parent().unwrap(), &|p| has_ext(p, "srm")).into_iter().next() else {
                eprintln!("sample {i}: no reference .srm next to it, skipped");
                continue;
            };
            let r = Decoded::from(&std::fs::read(&reference).unwrap());
            let o = write(&NativeRx { name: "sample", products: &prods, zones: &zones, params: &params("2") }).unwrap();
            let m = Decoded::from(&o.files[0].bytes);
            assert_eq!(r.cell, m.cell, "sample {i}: cell");
            assert_eq!(r.base, m.base, "sample {i}: base");
            assert_eq!(r.scale, m.scale, "sample {i}: scale");
            assert!(
                (r.x0 - m.x0).abs() <= 2 && (r.y0 - m.y0).abs() <= 2,
                "sample {i}: corner: reference {},{} / BonConverter {},{}",
                r.x0,
                r.y0,
                m.x0,
                m.y0
            );
            assert!((r.width8 - m.width8).abs() <= 8 && (r.height8 - m.height8).abs() <= 8, "sample {i}: size");
            let (mut matching, mut total) = (0usize, 0usize);
            for f in 0..r.height8 {
                for c in 0..r.width8 {
                    let k_r = r.cells[(f * r.width8 + c) as usize];
                    // Same cell in BonConverter's grid.
                    let (gx, gy) = (r.x0 + c * r.cell, r.y0 - f * r.cell);
                    let (cm, fm) = ((gx - m.x0) / m.cell, (m.y0 - gy) / m.cell);
                    let k_m = if cm < 0 || fm < 0 || cm >= m.width8 || fm >= m.height8 {
                        [NO_DATA; 4]
                    } else {
                        m.cells[(fm * m.width8 + cm) as usize]
                    };
                    if k_r == [NO_DATA; 4] && k_m == [NO_DATA; 4] {
                        continue;
                    }
                    total += 1;
                    if k_r == k_m {
                        matching += 1;
                    }
                }
            }
            let pct = matching as f64 * 100.0 / total.max(1) as f64;
            eprintln!("sample {i}: cells with data: {total}, matching: {matching} ({pct:.2} %)");
            assert!(pct >= 97.0, "sample {i}: only {pct:.2} % of cells match");
            // Bytes 4..7 of each cell.
            assert!(r.tail.iter().all(|k| *k == CELL_TAIL), "sample {i}: different cell tail in the reference");
        }
    }

    /// Reads every `.srm` under `BONCONVERTER_SAMPLES` with the same reader:
    /// signature, grid, cell tail and valid codes in each used channel.
    #[test]
    #[ignore]
    fn reads_sample_srm_files() {
        let Some(dir) = samples_dir() else { return };
        for (i, p) in find_files(&dir, &|p| has_ext(p, "srm")).into_iter().enumerate() {
            let b = std::fs::read(&p).unwrap();
            let l = Decoded::from(&b);
            assert!(l.cell >= 1 && l.cell <= MAX_CELL && (l.cell as u64).is_power_of_two(), "file {i}: cell {}", l.cell);
            assert!(l.tail.iter().all(|k| *k == CELL_TAIL), "file {i}: cell tail");
            assert!(l.cells.iter().any(|k| *k != [NO_DATA; 4]), "file {i}: no cell with data");
            for ch in 0..CHANNELS {
                let used: std::collections::BTreeSet<u8> =
                    l.cells.iter().map(|k| k[ch]).filter(|k| *k != NO_DATA && *k != 0).collect();
                if used.is_empty() {
                    continue;
                }
                assert!(l.scale[ch] > 0, "file {i}: Product {} has codes but no scale", ch + 1);
                let rates: Vec<u32> = used.iter().map(|k| decode(*k, l.base[ch], l.scale[ch]).unwrap()).collect();
                let max = if ch == 0 { SEED_MAX } else { OTHER_MAX } as u32;
                assert!(rates.iter().all(|r| *r <= max + 16), "file {i}: Product {} rates {rates:?}", ch + 1);
                eprintln!("file {i}: Product {} = {rates:?}", ch + 1);
            }
        }
    }
}
