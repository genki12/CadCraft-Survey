//! Geographic location for Texas State Plane drawings (GEOGRAPHICLOCATION, GEOPOINT) and aerial
//! imagery underlays (GEOMAP).
//!
//! The drawing's coordinate system is one Texas State Plane zone (US survey feet), kept in the
//! header variable `$CADCRAFT_GEOCS` as `EPSG:<code>` so it is saved with the drawing. Drawing
//! coordinates are then easting/northing in that zone, and any point converts to latitude and
//! longitude (on the zone's datum).
//!
//! GEOMAP attaches an aerial image covering a rectangle of the drawing. The UI fetches the image
//! (the engine does no networking): `geomap.url` names the request, the image server reprojects
//! into the drawing's zone, and `geomap` attaches the returned bytes on layer `AERIAL`, behind
//! everything else.

use cadcraft_doc::{Drawing, Layer};
use cadcraft_geom::spcs::{TEXAS_ZONES, Zone, format_dms, texas_zone};
use serde_json::{Value, json};

use super::{CommandSpec, bad, point_param, str_param};
use crate::{Result, Session};

/// Header variable holding the coordinate system (`EPSG:2278`).
pub const GEOCS_VAR: &str = "CADCRAFT_GEOCS";
/// Layer the aerial images go on.
pub const AERIAL_LAYER: &str = "AERIAL";
/// Largest image side requested from an image server (both services allow 4000+).
pub const MAX_PIXELS: u32 = 4000;

/// An aerial imagery service.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    pub id: &'static str,
    pub label: &'static str,
    /// Credit line the provider asks for.
    pub credit: &'static str,
    endpoint: &'static str,
    /// `export` for a MapServer, `exportImage` for an ImageServer.
    op: &'static str,
    /// Finest ground size of a pixel the server renders, in US survey feet (0 = no limit). Esri's
    /// export answers HTTP 500 below its 30 cm cache level (1 ft/px, measured 2026-11-28).
    min_ft_per_px: f64,
    /// Web Mercator tile cache (`{tiles}/{z}/{y}/{x}`) for the live background, and its deepest level.
    pub tiles: &'static str,
    pub tile_max_z: u8,
}

/// Esri World Imagery first: the most recent imagery (2023–2025 Vivid/Nearmap captures, ~0.3 m
/// in Texas cities). USGS NAIP Plus: public domain, statewide 0.6 m NAIP (2022 in Texas).
pub const SOURCES: [Source; 2] = [
    Source {
        id: "esri",
        label: "Esri World Imagery (newest)",
        credit: "Source: Esri, Vantor, Earthstar Geographics, and the GIS User Community",
        endpoint: "https://services.arcgisonline.com/arcgis/rest/services/World_Imagery/MapServer",
        op: "export",
        min_ft_per_px: 1.0,
        tiles: "https://services.arcgisonline.com/arcgis/rest/services/World_Imagery/MapServer/tile",
        tile_max_z: 19,
    },
    Source {
        id: "naip",
        label: "USGS NAIP Plus (public domain)",
        credit: "USGS, USDA, The National Map: Orthoimagery",
        endpoint: "https://imagery.nationalmap.gov/arcgis/rest/services/USGSNAIPPlus/ImageServer",
        op: "exportImage",
        min_ft_per_px: 0.0,
        // The National Map's cached NAIP-based imagery (public domain), cached to level 16.
        tiles: "https://basemap.nationalmap.gov/arcgis/rest/services/USGSImageryOnly/MapServer/tile",
        tile_max_z: 16,
    },
];

impl Source {
    /// Finest ground size of a pixel the server renders, in drawing units (US survey feet).
    pub fn min_unit_per_px(&self) -> f64 {
        self.min_ft_per_px
    }
}

pub fn source(id: &str) -> Option<&'static Source> {
    SOURCES.iter().find(|s| s.id.eq_ignore_ascii_case(id))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("geographiclocation", "Texas State Plane Coordinate System", run_geolocation).alias(&["geo", "txspc"]).params(
            "{epsg?: Texas State Plane zone (2275-2279 NAD83 US ft, 32037-32041 NAD27 US ft), clear?: true} → {epsg, name, datum, zones} \
             (no parameters: report the current zone)",
        ),
        CommandSpec::new("geopoint", "Latitude/Longitude of a Point", run_geopoint)
            .alias(&["latlong"])
            .params("{point: [x, y]} → {lat, lon, latDms, lonDms, datum}  or  {lat, lon} → {point: [x, y]}")
            .noundo(),
        CommandSpec::new("geomap.url", "Aerial Image Request", run_geomap_url)
            .params("{source?: \"esri\"|\"naip\" (default esri), bounds: [xmin, ymin, xmax, ymax], pixels?: longest side (default 2048)} → {url, size: [w, h], bounds, credit}")
            .noundo(),
        CommandSpec::new("geomap", "Attach Aerial Image", run_geomap).params(
            "{data: base64 JPEG/PNG, bounds: [xmin, ymin, xmax, ymax], source?} → {handle, name}: attaches the image over `bounds` on layer AERIAL, behind everything",
        ),
    ]
}

