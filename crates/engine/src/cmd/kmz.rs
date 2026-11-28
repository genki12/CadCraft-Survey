//! KMZEXPORT: survey points and linework to a Google Earth KMZ, through the drawing's Texas State
//! Plane zone (positions on the zone's datum, NAD83 for the zones in use).
//!
//! Points (survey points and POINTs) become placemarks named by their number; clicking one shows
//! its number, northing/easting, elevation, description, lat/long, layer, block and any other block
//! attributes, which are also written as ExtendedData for GIS programs. Linework (lines, polylines with their arcs,
//! arcs, circles, ellipses, splines, 3D polylines) becomes paths in each object's colour, in a
//! folder per layer. Objects on layers that are off or frozen are left out. The KML is written
//! deflated into a one-file ZIP (`doc.kml`), which is what a KMZ is.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cadcraft_color::{Color, Rgb, aci_rgb};
use cadcraft_doc::{Drawing, Entity, EntityKind, Handle};
use cadcraft_geom::Vec2;
use cadcraft_geom::spcs::{Zone, format_dms};
use serde_json::{Value, json};

use super::geo::zone_of;
use super::points::{SurveyPoint, TAG_DESC, TAG_ELEV, TAG_NUMBER, survey_points};
use super::{CommandSpec, bad, str_param};
use crate::{Result, Session};

const ID: &str = "kmzexport";
/// Chord tolerance for curves (drawing units, US feet).
const TOL: f64 = 0.1;
/// Most vertices written for one object.
const MAX_VERTS: usize = 200_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("kmzexport", "Export KMZ (Google Earth)", run_kmzexport)
            .alias(&["kmz", "exportkmz"])
            .params(
                "{what?: \"all\"|\"points\"|\"linework\" (default all), handles?: [hex] (only these; default everything), name?: file name, \
                 path?: file to write (desktop; the web downloads it)} → {points, lines, name, bytes}",
            )
            .noundo(),
    ]
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The colour an object draws in (ByLayer resolved; ByBlock and white as white).
fn rgb_of(d: &Drawing, e: &Entity) -> Rgb {
    let c = match e.common.color {
        Color::ByLayer => d.layer(&e.common.layer).map(|l| l.color).unwrap_or(Color::Index(7)),
        c => c,
    };
    match c {
        Color::True(rgb) => rgb,
        Color::Index(i) => aci_rgb(i),
        _ => Rgb(255, 255, 255),
    }
}

fn visible_layer(d: &Drawing, name: &str) -> bool {
    d.layer(name).is_none_or(|l| l.on && !l.frozen)
}

/// The object's linework as point lists in drawing coordinates (closed shapes repeat the first point).
fn linework(e: &Entity) -> Vec<Vec<Vec2>> {
    let mut out = Vec::new();
    match &e.kind {
        EntityKind::Line(l) => out.push(vec![l.a.xy(), l.b.xy()]),
        EntityKind::LwPolyline(p) => {
            let mut pts = cadcraft_geom::Polyline { vertices: p.vertices.clone(), closed: p.closed }.tessellate(TOL);
            if p.closed
                && let Some(f) = pts.first().copied()
                && pts.last() != Some(&f)
            {
                pts.push(f);
            }
            out.push(pts);
        }
        EntityKind::Polyline3d(p) => {
            let mut pts: Vec<Vec2> = p.points.iter().map(|v| v.xy()).collect();
            if p.closed
                && let Some(f) = pts.first().copied()
            {
                pts.push(f);
            }
            out.push(pts);
        }
        EntityKind::Arc(a) => {
            let mut pts = Vec::new();
            cadcraft_geom::Arc { center: a.center.xy(), radius: a.radius, start: a.start, end: a.end }.tessellate(TOL, &mut pts);
            out.push(pts);
        }
        EntityKind::Circle(c) => {
            let mut pts = Vec::new();
            cadcraft_geom::Circle::new(c.center.xy(), c.radius).tessellate(TOL, &mut pts);
            if let Some(f) = pts.first().copied()
                && pts.last() != Some(&f)
            {
                pts.push(f);
            }
            out.push(pts);
        }
        EntityKind::Ellipse(el) => {
            let mut pts = Vec::new();
            cadcraft_geom::Ellipse { center: el.center.xy(), major: el.major.xy(), ratio: el.ratio, start: el.start, end: el.end }
                .tessellate(TOL, &mut pts);
            out.push(pts);
        }
        EntityKind::Spline(s) => out.push(s.tessellate(TOL)),
        _ => {}
    }
    out.retain(|p| p.len() >= 2 && p.len() <= MAX_VERTS && p.iter().all(|v| v.x.is_finite() && v.y.is_finite()));
    out
}

