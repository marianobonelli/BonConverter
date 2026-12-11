//! Input coordinate systems. Monitors need WGS84 in degrees, but a map made
//! in QGIS or ArcGIS often comes in UTM or in Argentina's Gauss-Krüger zones
//! (POSGAR or Campo Inchauspe). This module reads the `.prj` (WKT 1, ESRI or
//! GDAL flavour, or WKT 2) or the EPSG code of a GeoJSON and converts to
//! WGS84: inverse transverse Mercator (Krüger series, millimetre error within
//! the zone) and, if the datum is not WGS84, the Helmert transformation PROJ
//! uses by default.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ellipsoid {
    pub a: f64,
    pub inv_f: f64,
}

pub const WGS84: Ellipsoid = Ellipsoid { a: 6_378_137.0, inv_f: 298.257_223_563 };
const INTERNATIONAL_1924: Ellipsoid = Ellipsoid { a: 6_378_388.0, inv_f: 297.0 };
const SOUTH_AMERICAN_1969: Ellipsoid = Ellipsoid { a: 6_378_160.0, inv_f: 298.25 };

impl Ellipsoid {
    fn f(&self) -> f64 {
        if self.inv_f > 0.0 {
            1.0 / self.inv_f
        } else {
            0.0
        }
    }

    fn e2(&self) -> f64 {
        let f = self.f();
        f * (2.0 - f)
    }

    /// WGS84 or GRS80 (POSGAR, SIRGAS): they differ by tenths of a mm.
    fn is_wgs84_like(&self) -> bool {
        (self.a - WGS84.a).abs() < 0.5 && (self.inv_f - WGS84.inv_f).abs() < 0.001
    }
}

/// Conversion to WGS84 (Helmert, "position vector" convention like TOWGS84):
/// translation in metres, rotations in arc seconds, scale in ppm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ToWgs84 {
    pub t: [f64; 3],
    pub r: [f64; 3],
    pub s_ppm: f64,
}

/// Campo Inchauspe → WGS84, EPSG:1127 (±9 m): the one PROJ uses in Argentina.
const INCHAUSPE: ToWgs84 = ToWgs84 { t: [-148.0, 136.0, 90.0], r: [0.0; 3], s_ppm: 0.0 };
/// SAD69 → WGS84, EPSG:1864 (±19 m).
const SAD69: ToWgs84 = ToWgs84 { t: [-57.0, 1.0, -41.0], r: [0.0; 3], s_ppm: 0.0 };
/// POSGAR 2007 → WGS84, EPSG:9264 (±0.5 m): half a metre, but it's the one
/// PROJ (and QGIS when reprojecting) uses.
const POSGAR07: ToWgs84 = ToWgs84 { t: [-0.41, 0.46, -0.35], r: [0.0; 3], s_ppm: 0.0 };

