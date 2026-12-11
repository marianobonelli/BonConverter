//! One module per supported monitor format. Each one implements
//! [`MonitorFormat`]: it detects its convertible units inside a folder tree
//! and knows how to parse them into generic features (see `crate::model`).
//!
//! To add a new format: create `formats/<brand>_<format>.rs` with a `detect`
//! and a `parse`, and add it to `registry()` below. Each parser must follow
//! the format's file layout exactly, as validated against field files.

use crate::fsindex::FileIndex;
use crate::model::{DetectedGroup, ParsedUnit, UnitSummary};
use std::path::Path;

pub mod leaf_agrotronics_log;
pub mod microelect_kml_aereo;
pub mod microelect_lotes;
pub mod raven_jdp;
pub mod tim_gbd;
pub mod controlagro_csv;
pub mod verion_workreg;

pub trait MonitorFormat: Sync {
    fn id(&self) -> &'static str;
    fn label(&self) -> &'static str;
    /// Suffix used to name output files (e.g. "siembra", "aplicacion").
    fn output_suffix(&self) -> &'static str;

    /// Convertible unit candidates inside the chosen folder. It must be cheap
    /// (name, extension, at most reading the start or the end of a file) and
    /// must not drop a file that clearly belongs to this monitor even if it
    /// is damaged: [`Self::check`] takes care of that, showing it as not
    /// convertible with the reason. It must silently drop files that only
    /// share the extension (any random `.csv` or `.log`).
    fn detect(&self, index: &FileIndex) -> Vec<DetectedGroup>;

    fn parse(&self, group: &DetectedGroup) -> Result<ParsedUnit, String>;

    /// Reason shown when a unit reads fine but has nothing to convert.
    fn empty_reason(&self) -> &'static str {
        "has no data with valid coordinates to convert."
    }

    /// Rate columns of the output with their description, for when the name
    /// doesn't say it (ControlAgro writes "DS", "DI", "DF", like MHS). The
    /// preview colors by the first one that has values and shows them first
    /// in the popup. If not declared, they are looked up by name.
    fn dose_fields(&self) -> &'static [(&'static str, &'static str)] {
        &[]
    }

    /// Fully validates a candidate while scanning: `Ok` with the summary if
    /// it can be converted, `Err` with the reason (for the user) if not. By
    /// default it parses the whole unit; a format can do it more cheaply.
    fn check(&self, group: &DetectedGroup) -> Result<UnitSummary, String> {
        let unit = self.parse(group)?;
        UnitSummary::of(&unit).ok_or_else(|| self.empty_reason().to_string())
    }
}

pub fn registry() -> Vec<Box<dyn MonitorFormat>> {
    vec![
        Box::new(verion_workreg::VerionWorkReg),
        Box::new(tim_gbd::TimGbd),
        Box::new(controlagro_csv::ControlAgroCsv),
        Box::new(leaf_agrotronics_log::LeafAgrotronicsLog),
        Box::new(microelect_lotes::MicroelectFields),
        Box::new(microelect_kml_aereo::MicroelectKmlAerial),
        Box::new(raven_jdp::RavenJdp),
    ]
}

/// Local time of the field, for formats whose monitor records in UTC (TIM,
/// Raven). The time zone comes from the field's own coordinates, not from the
/// computer doing the conversion: a field in Córdoba comes out in Argentina
/// time even if it is converted in another country. No internet needed: the
/// zone boundaries are embedded (`tzf-rs`) and so are each zone's rules
/// (`jiff`, IANA database), so daylight saving time is honored (or whatever
/// that zone had on that date, e.g. Argentina in 2008) instant by instant.
/// In Argentina today it is always -3 h.
///
/// If the file has no valid coordinate, the computer's time zone is used.
pub struct FieldClock {
    zone: ClockZone,
    last: Option<(i64, i64)>, // (UTC minute, offset in seconds)
}

enum ClockZone {
    Zone(jiff::tz::TimeZone),
    Fixed(i64),
}

/// Boundaries of the world's time zones. Loading them takes a few tens of
/// ms, so it is done only once and only when TIM or Raven is converted.
fn timezone_finder() -> &'static tzf_rs::DefaultFinder {
    static FINDER: std::sync::OnceLock<tzf_rs::DefaultFinder> = std::sync::OnceLock::new();
    FINDER.get_or_init(tzf_rs::DefaultFinder::new)
}

