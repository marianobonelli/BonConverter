//! From grid to polygons: grid formats (Vcom, `.srm`, `.pre`, grid ISOXML)
//! store one rate per cell; to write them again in another format, cells
//! with the same rates are merged into polygons (with holes), in WGS84
//! degrees.
//!
//! The boundary of each class is traced keeping the class on the left:
//! outer rings come out counterclockwise and holes clockwise. Where two cells
//! of the same class touch only at a corner, the trace always turns left, so
//! there are two rings touching at one point and no ring visits the same
//! vertex twice. Only the vertices where the boundary changes direction are
//! kept.

use std::collections::HashMap;

use super::ImportZone;
use crate::rx::geom::{point_in_ring, Polygon, Ring};

/// Class grid in degrees: cell (row `r`, column `c`) covers
/// `[west + c·cell_lon, west + (c+1)·cell_lon) × [south + r·cell_lat, …)`.
#[derive(Clone, Debug)]
pub struct Grid {
    pub west: f64,
    pub south: f64,
    pub cell_lon: f64,
    pub cell_lat: f64,
    pub width: usize,
    pub height: usize,
    /// Class of each cell, row by row starting with the **southern** one,
    /// each row from west to east. `None` = outside the map.
    pub cells: Vec<Option<u32>>,
}

/// Rate grid: like [`Grid`] but with `products` rates per cell.
#[derive(Clone, Debug)]
pub struct RateGrid {
    pub west: f64,
    pub south: f64,
    pub cell_lon: f64,
    pub cell_lat: f64,
    pub width: usize,
    pub height: usize,
    pub products: usize,
    /// `(row · width + column) · products + product`, row 0 = the southern
    /// one. A cell with every product `None` is outside.
    pub rates: Vec<Option<f64>>,
}

/// Zones (one per rate combination) of a rate grid.
pub fn zones(g: &RateGrid) -> Vec<ImportZone> {
    assert_eq!(g.rates.len(), g.width * g.height * g.products, "rate grid has the wrong size");
    let mut classes: Vec<Vec<Option<f64>>> = Vec::new();
    let mut index: HashMap<Vec<Option<i64>>, u32> = HashMap::new();
    let mut cells = Vec::with_capacity(g.width * g.height);
    for chunk in g.rates.chunks(g.products.max(1)) {
        if g.products == 0 || chunk.iter().all(Option::is_none) {
            cells.push(None);
            continue;
        }
        let key: Vec<Option<i64>> = chunk.iter().map(|r| r.map(|v| (v * 1e6).round() as i64)).collect();
        let id = *index.entry(key).or_insert_with(|| {
            classes.push(chunk.to_vec());
            (classes.len() - 1) as u32
        });
        cells.push(Some(id));
    }
    let grid = Grid { west: g.west, south: g.south, cell_lon: g.cell_lon, cell_lat: g.cell_lat, width: g.width, height: g.height, cells };
    polygonize(&grid)
        .into_iter()
        .map(|(class, polygons)| ImportZone { polygons, rates: classes[class as usize].clone() })
        .collect()
}

// Directions in counterclockwise order: turning left is +1.
const E: u8 = 0;
const N: u8 = 1;
const W: u8 = 2;
const S: u8 = 3;

struct Edge {
    class: u32,
    from: (u32, u32),
    dir: u8,
}

fn step((x, y): (u32, u32), dir: u8) -> (u32, u32) {
    match dir {
        E => (x + 1, y),
        N => (x, y + 1),
        W => (x - 1, y),
        _ => (x, y - 1),
    }
}