/// The drawing's Texas State Plane zone, if one is set.
pub fn zone_of(d: &Drawing) -> Option<&'static Zone> {
    let v = d.header.get(GEOCS_VAR)?;
    let text = v.as_str().map(str::to_string).or_else(|| v.as_i64().map(|n| n.to_string()))?;
    let code = text.trim().trim_start_matches("EPSG:").trim_start_matches("epsg:").parse::<u32>().ok()?;
    texas_zone(code)
}

/// Latitude/longitude of a drawing point, if the drawing has a zone.
pub fn lat_lon(d: &Drawing, x: f64, y: f64) -> Option<(f64, f64)> {
    zone_of(d)?.inverse(x, y)
}

/// `29°45'36.00"N, 95°22'12.00"W` for a drawing point.
pub fn lat_lon_text(d: &Drawing, x: f64, y: f64) -> Option<(String, String)> {
    let (lat, lon) = lat_lon(d, x, y)?;
    Some((format!("{lat:.7}  {}", format_dms(lat, 'N', 'S')), format!("{lon:.7}  {}", format_dms(lon, 'E', 'W'))))
}

fn zones_json() -> Value {
    Value::Array(TEXAS_ZONES.iter().map(|z| json!({ "epsg": z.epsg, "label": z.label() })).collect())
}

fn zone_json(z: Option<&Zone>) -> Value {
    match z {
        Some(z) => json!({ "epsg": z.epsg, "name": z.name, "datum": z.datum.name(), "label": z.label(), "zones": zones_json() }),
        None => json!({ "epsg": null, "zones": zones_json() }),
    }
}

const GEO: &str = "geographiclocation";

fn run_geolocation(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("clear").and_then(Value::as_bool) == Some(true) {
        s.doc_mut()?.header.vars.remove(GEOCS_VAR);
        return Ok(zone_json(None));
    }
    let Some(v) = p.get("epsg") else { return Ok(zone_json(zone_of(s.doc()?))) };
    let code = v
        .as_u64()
        .or_else(|| v.as_str().and_then(|t| t.trim().trim_start_matches("EPSG:").parse().ok()))
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| bad(GEO, "`epsg` must be a number"))?;
    let z = texas_zone(code).ok_or_else(|| bad(GEO, format!("EPSG:{code} is not a Texas State Plane zone")))?;
    s.doc_mut()?.header.set_str(GEOCS_VAR, &format!("EPSG:{}", z.epsg));
    Ok(zone_json(Some(z)))
}

fn need_zone(s: &Session, cmd: &str) -> Result<&'static Zone> {
    zone_of(s.doc()?).ok_or_else(|| bad(cmd, "no coordinate system: set one with GEOGRAPHICLOCATION (Insert ▸ Texas State Plane)"))
}

fn run_geopoint(s: &mut Session, p: &Value) -> Result<Value> {
    let z = need_zone(s, "geopoint")?;
    if let Some(pt) = point_param(p, "point") {
        let (lat, lon) = z.inverse(pt.x, pt.y).ok_or_else(|| bad("geopoint", "the point has no latitude/longitude"))?;
        return Ok(
            json!({ "lat": lat, "lon": lon, "latDms": format_dms(lat, 'N', 'S'), "lonDms": format_dms(lon, 'E', 'W'), "datum": z.datum.name() }),
        );
    }
    let (Some(lat), Some(lon)) = (p.get("lat").and_then(Value::as_f64), p.get("lon").and_then(Value::as_f64)) else {
        return Err(bad("geopoint", "give `point`, or `lat` and `lon`"));
    };
    let (x, y) = z.forward(lat, lon).ok_or_else(|| bad("geopoint", "latitude/longitude out of range"))?;
    Ok(json!({ "point": [x, y], "datum": z.datum.name() }))
}

