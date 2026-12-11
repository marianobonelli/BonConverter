//! Prescription geometry: polygons with holes and area in hectares. Edge
//! smoothing is done by the external smoothing crate (`edge_smooth`).

pub type Ring = Vec<(f64, f64)>;

#[derive(Clone, Debug, PartialEq)]
pub struct Polygon {
    pub outer: Ring,
    pub holes: Vec<Ring>,
}

impl Polygon {
    pub fn vertex_count(&self) -> usize {
        self.outer.len() + self.holes.iter().map(Vec::len).sum::<usize>()
    }

    /// Rings for the shapefile writer (outer first; the writer orients each
    /// one as ESRI requires).
    pub fn rings(&self) -> Vec<Ring> {
        let mut out = Vec::with_capacity(1 + self.holes.len());
        out.push(closed(&self.outer));
        out.extend(self.holes.iter().map(|h| closed(h)));
        out
    }
}

/// The closed ring (first vertex == last), as shapefiles require.
pub fn closed(ring: &[(f64, f64)]) -> Ring {
    let mut r = ring.to_vec();
    if r.len() >= 2 && r.first() != r.last() {
        r.push(r[0]);
    }
    r
}

pub(super) fn point_in_ring(p: (f64, f64), ring: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = ring.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = ring[i];
        let (xj, yj) = ring[j];
        if (yi > p.1) != (yj > p.1) && p.0 < (xj - xi) * (p.1 - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Builds polygons from the rings of a shapefile record: a ring inside an
/// odd number of other rings is a hole of the smallest outer ring that
/// contains it. Winding order is ignored (some programs don't follow the
/// ESRI convention).
pub fn rings_to_polygons(rings: Vec<Ring>) -> Vec<Polygon> {
    let rings: Vec<Ring> = rings.into_iter().filter(|r| distinct_points(r) >= 3).collect();
    let depth: Vec<usize> = rings
        .iter()
        .enumerate()
        .map(|(i, r)| {
            rings
                .iter()
                .enumerate()
                .filter(|(j, other)| *j != i && point_in_ring(r[0], other))
                .count()
        })
        .collect();

    let outer_idx: Vec<usize> = (0..rings.len()).filter(|&i| depth[i].is_multiple_of(2)).collect();
    let mut polygons: Vec<Polygon> =
        outer_idx.iter().map(|&i| Polygon { outer: rings[i].clone(), holes: Vec::new() }).collect();
    for i in (0..rings.len()).filter(|&i| !depth[i].is_multiple_of(2)) {
        // The smallest outer ring that contains it.
        let owner = outer_idx
            .iter()
            .enumerate()
            .filter(|(_, &o)| point_in_ring(rings[i][0], &rings[o]))
            .min_by(|(_, &a), (_, &b)| ring_area_m2(&rings[a]).total_cmp(&ring_area_m2(&rings[b])))
            .map(|(k, _)| k);
        if let Some(k) = owner {
            polygons[k].holes.push(rings[i].clone());
        }
    }
    polygons
}

/// A point inside the ring (not necessarily the centroid: in a concave
/// ring the centroid can fall outside).
pub fn interior_point(ring: &[(f64, f64)]) -> Option<(f64, f64)> {
    let n = ring.len();
    if n < 3 {
        return None;
    }
    let (sx, sy) = ring.iter().fold((0.0, 0.0), |(a, b), p| (a + p.0, b + p.1));
    let centroid = (sx / n as f64, sy / n as f64);
    if point_in_ring(centroid, ring) {
        return Some(centroid);
    }
    // Midpoints of diagonals from each vertex, until one falls inside.
    for i in 0..n {
        for j in (i + 2)..n {
            let m = ((ring[i].0 + ring[j].0) / 2.0, (ring[i].1 + ring[j].1) / 2.0);
            if point_in_ring(m, ring) {
                return Some(m);
            }
        }
    }
    None
}

pub fn polygon_contains(p: (f64, f64), poly: &Polygon) -> bool {
    point_in_ring(p, &poly.outer) && !poly.holes.iter().any(|h| point_in_ring(p, h))
}

/// Holes not covered by any other zone. In many exported maps a zone with a
/// different rate sits "inside" another one as hole + island: that's fine,
/// the field is still covered. What needs a warning is a hole with no rate.
pub fn uncovered_holes(polygons: &[&Polygon]) -> usize {
    let mut count = 0;
    for (i, p) in polygons.iter().enumerate() {
        for hole in &p.holes {
            let Some(pt) = interior_point(hole) else { continue };
            let covered = polygons.iter().enumerate().any(|(j, other)| j != i && polygon_contains(pt, other));
            if !covered {
                count += 1;
            }
        }
    }
    count
}

fn distinct_points(r: &[(f64, f64)]) -> usize {
    let mut n = r.len();
    if n >= 2 && r.first() == r.last() {
        n -= 1;
    }
    n
}

const EARTH_RADIUS: f64 = 6_378_137.0;

/// Area of a ring in m² on the sphere (the formula Turf and Mapbox use):
/// for farm fields the error against the ellipsoid is a few tenths of a
/// percent.
pub fn ring_area_m2(ring: &[(f64, f64)]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    let mut total = 0.0;
    for i in 0..n {
        let (lon1, lat1) = ring[i];
        let (lon2, lat2) = ring[(i + 1) % n];
        total += (lon2 - lon1).to_radians() * (2.0 + lat1.to_radians().sin() + lat2.to_radians().sin());
    }
    (total * EARTH_RADIUS * EARTH_RADIUS / 2.0).abs()
}

pub fn polygon_area_ha(p: &Polygon) -> f64 {
    let holes: f64 = p.holes.iter().map(|h| ring_area_m2(h)).sum();
    ((ring_area_m2(&p.outer) - holes) / 10_000.0).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, side: f64) -> Ring {
        vec![(x0, y0), (x0 + side, y0), (x0 + side, y0 + side), (x0, y0 + side), (x0, y0)]
    }

    #[test]
    fn nesting_decides_holes_regardless_of_winding() {
        let outer = square(0.0, 0.0, 0.01);
        let hole = square(0.002, 0.002, 0.002);
        let island = square(0.003, 0.003, 0.0005); // inside the hole: another part
        let other = square(0.02, 0.0, 0.01);
        let polys = rings_to_polygons(vec![hole.clone(), outer.clone(), island.clone(), other.clone()]);
        assert_eq!(polys.len(), 3);
        let main = polys.iter().find(|p| p.outer == outer).unwrap();
        assert_eq!(main.holes, vec![hole]);
        assert!(polys.iter().any(|p| p.outer == island && p.holes.is_empty()));
        assert!(polys.iter().any(|p| p.outer == other));
    }

    #[test]
    fn area_of_a_one_hectare_square() {
        // 100 m × 100 m at -38.37° latitude.
        let lat: f64 = -38.37;
        let dlat = 100.0 / (EARTH_RADIUS * std::f64::consts::PI / 180.0);
        let dlon = dlat / lat.to_radians().cos();
        let ring = vec![(-58.0, lat), (-58.0 + dlon, lat), (-58.0 + dlon, lat + dlat), (-58.0, lat + dlat), (-58.0, lat)];
        let ha = ring_area_m2(&ring) / 10_000.0;
        assert!((ha - 1.0).abs() < 0.01, "{ha}");
    }
}