/// Polygons of each class, in the order the classes first appear. Rings
/// come out closed (first vertex = last).
pub fn polygonize(g: &Grid) -> Vec<(u32, Vec<Polygon>)> {
    assert_eq!(g.cells.len(), g.width * g.height, "grid has the wrong size");
    let (w, h) = (g.width as i64, g.height as i64);
    let cls = |c: i64, r: i64| -> Option<u32> {
        if c < 0 || r < 0 || c >= w || r >= h {
            None
        } else {
            g.cells[(r * w + c) as usize]
        }
    };

    // Boundary edges, with the class on the left.
    let mut edges: Vec<Edge> = Vec::new();
    let mut first_seen: Vec<u32> = Vec::new();
    for r in 0..h {
        for c in 0..w {
            let Some(k) = cls(c, r) else { continue };
            if !first_seen.contains(&k) {
                first_seen.push(k);
            }
            let (x, y) = (c as u32, r as u32);
            if cls(c, r - 1) != Some(k) {
                edges.push(Edge { class: k, from: (x, y), dir: E });
            }
            if cls(c + 1, r) != Some(k) {
                edges.push(Edge { class: k, from: (x + 1, y), dir: N });
            }
            if cls(c, r + 1) != Some(k) {
                edges.push(Edge { class: k, from: (x + 1, y + 1), dir: W });
            }
            if cls(c - 1, r) != Some(k) {
                edges.push(Edge { class: k, from: (x, y + 1), dir: S });
            }
        }
    }
    // Edges leaving each vertex, per class (two at a corner where the class
    // touches itself diagonally).
    let mut out: HashMap<(u32, (u32, u32)), [u32; 2]> = HashMap::with_capacity(edges.len());
    for (i, e) in edges.iter().enumerate() {
        let slot = out.entry((e.class, e.from)).or_insert([u32::MAX; 2]);
        if slot[0] == u32::MAX {
            slot[0] = i as u32;
        } else {
            slot[1] = i as u32;
        }
    }

    // Rings per class: (grid vertices, signed area × 2).
    type GridRing = (Vec<(u32, u32)>, i64);
    let mut rings: HashMap<u32, Vec<GridRing>> = HashMap::new();
    let mut used = vec![false; edges.len()];
    for start in 0..edges.len() {
        if used[start] {
            continue;
        }
        let class = edges[start].class;
        let mut path: Vec<usize> = Vec::new();
        let mut cur = start;
        loop {
            used[cur] = true;
            path.push(cur);
            let e = &edges[cur];
            let to = step(e.from, e.dir);
            let Some(cands) = out.get(&(class, to)) else { break };
            let pick = cands
                .iter()
                .filter(|&&i| i != u32::MAX)
                .map(|&i| i as usize)
                .filter(|&i| !used[i] || i == start)
                .min_by_key(|&i| match (edges[i].dir + 4 - e.dir) % 4 {
                    1 => 0, // left
                    0 => 1, // straight
                    _ => 2, // right
                });
            match pick {
                Some(i) if i == start => break,
                Some(i) => cur = i,
                None => break,
            }
        }
        // Only the vertices where the direction changes.
        let n = path.len();
        let verts: Vec<(u32, u32)> = (0..n)
            .filter(|&i| edges[path[i]].dir != edges[path[(i + n - 1) % n]].dir)
            .map(|i| edges[path[i]].from)
            .collect();
        if verts.len() < 3 {
            continue;
        }
        let area2: i64 = (0..verts.len())
            .map(|i| {
                let (a, b) = (verts[i], verts[(i + 1) % verts.len()]);
                a.0 as i64 * b.1 as i64 - b.0 as i64 * a.1 as i64
            })
            .sum();
        rings.entry(class).or_default().push((verts, area2));
    }

    let to_deg = |(x, y): (u32, u32)| (g.west + x as f64 * g.cell_lon, g.south + y as f64 * g.cell_lat);
    let as_f = |v: &[(u32, u32)]| -> Vec<(f64, f64)> { v.iter().map(|&(x, y)| (x as f64, y as f64)).collect() };
    let close = |mut r: Ring| {
        if let Some(&p) = r.first() {
            r.push(p);
        }
        r
    };

    let mut result = Vec::new();
    for class in first_seen {
        let Some(list) = rings.remove(&class) else { continue };
        let (outers, holes): (Vec<_>, Vec<_>) = list.into_iter().partition(|(_, a)| *a > 0);
        let outer_f: Vec<Vec<(f64, f64)>> = outers.iter().map(|(v, _)| as_f(v)).collect();
        let bbox: Vec<(u32, u32, u32, u32)> = outers
            .iter()
            .map(|(v, _)| {
                v.iter().fold((u32::MAX, u32::MAX, 0, 0), |(a, b, c, d), &(x, y)| (a.min(x), b.min(y), c.max(x), d.max(y)))
            })
            .collect();
        let mut polys: Vec<Polygon> = outers
            .iter()
            .map(|(v, _)| Polygon { outer: close(v.iter().map(|&p| to_deg(p)).collect()), holes: Vec::new() })
            .collect();
        for (hv, _) in holes {
            let (a, b) = (hv[0], hv[1]);
            let (mx, my) = ((a.0 as f64 + b.0 as f64) / 2.0, (a.1 as f64 + b.1 as f64) / 2.0);
            // Test point: the middle of the hole's first edge, a quarter of a
            // cell towards the class (which lies to the left of the edge).
            let (dx, dy) = ((b.0 as f64 - a.0 as f64).signum(), (b.1 as f64 - a.1 as f64).signum());
            let p = (mx - dy * 0.25, my + dx * 0.25);
            let owner = (0..outers.len())
                .filter(|&i| {
                    let (x0, y0, x1, y1) = bbox[i];
                    p.0 > x0 as f64 && p.0 < x1 as f64 && p.1 > y0 as f64 && p.1 < y1 as f64 && point_in_ring(p, &outer_f[i])
                })
                .min_by_key(|&i| outers[i].1);
            if let Some(i) = owner {
                polys[i].holes.push(close(hv.iter().map(|&p| to_deg(p)).collect()));
            }
        }
        result.push((class, polys));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(width: usize, rows_north_first: &[&str]) -> Grid {
        let height = rows_north_first.len();
        let mut cells = Vec::new();
        for row in rows_north_first.iter().rev() {
            assert_eq!(row.len(), width);
            cells.extend(row.chars().map(|c| if c == '.' { None } else { Some(c as u32 - 'a' as u32) }));
        }
        Grid { west: 0.0, south: 0.0, cell_lon: 1.0, cell_lat: 1.0, width, height, cells }
    }

    fn signed_area(r: &[(f64, f64)]) -> f64 {
        r.windows(2).map(|w| w[0].0 * w[1].1 - w[1].0 * w[0].1).sum::<f64>() / 2.0
    }

    #[test]
    fn a_block_is_one_square_with_only_its_corners() {
        let out = polygonize(&grid(3, &["aaa", "aaa"]));
        assert_eq!(out.len(), 1);
        let p = &out[0].1;
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].outer, vec![(0.0, 0.0), (3.0, 0.0), (3.0, 2.0), (0.0, 2.0), (0.0, 0.0)]);
        assert!(p[0].holes.is_empty());
    }

    #[test]
    fn a_zone_inside_another_is_a_hole_plus_an_island() {
        let out = polygonize(&grid(4, &["aaaa", "abba", "abba", "aaaa"]));
        let a = &out.iter().find(|(k, _)| *k == 0).unwrap().1;
        let b = &out.iter().find(|(k, _)| *k == 1).unwrap().1;
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].holes.len(), 1);
        assert!(signed_area(&a[0].outer) > 0.0 && signed_area(&a[0].holes[0]) < 0.0);
        assert_eq!(signed_area(&a[0].outer) + signed_area(&a[0].holes[0]), 12.0);
        assert_eq!(b.len(), 1);
        assert_eq!(signed_area(&b[0].outer), 4.0);
    }

    #[test]
    fn cells_touching_by_a_corner_are_separate_rings() {
        let out = polygonize(&grid(2, &["a.", ".a"]));
        assert_eq!(out[0].1.len(), 2);
        for p in &out[0].1 {
            assert_eq!(p.outer.len(), 5);
            assert_eq!(signed_area(&p.outer), 1.0);
        }
    }

    #[test]
    fn a_hole_with_an_island_of_the_same_class_inside() {
        let out = polygonize(&grid(5, &["aaaaa", "a...a", "a.a.a", "a...a", "aaaaa"]));
        let a = &out[0].1;
        assert_eq!(a.len(), 2);
        let big = a.iter().find(|p| p.holes.len() == 1).unwrap();
        assert_eq!(signed_area(&big.outer), 25.0);
        let small = a.iter().find(|p| p.holes.is_empty()).unwrap();
        assert_eq!(signed_area(&small.outer), 1.0);
    }

    #[test]
    fn an_l_shape_keeps_its_six_corners() {
        let out = polygonize(&grid(3, &["a..", "a..", "aaa"]));
        assert_eq!(out[0].1[0].outer.len(), 7);
        assert_eq!(signed_area(&out[0].1[0].outer), 5.0);
    }

    #[test]
    fn rate_grid_groups_cells_by_their_rate_combination() {
        let g = RateGrid {
            west: -60.0,
            south: -34.0,
            cell_lon: 0.001,
            cell_lat: 0.001,
            width: 3,
            height: 1,
            products: 2,
            rates: vec![Some(1.0), Some(2.0), Some(1.0), Some(2.0), None, None],
        };
        let z = zones(&g);
        assert_eq!(z.len(), 1);
        assert_eq!(z[0].rates, vec![Some(1.0), Some(2.0)]);
        let outer = &z[0].polygons[0].outer;
        assert_eq!(outer.len(), 5);
        assert!((outer[1].0 - (-59.998)).abs() < 1e-12);
    }
}
