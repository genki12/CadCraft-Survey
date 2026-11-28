//! Texas State Plane Coordinate Systems: Lambert conformal conic (two standard parallels), the
//! ten Texas zones in US survey feet on NAD83 (EPSG:2275–2279) and NAD27 (EPSG:32037–32041).
//!
//! Formulas: J. P. Snyder, *Map Projections — A Working Manual* (USGS Professional Paper 1395,
//! public domain), equations 15-1 … 15-11 and 7-9 (inverse latitude by iteration). Latitude and
//! longitude are on the zone's own datum (NAD83 or NAD27); no datum shift is applied.

/// One US survey foot in metres.
pub const US_FOOT: f64 = 1200.0 / 3937.0;

/// The datum (and with it the ellipsoid) a zone is defined on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Datum {
    Nad83,
    Nad27,
}

impl Datum {
    pub fn name(self) -> &'static str {
        match self {
            Datum::Nad83 => "NAD83",
            Datum::Nad27 => "NAD27",
        }
    }
    /// Semi-major axis (m) and eccentricity squared: GRS 80 for NAD83, Clarke 1866 for NAD27.
    fn ellipsoid(self) -> (f64, f64) {
        match self {
            Datum::Nad83 => {
                let f = 1.0 / 298.257_222_101;
                (6_378_137.0, f * (2.0 - f))
            }
            Datum::Nad27 => {
                let (a, b) = (6_378_206.4_f64, 6_356_583.8_f64);
                (a, 1.0 - (b * b) / (a * a))
            }
        }
    }
}

/// A State Plane zone (all Texas zones are Lambert conformal conic, in US survey feet).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zone {
    pub epsg: u32,
    /// "Texas South Central" etc.
    pub name: &'static str,
    pub datum: Datum,
    /// Standard parallels, latitude of origin, central meridian (degrees).
    lat1: f64,
    lat2: f64,
    lat0: f64,
    lon0: f64,
    /// False easting and northing in US survey feet.
    fe: f64,
    fn_: f64,
}

const fn dms(d: f64, m: f64) -> f64 {
    d + m / 60.0
}

/// The Texas zones, NAD83 first (the ones in current use), north to south.
pub const TEXAS_ZONES: [Zone; 10] = [
    zone(2275, "Texas North", Datum::Nad83, dms(36.0, 11.0), dms(34.0, 39.0), 34.0, -101.5, 200_000.0 / US_FOOT, 1_000_000.0 / US_FOOT),
    zone(
        2276,
        "Texas North Central",
        Datum::Nad83,
        dms(33.0, 58.0),
        dms(32.0, 8.0),
        dms(31.0, 40.0),
        -98.5,
        600_000.0 / US_FOOT,
        2_000_000.0 / US_FOOT,
    ),
    zone(
        2277,
        "Texas Central",
        Datum::Nad83,
        dms(31.0, 53.0),
        dms(30.0, 7.0),
        dms(29.0, 40.0),
        -dms(100.0, 20.0),
        700_000.0 / US_FOOT,
        3_000_000.0 / US_FOOT,
    ),
    zone(
        2278,
        "Texas South Central",
        Datum::Nad83,
        dms(30.0, 17.0),
        dms(28.0, 23.0),
        dms(27.0, 50.0),
        -99.0,
        600_000.0 / US_FOOT,
        4_000_000.0 / US_FOOT,
    ),
    zone(2279, "Texas South", Datum::Nad83, dms(27.0, 50.0), dms(26.0, 10.0), dms(25.0, 40.0), -98.5, 300_000.0 / US_FOOT, 5_000_000.0 / US_FOOT),
    zone(32037, "Texas North", Datum::Nad27, dms(36.0, 11.0), dms(34.0, 39.0), 34.0, -101.5, 2_000_000.0, 0.0),
    zone(32038, "Texas North Central", Datum::Nad27, dms(33.0, 58.0), dms(32.0, 8.0), dms(31.0, 40.0), -97.5, 2_000_000.0, 0.0),
    zone(32039, "Texas Central", Datum::Nad27, dms(31.0, 53.0), dms(30.0, 7.0), dms(29.0, 40.0), -dms(100.0, 20.0), 2_000_000.0, 0.0),
    zone(32040, "Texas South Central", Datum::Nad27, dms(30.0, 17.0), dms(28.0, 23.0), dms(27.0, 50.0), -99.0, 2_000_000.0, 0.0),
    zone(32041, "Texas South", Datum::Nad27, dms(27.0, 50.0), dms(26.0, 10.0), dms(25.0, 40.0), -98.5, 2_000_000.0, 0.0),
];

#[allow(clippy::too_many_arguments)]
const fn zone(epsg: u32, name: &'static str, datum: Datum, lat1: f64, lat2: f64, lat0: f64, lon0: f64, fe: f64, fn_: f64) -> Zone {
    Zone { epsg, name, datum, lat1, lat2, lat0, lon0, fe, fn_ }
}

/// The Texas zone with this EPSG code.
pub fn texas_zone(epsg: u32) -> Option<&'static Zone> {
    TEXAS_ZONES.iter().find(|z| z.epsg == epsg)
}

/// Projection constants derived from a zone.
struct Lcc {
    a: f64,
    e: f64,
    n: f64,
    f: f64,
    rho0: f64,
    lon0: f64,
}

fn m(phi: f64, e2: f64) -> f64 {
    phi.cos() / (1.0 - e2 * phi.sin().powi(2)).sqrt()
}

fn t(phi: f64, e: f64) -> f64 {
    let es = e * phi.sin();
    (std::f64::consts::FRAC_PI_4 - phi / 2.0).tan() / ((1.0 - es) / (1.0 + es)).powf(e / 2.0)
}