fn coords(z: &Zone, pts: &[Vec2]) -> Option<String> {
    let mut s = String::with_capacity(pts.len() * 28);
    for p in pts {
        let (lat, lon) = z.inverse(p.x, p.y)?;
        let _ = write!(s, "{lon:.8},{lat:.8},0 ");
    }
    Some(s.trim_end().to_string())
}

/// What a point carries into Google Earth, as (data name, label, value): number, northing and
/// easting, elevation, description, latitude and longitude, layer, block, every other attribute
/// on the block, and the coordinate system. Empty values are left out.
fn point_fields(p: &SurveyPoint, z: &Zone, lat: f64, lon: f64) -> Vec<(String, String, String)> {
    let mut f: Vec<(String, String, String)> = Vec::new();
    let mut add = |name: &str, label: &str, value: String| {
        if !value.trim().is_empty() {
            f.push((name.to_string(), label.to_string(), value));
        }
    };
    add("PointNumber", "Point", p.number.clone());
    add("Northing", "Northing", format!("{:.3}", p.at.y));
    add("Easting", "Easting", format!("{:.3}", p.at.x));
    add("Elevation", "Elevation", p.elevation.map(|e| format!("{e:.3}")).unwrap_or_default());
    add("Description", "Description", p.description.clone());
    add("Latitude", "Latitude", format!("{lat:.8} ({})", format_dms(lat, 'N', 'S')));
    add("Longitude", "Longitude", format!("{lon:.8} ({})", format_dms(lon, 'E', 'W')));
    add("Layer", "Layer", p.layer.clone());
    add("Block", "Block", p.block.clone());
    for (tag, value) in &p.attributes {
        let known = [TAG_NUMBER, TAG_ELEV, TAG_DESC].iter().any(|t| tag.eq_ignore_ascii_case(t));
        if !known {
            let name: String = tag.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
            add(&name, tag, value.clone());
        }
    }
    add("CoordinateSystem", "Coordinate system", z.label());
    f
}

/// The balloon shown when the placemark is clicked: a two-column table of the fields.
fn balloon(name: &str, fields: &[(String, String, String)]) -> String {
    let mut h = format!("<b>Point {}</b><table border=\"0\" cellpadding=\"2\">", esc(name));
    for (_, label, value) in fields {
        let _ = write!(h, "<tr><td><b>{}</b></td><td>{}</td></tr>", esc(label), esc(value));
    }
    h.push_str("</table>");
    // Inside CDATA nothing needs escaping but the CDATA end marker.
    h.replace("]]>", "]]&gt;")
}

/// The fields as KML ExtendedData, so GIS programs read them as attributes.
fn extended_data(fields: &[(String, String, String)]) -> String {
    let mut x = String::from("<ExtendedData>");
    for (name, label, value) in fields {
        let _ = write!(x, "<Data name=\"{}\"><displayName>{}</displayName><value>{}</value></Data>", esc(name), esc(label), esc(value));
    }
    x.push_str("</ExtendedData>");
    x
}