fn is_plausible_lon_lat(lon: f64, lat: f64) -> bool {
    lon.is_finite() && lat.is_finite() && lon.abs() <= 180.0 && lat.abs() <= 90.0 && (lon, lat) != (0.0, 0.0)
}

impl FieldClock {
    /// Time zone of the field's first valid (longitude, latitude) point.
    pub fn for_points(points: impl IntoIterator<Item = (f64, f64)>) -> Self {
        let zone = points
            .into_iter()
            .find(|&(lon, lat)| is_plausible_lon_lat(lon, lat))
            .and_then(|(lon, lat)| jiff::tz::db().get(timezone_finder().get_tz_name(lon, lat)).ok())
            .unwrap_or_else(jiff::tz::TimeZone::system);
        Self { zone: ClockZone::Zone(zone), last: None }
    }

    /// Fixed offset from UTC (for tests, which can't depend on where the
    /// test coordinates fall).
    pub fn fixed(offset_seconds: i64) -> Self {
        Self { zone: ClockZone::Fixed(offset_seconds), last: None }
    }

    /// Offset in seconds of local time from UTC at that instant. The last
    /// minute looked up is cached: records come in chronological order and
    /// clock changes fall on an exact minute.
    pub fn offset_seconds(&mut self, utc_secs: i64) -> i64 {
        let tz = match &self.zone {
            ClockZone::Fixed(offset) => return *offset,
            ClockZone::Zone(tz) => tz,
        };
        let minute = utc_secs.div_euclid(60);
        if let Some((m, offset)) = self.last {
            if m == minute {
                return offset;
            }
        }
        let offset = jiff::Timestamp::from_second(minute * 60)
            .map(|ts| i64::from(tz.to_offset(ts).seconds()))
            .unwrap_or(0);
        self.last = Some((minute, offset));
        offset
    }
}

/// Unique, readable name for a convertible unit that lives in `unit_dir`,
/// built from its path relative to the folder chosen by the user (`root`).
/// Prevents two fields with the same folder name in different branches of
/// the tree (e.g. "field 17" repeated under different passes) from colliding
/// when naming the output file or identifying the source row (`FUENTE`) in a
/// merged shapefile.
pub fn relative_label(root: &Path, unit_dir: &Path) -> String {
    let fallback = || {
        unit_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("lote")
            .to_string()
    };
    match unit_dir.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => {
            let parts: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().to_string())
                .collect();
            if parts.is_empty() {
                fallback()
            } else {
                parts.join(" - ")
            }
        }
        _ => fallback(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OCT_2026: i64 = 1_792_969_633; // 25/10/2026 23:07:13 UTC
    const JAN_2026: i64 = 1_768_000_000; // 09/01/2026
    const JAN_2008: i64 = 1_200_000_000; // 10/01/2008

    #[test]
    fn field_clock_uses_the_time_zone_of_the_coordinates() {
        // San Luis: -3 h, and -2 h in the 2007-2008 summer, when Argentina
        // had daylight saving time.
        let mut san_luis = FieldClock::for_points([(-65.97, -33.70)]);
        assert_eq!(san_luis.offset_seconds(OCT_2026), -3 * 3600);
        assert_eq!(san_luis.offset_seconds(OCT_2026 + 1), -3 * 3600);
        assert_eq!(san_luis.offset_seconds(JAN_2008), -2 * 3600);

        // Iowa: daylight saving time in October, standard time in January.
        let mut iowa = FieldClock::for_points([(-93.6, 41.6)]);
        assert_eq!(iowa.offset_seconds(OCT_2026), -5 * 3600);
        assert_eq!(iowa.offset_seconds(JAN_2026), -6 * 3600);
    }

    #[test]
    fn field_clock_skips_invalid_points() {
        // A point without GPS fix (0, 0) or out of range doesn't pick the zone.
        let mut clock = FieldClock::for_points([(0.0, 0.0), (f64::NAN, 1.0), (500.0, 0.0), (-60.57, -33.89)]);
        assert_eq!(clock.offset_seconds(OCT_2026), -3 * 3600);
    }

    #[test]
    fn field_clock_fixed_offset() {
        assert_eq!(FieldClock::fixed(2 * 3600).offset_seconds(JAN_2008), 2 * 3600);
    }
}