impl Zone {
    /// "Texas South Central (NAD83, US ft) EPSG:2278".
    pub fn label(&self) -> String {
        format!("{} ({}, US ft) EPSG:{}", self.name, self.datum.name(), self.epsg)
    }

    fn lcc(&self) -> Lcc {
        let (a, e2) = self.datum.ellipsoid();
        let e = e2.sqrt();
        let (p1, p2, p0) = (self.lat1.to_radians(), self.lat2.to_radians(), self.lat0.to_radians());
        let (m1, m2) = (m(p1, e2), m(p2, e2));
        let (t1, t2, t0) = (t(p1, e), t(p2, e), t(p0, e));
        let n = (m1.ln() - m2.ln()) / (t1.ln() - t2.ln());
        let f = m1 / (n * t1.powf(n));
        Lcc { a, e, n, f, rho0: a * f * t0.powf(n), lon0: self.lon0.to_radians() }
    }

    /// Latitude/longitude (degrees, on the zone's datum) to easting/northing (US survey feet).
    pub fn forward(&self, lat: f64, lon: f64) -> Option<(f64, f64)> {
        if !(lat.is_finite() && lon.is_finite() && lat.abs() < 89.9) {
            return None;
        }
        let k = self.lcc();
        let rho = k.a * k.f * t(lat.to_radians(), k.e).powf(k.n);
        let theta = k.n * (lon.to_radians() - k.lon0);
        let x = rho * theta.sin() / US_FOOT + self.fe;
        let y = (k.rho0 - rho * theta.cos()) / US_FOOT + self.fn_;
        (x.is_finite() && y.is_finite()).then_some((x, y))
    }

    /// Easting/northing (US survey feet) to latitude/longitude (degrees, on the zone's datum).
    pub fn inverse(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let k = self.lcc();
        let dx = (x - self.fe) * US_FOOT;
        let dy = k.rho0 - (y - self.fn_) * US_FOOT;
        let rho = k.n.signum() * dx.hypot(dy);
        let theta = (k.n.signum() * dx).atan2(k.n.signum() * dy);
        let tt = (rho / (k.a * k.f)).powf(1.0 / k.n);
        let mut phi = std::f64::consts::FRAC_PI_2 - 2.0 * tt.atan();
        for _ in 0..15 {
            let es = k.e * phi.sin();
            let next = std::f64::consts::FRAC_PI_2 - 2.0 * (tt * ((1.0 - es) / (1.0 + es)).powf(k.e / 2.0)).atan();
            let done = (next - phi).abs() < 1e-12;
            phi = next;
            if done {
                break;
            }
        }
        let lon = theta / k.n + k.lon0;
        let (lat, lon) = (phi.to_degrees(), lon.to_degrees());
        (lat.is_finite() && lon.is_finite() && lat.abs() <= 90.0).then_some((lat, lon))
    }
}

/// Degrees as `29°45'36.12"N` (`pos`/`neg` are the hemisphere letters).
pub fn format_dms(v: f64, pos: char, neg: char) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let hemi = if v < 0.0 { neg } else { pos };
    let total = (v.abs() * 360_000.0).round(); // hundredths of a second
    let d = (total / 360_000.0).floor();
    let mm = ((total - d * 360_000.0) / 6_000.0).floor();
    let s = (total - d * 360_000.0 - mm * 6_000.0) / 100.0;
    format!("{d:.0}°{mm:02.0}'{s:05.2}\"{hemi}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// (EPSG, lon, lat, x, y) from PROJ (pyproj), lat/lon on the zone's datum.
    const VECTORS: [(u32, f64, f64, f64, f64); 10] = [
        (2275, -101.8, 35.2, 566542.9376, 3717726.7444),
        (32037, -101.8, 35.2, 1910374.1866, 436881.2307),
        (2276, -97.3, 32.8, 2337201.7073, 6976091.5366),
        (32038, -97.3, 32.8, 2061452.9239, 412364.3040),
        (2277, -97.74, 30.27, 3115180.8569, 10071476.9851),
        (32039, -97.74, 30.27, 2818614.1709, 228969.2677),
        (2278, -95.37, 29.76, 3120040.1766, 13841753.5047),
        (32040, -95.37, 29.76, 3151563.2682, 718393.9108),
        (2279, -98.2, 26.2, 1082622.5013, 16598149.8517),
        (32041, -98.2, 26.2, 2098374.2848, 193974.9345),
    ];

    #[test]
    fn forward_and_inverse_match_proj() {
        for (epsg, lon, lat, x, y) in VECTORS {
            let z = texas_zone(epsg).unwrap();
            let (fx, fy) = z.forward(lat, lon).unwrap();
            assert!((fx - x).abs() < 0.01 && (fy - y).abs() < 0.01, "{epsg}: forward {fx},{fy} vs {x},{y}");
            let (ilat, ilon) = z.inverse(x, y).unwrap();
            assert!((ilat - lat).abs() < 1e-8 && (ilon - lon).abs() < 1e-8, "{epsg}: inverse {ilat},{ilon}");
        }
    }

    #[test]
    fn hostile_input_is_none() {
        let z = texas_zone(2278).unwrap();
        assert!(z.inverse(f64::NAN, 0.0).is_none());
        assert!(z.forward(f64::INFINITY, 0.0).is_none());
        assert!(texas_zone(4326).is_none());
    }

    #[test]
    fn dms_text() {
        assert_eq!(format_dms(29.76, 'N', 'S'), "29°45'36.00\"N");
        assert_eq!(format_dms(-95.37, 'E', 'W'), "95°22'12.00\"W");
    }
}