/// The KML document for `what` ("all", "points", "linework") of the objects in `only` (or all).
pub fn kml(d: &Drawing, z: &Zone, title: &str, what: &str, only: Option<&[Handle]>) -> (String, usize, usize) {
    let want_points = what != "linework";
    let want_lines = what != "points";
    let mut styles: BTreeMap<String, Rgb> = BTreeMap::new();
    let mut points_kml = String::new();
    let mut npts = 0;
    if want_points {
        let visible: Vec<Handle> =
            d.model.iter().filter(|e| only.is_none_or(|hs| hs.contains(&e.handle)) && visible_layer(d, &e.common.layer)).map(|e| e.handle).collect();
        let mut auto = 0;
        for p in survey_points(d, Some(&visible)) {
            let Some((lat, lon)) = z.inverse(p.at.x, p.at.y) else { continue };
            let name = if p.number.is_empty() {
                auto += 1;
                format!("P{auto}")
            } else {
                p.number.clone()
            };
            let fields = point_fields(&p, z, lat, lon);
            let snippet = [p.elevation.map(|e| format!("Elev {e:.2}")).unwrap_or_default(), p.description.clone()]
                .into_iter()
                .filter(|x| !x.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            let _ = writeln!(
                points_kml,
                "<Placemark><name>{}</name><Snippet maxLines=\"1\">{}</Snippet><description><![CDATA[{}]]></description><styleUrl>#pt</styleUrl>{}<Point><coordinates>{lon:.8},{lat:.8},0</coordinates></Point></Placemark>",
                esc(&name),
                esc(&snippet),
                balloon(&name, &fields),
                extended_data(&fields)
            );
            npts += 1;
        }
    }
    let mut layers: BTreeMap<String, String> = BTreeMap::new();
    let mut nlines = 0;
    if want_lines {
        for e in d.model.iter() {
            if only.is_some_and(|hs| !hs.contains(&e.handle)) || !visible_layer(d, &e.common.layer) {
                continue;
            }
            let parts = linework(e);
            if parts.is_empty() {
                continue;
            }
            let rgb = rgb_of(d, e);
            let sid = format!("c{:02x}{:02x}{:02x}", rgb.0, rgb.1, rgb.2);
            styles.insert(sid.clone(), rgb);
            let folder = layers.entry(e.common.layer.clone()).or_default();
            for part in parts {
                let Some(c) = coords(z, &part) else { continue };
                let _ = writeln!(
                    folder,
                    "<Placemark><name>{}</name><styleUrl>#{sid}</styleUrl><LineString><tessellate>1</tessellate><coordinates>{c}</coordinates></LineString></Placemark>",
                    e.kind.type_name()
                );
                nlines += 1;
            }
        }
    }
    let mut k = String::new();
    k += "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\"><Document>\n";
    let _ = writeln!(k, "<name>{}</name>", esc(title));
    k += "<Style id=\"pt\"><IconStyle><scale>0.7</scale><Icon><href>http://maps.google.com/mapfiles/kml/shapes/placemark_circle.png</href></Icon></IconStyle><LabelStyle><scale>0.8</scale></LabelStyle></Style>\n";
    for (id, c) in &styles {
        // KML colours are aabbggrr.
        let _ = writeln!(k, "<Style id=\"{id}\"><LineStyle><color>ff{:02x}{:02x}{:02x}</color><width>2</width></LineStyle></Style>", c.2, c.1, c.0);
    }
    if npts > 0 {
        let _ = write!(k, "<Folder><name>Points ({npts})</name>\n{points_kml}</Folder>\n");
    }
    if nlines > 0 {
        k += "<Folder><name>Linework</name>\n";
        for (layer, body) in &layers {
            let _ = write!(k, "<Folder><name>{}</name>\n{body}</Folder>\n", esc(layer));
        }
        k += "</Folder>\n";
    }
    k += "</Document></kml>\n";
    (k, npts, nlines)
}

/// CRC-32 (IEEE), as ZIP stores it.
fn crc32(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (i, t) in table.iter_mut().enumerate() {
        let mut c = i as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
        *t = c;
    }
    let mut crc = 0xFFFF_FFFFu32;
    for b in data {
        crc = table[((crc ^ u32::from(*b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// A ZIP archive holding one file, deflated.
pub fn zip_one(name: &str, data: &[u8]) -> Result<Vec<u8>> {
    let packed = miniz_oxide::deflate::compress_to_vec(data, 6);
    let (size, csize) = (u32::try_from(data.len()), u32::try_from(packed.len()));
    let (Ok(size), Ok(csize)) = (size, csize) else { return Err(bad(ID, "the KML is too large for a KMZ")) };
    let crc = crc32(data);
    let n = name.as_bytes();
    let nlen = u16::try_from(n.len()).map_err(|_| bad(ID, "file name too long"))?;
    // 1980-01-01 00:00 in DOS date/time.
    let (time, date) = (0u16, (1u16 << 5) | 1);
    let mut z = Vec::with_capacity(packed.len() + 128);
    let header = |z: &mut Vec<u8>, central: bool| {
        if central {
            z.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            z.extend_from_slice(&20u16.to_le_bytes()); // made by
        } else {
            z.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        }
        z.extend_from_slice(&20u16.to_le_bytes()); // version needed
        z.extend_from_slice(&0u16.to_le_bytes()); // flags
        z.extend_from_slice(&8u16.to_le_bytes()); // deflate
        z.extend_from_slice(&time.to_le_bytes());
        z.extend_from_slice(&date.to_le_bytes());
        z.extend_from_slice(&crc.to_le_bytes());
        z.extend_from_slice(&csize.to_le_bytes());
        z.extend_from_slice(&size.to_le_bytes());
        z.extend_from_slice(&nlen.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes()); // extra
    };
    header(&mut z, false);
    z.extend_from_slice(n);
    z.extend_from_slice(&packed);
    let central_at = u32::try_from(z.len()).map_err(|_| bad(ID, "the KMZ is too large"))?;
    header(&mut z, true);
    z.extend_from_slice(&0u16.to_le_bytes()); // comment
    z.extend_from_slice(&0u16.to_le_bytes()); // disk
    z.extend_from_slice(&0u16.to_le_bytes()); // internal attributes
    z.extend_from_slice(&0u32.to_le_bytes()); // external attributes
    z.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    z.extend_from_slice(n);
    let central_len = u32::try_from(z.len()).map_err(|_| bad(ID, "the KMZ is too large"))? - central_at;
    z.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    z.extend_from_slice(&[0, 0, 0, 0]); // disk numbers
    z.extend_from_slice(&1u16.to_le_bytes());
    z.extend_from_slice(&1u16.to_le_bytes());
    z.extend_from_slice(&central_len.to_le_bytes());
    z.extend_from_slice(&central_at.to_le_bytes());
    z.extend_from_slice(&0u16.to_le_bytes());
    Ok(z)
}

fn run_kmzexport(s: &mut Session, p: &Value) -> Result<Value> {
    let what = match str_param(p, "what").map(str::to_ascii_lowercase).as_deref() {
        None | Some("") | Some("all") => "all",
        Some("points") => "points",
        Some("linework" | "lines") => "linework",
        Some(other) => return Err(bad(ID, format!("unknown `what` {other}: all, points or linework"))),
    };
    let only: Option<Vec<Handle>> = p
        .get("handles")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().and_then(Handle::parse_hex).or_else(|| v.as_u64().map(Handle))).collect());
    let d = s.doc()?;
    let z = zone_of(d).ok_or_else(|| bad(ID, "a KMZ needs the drawing's Texas State Plane zone (Insert ▸ Texas State Plane)"))?;
    let title = s
        .state()
        .ok()
        .and_then(|st| st.path.clone())
        .and_then(|p| std::path::Path::new(&p).file_stem().map(|f| f.to_string_lossy().to_string()))
        .unwrap_or_else(|| "CADCraft".into());
    let (text, npts, nlines) = kml(d, z, &title, what, only.as_deref());
    if npts + nlines == 0 {
        return Err(bad(
            ID,
            match what {
                "points" => "no points to export",
                "linework" => "no linework to export (lines, polylines, arcs, circles, ellipses, splines)",
                _ => "nothing to export",
            },
        ));
    }
    let bytes = zip_one("doc.kml", text.as_bytes())?;
    let name = str_param(p, "name").map(str::to_string).unwrap_or_else(|| format!("{title}-{what}.kmz"));
    if let Some(path) = str_param(p, "path").map(str::trim).filter(|x| !x.is_empty()) {
        #[cfg(not(target_arch = "wasm32"))]
        std::fs::write(path, &bytes).map_err(|e| bad(ID, format!("{path}: {e}")))?;
        #[cfg(target_arch = "wasm32")]
        let _ = path;
    } else if let Some(deliver) = super::file::deliver() {
        deliver(&name, "application/vnd.google-earth.kmz", &bytes).map_err(|e| bad(ID, e))?;
    }
    Ok(json!({ "points": npts, "lines": nlines, "name": name, "bytes": bytes.len() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }
}