/// Transformations with an error of about 10 m: the user is warned.
fn is_coarse(t: &Option<ToWgs84>) -> bool {
    matches!(t, Some(t) if *t == INCHAUSPE || *t == SAD69)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TransverseMercator {
    pub lat0: f64,
    pub lon0: f64,
    pub k0: f64,
    /// False easting and false northing, in metres.
    pub fe: f64,
    pub fn_: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Crs {
    pub name: String,
    pub ellipsoid: Ellipsoid,
    pub to_wgs84: Option<ToWgs84>,
    pub projection: Option<TransverseMercator>,
    /// Metres per unit of the projected coordinates.
    pub unit_m: f64,
    /// Warning for the user (approximate transformation or unknown datum).
    pub note: Option<String>,
}

impl Crs {
    fn geographic(name: &str, ellipsoid: Ellipsoid, to_wgs84: Option<ToWgs84>) -> Crs {
        Crs { name: name.to_string(), ellipsoid, to_wgs84, projection: None, unit_m: 1.0, note: None }
    }

    fn projected(name: &str, ellipsoid: Ellipsoid, to_wgs84: Option<ToWgs84>, tm: TransverseMercator) -> Crs {
        Crs { projection: Some(tm), ..Crs::geographic(name, ellipsoid, to_wgs84) }
    }

    /// Already in WGS84 (or equivalent) and in degrees: nothing to do.
    pub fn is_wgs84(&self) -> bool {
        self.projection.is_none() && self.to_wgs84.is_none()
    }

    /// A point in the source system to WGS84 (longitude, latitude).
    pub fn to_wgs84(&self, p: (f64, f64)) -> (f64, f64) {
        let (lon, lat) = match &self.projection {
            Some(tm) => tm.inverse(&self.ellipsoid, p.0 * self.unit_m, p.1 * self.unit_m),
            None => p,
        };
        match &self.to_wgs84 {
            None => (lon, lat),
            Some(h) => {
                let xyz = geodetic_to_ecef(&self.ellipsoid, lon, lat);
                ecef_to_geodetic(&WGS84, helmert(h, xyz))
            }
        }
    }
}

// ---------------------------------------------------------------------
// Math
// ---------------------------------------------------------------------

impl TransverseMercator {
    /// (easting, northing) in metres to (longitude, latitude) in degrees, on
    /// the datum's ellipsoid. Krüger series up to n³ (as in the UTM
    /// definition): millimetre error 3° from the central meridian.
    fn inverse(&self, ell: &Ellipsoid, x: f64, y: f64) -> (f64, f64) {
        let f = ell.f();
        let n = f / (2.0 - f);
        let (n2, n3) = (n * n, n * n * n);
        let big_a = ell.a / (1.0 + n) * (1.0 + n2 / 4.0 + n2 * n2 / 64.0);
        let alpha = [n / 2.0 - 2.0 * n2 / 3.0 + 5.0 * n3 / 16.0, 13.0 * n2 / 48.0 - 3.0 * n3 / 5.0, 61.0 * n3 / 240.0];
        let beta = [n / 2.0 - 2.0 * n2 / 3.0 + 37.0 * n3 / 96.0, n2 / 48.0 + n3 / 15.0, 17.0 * n3 / 480.0];
        let delta = [2.0 * n - 2.0 * n2 / 3.0 - 2.0 * n3, 7.0 * n2 / 3.0 - 8.0 * n3 / 5.0, 56.0 * n3 / 15.0];

        // ξ of the origin parallel on the central meridian (with -90°, as in
        // the Argentine zones, it gives -π/2: northings count from the pole).
        let xi0 = {
            let s = self.lat0.to_radians().sin();
            let c = 2.0 * n.sqrt() / (1.0 + n);
            let xp = (s.atanh() - c * (c * s).atanh()).sinh().atan();
            xp + (1..=3).map(|j| alpha[j - 1] * (2.0 * j as f64 * xp).sin()).sum::<f64>()
        };
        let xi = (y - self.fn_) / (self.k0 * big_a) + xi0;
        let eta = (x - self.fe) / (self.k0 * big_a);
        let (mut xip, mut etap) = (xi, eta);
        for j in 1..=3 {
            let k = 2.0 * j as f64;
            xip -= beta[j - 1] * (k * xi).sin() * (k * eta).cosh();
            etap -= beta[j - 1] * (k * xi).cos() * (k * eta).sinh();
        }
        let chi = (xip.sin() / etap.cosh()).asin();
        let phi = chi + (1..=3).map(|j| delta[j - 1] * (2.0 * j as f64 * chi).sin()).sum::<f64>();
        let lon = self.lon0 + etap.sinh().atan2(xip.cos()).to_degrees();
        (lon, phi.to_degrees())
    }
}

fn geodetic_to_ecef(ell: &Ellipsoid, lon: f64, lat: f64) -> [f64; 3] {
    let (lon, lat) = (lon.to_radians(), lat.to_radians());
    let e2 = ell.e2();
    let n = ell.a / (1.0 - e2 * lat.sin().powi(2)).sqrt();
    [n * lat.cos() * lon.cos(), n * lat.cos() * lon.sin(), n * (1.0 - e2) * lat.sin()]
}

fn ecef_to_geodetic(ell: &Ellipsoid, [x, y, z]: [f64; 3]) -> (f64, f64) {
    let e2 = ell.e2();
    let p = x.hypot(y);
    let mut lat = z.atan2(p * (1.0 - e2));
    for _ in 0..6 {
        let n = ell.a / (1.0 - e2 * lat.sin().powi(2)).sqrt();
        lat = (z + e2 * n * lat.sin()).atan2(p);
    }
    (y.atan2(x).to_degrees(), lat.to_degrees())
}

fn helmert(h: &ToWgs84, [x, y, z]: [f64; 3]) -> [f64; 3] {
    let sec = std::f64::consts::PI / (180.0 * 3600.0);
    let (rx, ry, rz) = (h.r[0] * sec, h.r[1] * sec, h.r[2] * sec);
    let s = 1.0 + h.s_ppm * 1e-6;
    [
        h.t[0] + s * (x - rz * y + ry * z),
        h.t[1] + s * (rz * x + y - rx * z),
        h.t[2] + s * (-ry * x + rx * y + z),
    ]
}

// ---------------------------------------------------------------------
// EPSG codes (GeoJSON with "crs")
// ---------------------------------------------------------------------

fn utm(zone: u32, south: bool) -> TransverseMercator {
    TransverseMercator {
        lat0: 0.0,
        lon0: -183.0 + 6.0 * f64::from(zone),
        k0: 0.9996,
        fe: 500_000.0,
        fn_: if south { 10_000_000.0 } else { 0.0 },
    }
}

/// Argentina's Gauss-Krüger zones (1 to 7).
fn ar_zone(n: u32) -> TransverseMercator {
    TransverseMercator {
        lat0: -90.0,
        lon0: -72.0 + 3.0 * (f64::from(n) - 1.0),
        k0: 1.0,
        fe: f64::from(n) * 1_000_000.0 + 500_000.0,
        fn_: 0.0,
    }
}

/// The coordinate systems commonly used in the region.
pub fn from_epsg(code: u32) -> Option<Crs> {
    let name = format!("EPSG:{code}");
    let n = name.as_str();
    let inch = Some(INCHAUSPE);
    let sad = Some(SAD69);
    Some(match code {
        // Geographic systems equivalent to WGS84: WGS84, SIRGAS 2000, POSGAR 2007/98/94, ETRS89.
        4326 | 4674 | 4190 | 4694 | 4258 => Crs::geographic(n, WGS84, None),
        5340 => Crs::geographic(n, WGS84, Some(POSGAR07)),
        4221 => Crs::geographic(n, INTERNATIONAL_1924, inch),
        4618 => Crs::geographic(n, SOUTH_AMERICAN_1969, sad),
        32601..=32660 => Crs::projected(n, WGS84, None, utm(code - 32600, false)),
        32701..=32760 => Crs::projected(n, WGS84, None, utm(code - 32700, true)),
        // SIRGAS 2000 / UTM 17S-25S and SAD69 / UTM 17S-25S.
        31977..=31985 => Crs::projected(n, WGS84, None, utm(code - 31960, true)),
        29187..=29195 => Crs::projected(n, SOUTH_AMERICAN_1969, sad, utm(code - 29170, true)),
        // Argentine zones: POSGAR 2007, POSGAR 98, POSGAR 94, Campo Inchauspe.
        5343..=5349 => Crs::projected(n, WGS84, Some(POSGAR07), ar_zone(code - 5342)),
        22171..=22177 => Crs::projected(n, WGS84, None, ar_zone(code - 22170)),
        22181..=22187 => Crs::projected(n, WGS84, None, ar_zone(code - 22180)),
        22191..=22197 => Crs::projected(n, INTERNATIONAL_1924, inch, ar_zone(code - 22190)),
        _ => return None,
    })
    .map(|mut c| {
        if is_coarse(&c.to_wgs84) {
            c.note = Some(shift_note(&c.name));
        }
        c
    })
}

/// "urn:ogc:def:crs:EPSG::32721", "EPSG:32721", ".../EPSG/0/32721" or CRS84.
pub fn epsg_from_name(name: &str) -> Option<u32> {
    if name.to_ascii_uppercase().contains("CRS84") {
        return Some(4326);
    }
    let digits: String = name.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    digits.parse().ok()
}

fn shift_note(name: &str) -> String {
    format!("{name} was converted to WGS84 with PROJ's standard transformation (accurate to about 10 m): if the map has to line up to the metre, export it in WGS84 or POSGAR from your GIS.")
}

// ---------------------------------------------------------------------
// WKT (.prj)
// ---------------------------------------------------------------------

#[derive(Debug)]
enum Wkt {
    Node(String, Vec<Wkt>),
    Str(String),
    Num(f64),
    Word,
}

impl Wkt {
    fn is(&self, keys: &[&str]) -> bool {
        matches!(self, Wkt::Node(k, _) if keys.iter().any(|w| k.eq_ignore_ascii_case(w)))
    }

    fn children(&self) -> &[Wkt] {
        match self {
            Wkt::Node(_, c) => c,
            _ => &[],
        }
    }

    fn child(&self, keys: &[&str]) -> Option<&Wkt> {
        self.children().iter().find(|c| c.is(keys))
    }

    fn deep(&self, keys: &[&str]) -> Option<&Wkt> {
        self.children().iter().find_map(|c| if c.is(keys) { Some(c) } else { c.deep(keys) })
    }

    fn all_deep<'a>(&'a self, keys: &[&str], out: &mut Vec<&'a Wkt>) {
        for c in self.children() {
            if c.is(keys) {
                out.push(c);
            }
            c.all_deep(keys, out);
        }
    }

    fn name(&self) -> &str {
        self.children().iter().find_map(|c| if let Wkt::Str(s) = c { Some(s.as_str()) } else { None }).unwrap_or("")
    }

    fn num(&self, i: usize) -> Option<f64> {
        self.children().iter().filter_map(|c| if let Wkt::Num(v) = c { Some(*v) } else { None }).nth(i)
    }
}

fn parse_wkt(text: &str) -> Option<Wkt> {
    fn item(c: &[char], i: &mut usize) -> Option<Wkt> {
        while *i < c.len() && c[*i].is_whitespace() {
            *i += 1;
        }
        if *i >= c.len() {
            return None;
        }
        if c[*i] == '"' {
            let mut s = String::new();
            *i += 1;
            while *i < c.len() {
                if c[*i] == '"' {
                    if c.get(*i + 1) == Some(&'"') {
                        s.push('"');
                        *i += 2;
                        continue;
                    }
                    *i += 1;
                    break;
                }
                s.push(c[*i]);
                *i += 1;
            }
            return Some(Wkt::Str(s));
        }
        let start = *i;
        while *i < c.len() && !"[](),\"".contains(c[*i]) {
            *i += 1;
        }
        let token: String = c[start..*i].iter().collect::<String>().trim().to_string();
        if *i < c.len() && (c[*i] == '[' || c[*i] == '(') {
            *i += 1;
            let mut children = Vec::new();
            loop {
                children.push(item(c, i)?);
                while *i < c.len() && c[*i].is_whitespace() {
                    *i += 1;
                }
                match c.get(*i) {
                    Some(',') => *i += 1,
                    Some(']') | Some(')') => {
                        *i += 1;
                        break;
                    }
                    _ => return None,
                }
            }
            return Some(Wkt::Node(token, children));
        }
        Some(token.parse::<f64>().map(Wkt::Num).unwrap_or(Wkt::Word))
    }
    let chars: Vec<char> = text.trim().trim_start_matches('\u{feff}').chars().collect();
    item(&chars, &mut 0)
}

fn norm(s: &str) -> String {
    s.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase()
}

/// Error message for a `.prj` that can't be parsed (`read` checks for it to
/// fall back to WGS84).
pub const PRJ_UNREADABLE: &str = "cannot parse the .prj";

/// The coordinate system of a `.prj`. Error if it is a projection we can't
/// convert (Lambert, Mercator, ...).
pub fn from_wkt(text: &str) -> Result<Crs, String> {
    let root = parse_wkt(text).ok_or_else(|| PRJ_UNREADABLE.to_string())?;
    let root = if root.is(&["COMPD_CS", "COMPOUNDCRS"]) {
        root.children().iter().find(|c| matches!(c, Wkt::Node(..))).ok_or(PRJ_UNREADABLE)?
    } else {
        &root
    };
    const PROJ: [&str; 2] = ["PROJCS", "PROJCRS"];
    const GEOG: [&str; 5] = ["GEOGCS", "GEOGCRS", "GEODCRS", "BASEGEOGCRS", "BASEGEODCRS"];
    let geog = if root.is(&PROJ) {
        root.deep(&GEOG).ok_or("the .prj does not state the datum")?
    } else if root.is(&GEOG) {
        root
    } else {
        return Err(PRJ_UNREADABLE.into());
    };
    let name = root.name().to_string();

    let datum = geog.deep(&["DATUM", "TRF"]);
    let datum_name = datum.map(Wkt::name).unwrap_or("");
    let ellipsoid = geog
        .deep(&["SPHEROID", "ELLIPSOID"])
        .and_then(|e| Some(Ellipsoid { a: e.num(0)?, inv_f: e.num(1)? }))
        .unwrap_or(WGS84);
    let towgs84 = geog.deep(&["TOWGS84"]).map(|t| {
        let v: Vec<f64> = (0..7).map(|i| t.num(i).unwrap_or(0.0)).collect();
        ToWgs84 { t: [v[0], v[1], v[2]], r: [v[3], v[4], v[5]], s_ppm: v[6] }
    });

    let d = norm(datum_name);
    let mut note = None;
    let to_wgs84 = match towgs84 {
        Some(t) if t.t.iter().chain(&t.r).all(|v| *v == 0.0) && t.s_ppm == 0.0 => None,
        Some(t) => Some(t),
        None if d.contains("inchauspe") => Some(INCHAUSPE),
        None if d.contains("southamerican1969") || d.contains("sad69") || d.contains("sad1969") => Some(SAD69),
        None if d.contains("posgar2007") || d.contains("argentinas2007") => Some(POSGAR07),
        None if ellipsoid.is_wgs84_like() => None,
        None => {
            note = Some(format!(
                "the datum in the .prj ({datum_name}) has no known transformation to WGS84: it is used uncorrected and the map may be off by tens of metres."
            ));
            None
        }
    };
    if is_coarse(&to_wgs84) && note.is_none() {
        note = Some(shift_note(if name.is_empty() { datum_name } else { &name }));
    }

    if !root.is(&PROJ) {
        return Ok(Crs { note, ..Crs::geographic(&name, ellipsoid, to_wgs84) });
    }

    let method = root.deep(&["PROJECTION", "METHOD"]).map(Wkt::name).unwrap_or("");
    let m = norm(method);
    if !(m.contains("transversemercator") || m.contains("gausskruger")) || m.contains("south") {
        return Err(format!(
            "the prescription is in a projection BonConverter can't convert ({name}, {method}). Export it in WGS84 (EPSG:4326), UTM or Gauss-Krüger."
        ));
    }
    let mut params = Vec::new();
    root.all_deep(&["PARAMETER"], &mut params);
    let param = |names: &[&str]| params.iter().find(|p| names.contains(&norm(p.name()).as_str())).and_then(|p| p.num(0));
    // Coordinate unit: PROJCS's own UNIT (WKT 1).
    let unit_m = root.child(&["UNIT"]).and_then(|u| u.num(0)).filter(|u| *u > 0.0).unwrap_or(1.0);
    let tm = TransverseMercator {
        lat0: param(&["latitudeoforigin", "latitudeofnaturalorigin"]).unwrap_or(0.0),
        lon0: param(&["centralmeridian", "longitudeofnaturalorigin", "longitudeoforigin"])
            .ok_or_else(|| format!("the .prj ({name}) does not state the central meridian."))?,
        k0: param(&["scalefactor", "scalefactoratnaturalorigin"]).unwrap_or(1.0),
        fe: param(&["falseeasting"]).unwrap_or(0.0) * unit_m,
        fn_: param(&["falsenorthing"]).unwrap_or(0.0) * unit_m,
    };
    Ok(Crs { unit_m, note, ..Crs::projected(&name, ellipsoid, to_wgs84, tm) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const UTM21S: &str = r#"PROJCS["WGS_1984_UTM_Zone_21S",GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",10000000.0],PARAMETER["Central_Meridian",-57.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
    const POSGAR07_F5: &str = r#"PROJCS["POSGAR_2007_Argentina_Zone_5",GEOGCS["GCS_POSGAR_2007",DATUM["D_POSGAR_2007",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",5500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-60.0],PARAMETER["Scale_Factor",1.0],PARAMETER["Latitude_Of_Origin",-90.0],UNIT["Meter",1.0]]"#;
    const INCHAUSPE_F5_ESRI: &str = r#"PROJCS["Argentina_Zone_5",GEOGCS["GCS_Campo_Inchauspe",DATUM["D_Campo_Inchauspe",SPHEROID["International_1924",6378388.0,297.0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",5500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-60.0],PARAMETER["Scale_Factor",1.0],PARAMETER["Latitude_Of_Origin",-90.0],UNIT["Meter",1.0]]"#;
    const INCHAUSPE_F5_GDAL: &str = r#"PROJCS["Campo Inchauspe / Argentina 5",GEOGCS["Campo Inchauspe",DATUM["Campo_Inchauspe",SPHEROID["International 1924",6378388,297,AUTHORITY["EPSG","7022"]],AUTHORITY["EPSG","6221"]],PRIMEM["Greenwich",0,AUTHORITY["EPSG","8901"]],UNIT["degree",0.0174532925199433,AUTHORITY["EPSG","9122"]],AUTHORITY["EPSG","4221"]],PROJECTION["Transverse_Mercator"],PARAMETER["latitude_of_origin",-90],PARAMETER["central_meridian",-60],PARAMETER["scale_factor",1],PARAMETER["false_easting",5500000],PARAMETER["false_northing",0],UNIT["metre",1,AUTHORITY["EPSG","9001"]],AUTHORITY["EPSG","22195"]]"#;
    const POSGAR07_F5_WKT2: &str = r#"PROJCRS["POSGAR 2007 / Argentina 5",BASEGEOGCRS["POSGAR 2007",DATUM["Posiciones Geodesicas Argentinas 2007",ELLIPSOID["WGS 84",6378137,298.257223563,LENGTHUNIT["metre",1]]],PRIMEM["Greenwich",0,ANGLEUNIT["degree",0.0174532925199433]],ID["EPSG",5340]],CONVERSION["Argentina zone 5",METHOD["Transverse Mercator",ID["EPSG",9807]],PARAMETER["Latitude of natural origin",-90,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8801]],PARAMETER["Longitude of natural origin",-60,ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",8802]],PARAMETER["Scale factor at natural origin",1,SCALEUNIT["unity",1],ID["EPSG",8805]],PARAMETER["False easting",5500000,LENGTHUNIT["metre",1],ID["EPSG",8806]],PARAMETER["False northing",0,LENGTHUNIT["metre",1],ID["EPSG",8807]]],CS[Cartesian,2],AXIS["northing (X)",north,ORDER[1],LENGTHUNIT["metre",1]],AXIS["easting (Y)",east,ORDER[2],LENGTHUNIT["metre",1]],ID["EPSG",5347]]"#;
    const INCHAUSPE_GEO: &str = r#"GEOGCS["GCS_Campo_Inchauspe",DATUM["D_Campo_Inchauspe",SPHEROID["International_1924",6378388.0,297.0]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#;
    const LAMBERT: &str = r#"PROJCS["RGF_1993_Lambert_93",GEOGCS["GCS_RGF_1993",DATUM["D_RGF_1993",SPHEROID["GRS_1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Lambert_Conformal_Conic"],PARAMETER["False_Easting",700000.0],PARAMETER["False_Northing",6600000.0],PARAMETER["Central_Meridian",3.0],PARAMETER["Standard_Parallel_1",49.0],PARAMETER["Standard_Parallel_2",44.0],PARAMETER["Latitude_Of_Origin",46.5],UNIT["Meter",1.0]]"#;

    /// WGS84 points (lon, lat): southern Buenos Aires, near the western edge
    /// of zone 5, and Misiones. Projected values computed with PROJ (cs2cs).
    const POINTS: [(f64, f64); 3] = [(-58.15, -38.38), (-61.9, -34.6), (-55.3, -27.45)];

    fn assert_close(crs: &Crs, projected: [(f64, f64); 3], tol_deg: f64) {
        for (p, want) in projected.iter().zip(POINTS) {
            let got = crs.to_wgs84(*p);
            let err = ((got.0 - want.0).powi(2) + (got.1 - want.1).powi(2)).sqrt();
            assert!(err < tol_deg, "{}: {p:?} -> {got:?}, expected {want:?} (error {:.3} m)", crs.name, err * 111_000.0);
        }
    }

    #[test]
    fn utm_and_posgar_match_proj_to_the_centimeter() {
        let utm = from_wkt(UTM21S).unwrap();
        assert_close(&utm, [(399554.7340, 5751395.9144), (50506.0506, 6160383.8094), (668003.5314, 6962572.3756)], 1e-7);
        let expected_f5 = [(5661654.6297, 5750667.6578), (5325701.3551, 6170106.8097), (5964928.6541, 6955669.5900)];
        for wkt in [POSGAR07_F5, POSGAR07_F5_WKT2] {
            let f5 = from_wkt(wkt).unwrap();
            assert_eq!((f5.to_wgs84, f5.note.as_deref()), (Some(POSGAR07), None));
            assert_close(&f5, expected_f5, 1e-7);
        }
        assert_close(&from_epsg(5347).unwrap(), expected_f5, 1e-7);
        assert_close(&from_epsg(32721).unwrap(), [(399554.7340, 5751395.9144), (50506.0506, 6160383.8094), (668003.5314, 6962572.3756)], 1e-7);
    }

    #[test]
    fn campo_inchauspe_and_sad69_use_the_proj_datum_shift() {
        let expected = [(5661714.9262, 5750878.2931), (5325761.0497, 6170318.1876), (5964990.1691, 6955882.8403)];
        for wkt in [INCHAUSPE_F5_ESRI, INCHAUSPE_F5_GDAL] {
            let crs = from_wkt(wkt).unwrap();
            assert_eq!(crs.to_wgs84, Some(INCHAUSPE));
            assert!(crs.note.is_some());
            assert_close(&crs, expected, 1e-7);
        }
        assert_close(&from_epsg(22195).unwrap(), expected, 1e-7);
        let geo = from_wkt(INCHAUSPE_GEO).unwrap();
        let got = geo.to_wgs84((-58.149382596, -38.380353202));
        assert!((got.0 - POINTS[0].0).abs() < 1e-7 && (got.1 - POINTS[0].1).abs() < 1e-7, "{got:?}");
        // PROJ with +towgs84=-57,1,-41 (in some areas it picks other SAD69 ones; all ±10-20 m).
        assert_close(&from_epsg(29191).unwrap(), [(399601.6094, 5751432.4874), (50551.8888, 6160421.8925), (668051.1273, 6962612.4577)], 1e-7);
    }

    #[test]
    fn wgs84_needs_nothing_and_other_projections_are_explained() {
        let wgs = from_wkt(r#"GEOGCS["GCS_WGS_1984",DATUM["D_WGS_1984",SPHEROID["WGS_1984",6378137.0,298.257223563]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#).unwrap();
        assert!(wgs.is_wgs84());
        assert!(from_wkt(r#"GEOGCS["GCS_SIRGAS_2000",DATUM["D_SIRGAS_2000",SPHEROID["GRS_1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#).unwrap().is_wgs84());
        let posgar = from_wkt(r#"GEOGCS["GCS_POSGAR_2007",DATUM["D_POSGAR_2007",SPHEROID["GRS_1980",6378137.0,298.257222101]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]]"#).unwrap();
        assert_eq!((posgar.to_wgs84, posgar.note), (Some(POSGAR07), None));
        let err = from_wkt(LAMBERT).unwrap_err();
        assert!(err.contains("Lambert_Conformal_Conic"), "{err}");
        assert!(from_wkt("anything").is_err());
        assert_eq!(epsg_from_name("urn:ogc:def:crs:EPSG::32721"), Some(32721));
        assert_eq!(epsg_from_name("http://www.opengis.net/def/crs/EPSG/0/5347"), Some(5347));
        assert_eq!(epsg_from_name("urn:ogc:def:crs:OGC:1.3:CRS84"), Some(4326));
    }
}