/// `[xmin, ymin, xmax, ymax]`, finite and non-empty.
fn bounds(cmd: &str, p: &Value) -> Result<[f64; 4]> {
    let b: Vec<f64> = p.get("bounds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
    match b.as_slice() {
        [x0, y0, x1, y1] if [x0, y0, x1, y1].iter().all(|v| v.is_finite()) && x1 > x0 && y1 > y0 => Ok([*x0, *y0, *x1, *y1]),
        _ => Err(bad(cmd, "`bounds` must be [xmin, ymin, xmax, ymax] with xmax > xmin and ymax > ymin")),
    }
}

/// The request URL for `bounds` in zone `z`, and the image size in pixels.
pub fn request_url(src: &Source, z: &Zone, b: [f64; 4], longest: u32) -> (String, u32, u32) {
    let (w, h) = (b[2] - b[0], b[3] - b[1]);
    // No finer than the server renders: fewer pixels over a small area.
    let finest = if src.min_ft_per_px > 0.0 { (w.max(h) / src.min_ft_per_px).floor() } else { f64::from(MAX_PIXELS) };
    let longest = (f64::from(longest.clamp(256, MAX_PIXELS)).min(finest).max(1.0)) as u32;
    let (pw, ph) = if w >= h {
        (longest, ((f64::from(longest) * h / w).round() as u32).max(1))
    } else {
        (((f64::from(longest) * w / h).round() as u32).max(1), longest)
    };
    let url = format!(
        "{}/{}?bbox={:.3},{:.3},{:.3},{:.3}&bboxSR={e}&imageSR={e}&size={pw},{ph}&format=jpg&f=image",
        src.endpoint,
        src.op,
        b[0],
        b[1],
        b[2],
        b[3],
        e = z.epsg
    );
    (url, pw, ph)
}

fn run_geomap_url(s: &mut Session, p: &Value) -> Result<Value> {
    let z = need_zone(s, "geomap.url")?;
    let src_id = str_param(p, "source").unwrap_or("esri");
    let src = source(src_id).ok_or_else(|| bad("geomap.url", format!("unknown source {src_id}: esri or naip")))?;
    let b = bounds("geomap.url", p)?;
    let longest = p.get("pixels").and_then(Value::as_u64).map_or(2048, |n| u32::try_from(n).unwrap_or(MAX_PIXELS));
    let (url, pw, ph) = request_url(src, z, b, longest);
    Ok(json!({ "url": url, "size": [pw, ph], "bounds": b, "credit": src.credit, "source": src.id }))
}

fn run_geomap(s: &mut Session, p: &Value) -> Result<Value> {
    let z = need_zone(s, "geomap")?;
    let b = bounds("geomap", p)?;
    let data = str_param(p, "data").ok_or_else(|| bad("geomap", "`data` (base64 image) is required"))?;
    let src = str_param(p, "source").and_then(source).unwrap_or(&SOURCES[0]);
    // A name per area, so a second aerial elsewhere doesn't replace the first one's pixels.
    let path = format!("aerial-{}-{}-{:.0}-{:.0}-{:.0}-{:.0}.jpg", src.id, z.epsg, b[0], b[1], b[2], b[3]);
    let d = s.doc_mut()?;
    if d.layer(AERIAL_LAYER).is_none() {
        d.layers.push(Layer::new(AERIAL_LAYER));
    }
    let saved_layer = d.header.str("CLAYER", "0");
    d.header.set_str("CLAYER", AERIAL_LAYER);
    let attached = super::image::run_imageattach(s, &json!({ "path": path, "data": data, "at": [b[0], b[1]], "width": b[2] - b[0] }));
    s.doc_mut()?.header.set_str("CLAYER", &saved_layer);
    let out = attached?;
    if let Some(h) = out.get("handle").and_then(Value::as_str).and_then(cadcraft_doc::Handle::parse_hex) {
        super::draworder::send_to_back(s, &[h])?;
    }
    Ok(json!({ "handle": out.get("handle"), "name": out.get("name"), "credit": src.credit, "path": path }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_keeps_aspect_and_zone() {
        let z = texas_zone(2278).unwrap();
        let (url, w, h) = request_url(&SOURCES[0], z, [0.0, 0.0, 2000.0, 1000.0], 2048);
        assert_eq!((w, h), (2000, 1000), "Esri: no finer than 1 ft/px");
        assert!(url.contains("bboxSR=2278&imageSR=2278") && url.contains("/export?") && url.contains("size=2000,1000"));
        let (_, w, h) = request_url(&SOURCES[1], z, [0.0, 0.0, 10.0, 1e9], 99_999);
        assert_eq!((w, h), (1, MAX_PIXELS));
        // Esri: 1,731 ft wide at most 1,731 px (its finest level is 1 ft/px).
        let (_, w, _) = request_url(&SOURCES[0], z, [0.0, 0.0, 1731.6, 1500.0], 2048);
        assert_eq!(w, 1731);
    }
}
