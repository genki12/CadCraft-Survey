//! POINTIMPORT: survey points from a text file, one point per line, as
//! `Point number, Northing, Easting, Elevation, Description` (PNEZD) or
//! `Point number, Latitude, Longitude, Elevation, Description` (lat/long, converted through the
//! drawing's Texas State Plane zone).
//!
//! Fields are separated by commas (quotes allowed), tabs or spaces (then the description is the
//! rest of the line). Latitude/longitude are decimal degrees or degrees-minutes-seconds
//! (`29°45'36.5"N`, `29 45 36.5`, `-95:22:12`). Lines that don't read (a header, a blank line)
//! are skipped and reported. Each point is a POINT on layer PNTS with its number, elevation and
//! description as text on PNT-NO, PNT-ELEV and PNT-DESC, so each can be turned off.

use cadcraft_color::Color;
use cadcraft_doc::{EntityKind, HAlign, Layer, Point, Text, VAlign};
use cadcraft_geom::Vec3;
use serde_json::{Value, json};

use super::geo::zone_of;
use super::{CommandSpec, bad, f64_or, str_param};
use crate::{Result, Session};

const ID: &str = "pointimport";
/// Most points read from one file.
const MAX_POINTS: usize = 100_000;
/// Largest file read (bytes).
const MAX_TEXT: usize = 32 << 20;
/// Most skipped lines listed in the result.
const MAX_REPORTED: usize = 50;

/// Layers and colours (ACI) for the points and their labels.
pub const LAYERS: [(&str, i16); 4] = [("PNTS", 7), ("PNT-NO", 2), ("PNT-ELEV", 3), ("PNT-DESC", 4)];

pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec::new("pointimport", "Import Points", run_pointimport).alias(&["importpoints", "pnezd"]).params(
        "{text: file contents, format?: \"auto\"|\"pnezd\"|\"pllezd\" (point, lat, long, elevation, description; default auto), \
         height?: label text height (default 2), labels?: bool (default true), atElevation?: bool (points at their elevation; default \
         false: Z 0, elevation shown as a label)} → {imported, format, skipped: [{line, reason}], westAssumed, bounds: [xmin, ymin, xmax, ymax]}",
    )]
}

/// The coordinate pair a file gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Point, Northing, Easting, Elevation, Description.
    Pnezd,
    /// Point, Latitude, Longitude, Elevation, Description.
    LatLong,
}

/// One point as read.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub number: String,
    pub a: f64,
    pub b: f64,
    pub z: Option<f64>,
    pub desc: String,
    /// The second coordinate was written in degrees-minutes-seconds or with a hemisphere.
    angular: bool,
}

/// Split a line into fields: commas (with "quoted" fields), else tabs, else runs of spaces with
/// the description the rest of the line.
fn fields(line: &str) -> Vec<String> {
    if line.contains(',') {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut quoted = false;
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if quoted && chars.peek() == Some(&'"') => {
                    cur.push('"');
                    chars.next();
                }
                // A quote opens a quoted field only at its start; inside a field it is a
                // character (seconds in 29°45'36"N).
                '"' if quoted => quoted = false,
                '"' if cur.trim().is_empty() => quoted = true,
                ',' if !quoted => out.push(std::mem::take(&mut cur).trim().to_string()),
                c => cur.push(c),
            }
        }
        out.push(cur.trim().to_string());
        return out;
    }
    if line.contains('\t') {
        return line.split('\t').map(|f| f.trim().to_string()).collect();
    }
    let mut parts: Vec<String> = Vec::new();
    let mut rest = line.trim();
    while parts.len() < 4 && !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        parts.push(rest[..end].to_string());
        rest = rest[end..].trim_start();
    }
    if !rest.is_empty() {
        parts.push(rest.to_string());
    }
    parts
}

/// A coordinate: a plain number, or degrees with minutes and seconds (any separators, a leading
/// minus or a hemisphere letter for south/west). The flag says it was written as an angle.
pub fn coordinate(s: &str) -> Option<(f64, bool)> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    if let Ok(v) = t.parse::<f64>() {
        return v.is_finite().then_some((v, false));
    }
    let upper = t.to_ascii_uppercase();
    let negative = t.starts_with('-') || upper.contains('S') || upper.contains('W');
    let mut nums: Vec<f64> = Vec::new();
    let mut cur = String::new();
    for c in t.chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() || c == '.' {
            cur.push(c);
        } else if !cur.is_empty() {
            nums.push(cur.parse().ok()?);
            cur.clear();
        }
    }
    let v = match nums.as_slice() {
        [d] => *d,
        [d, m] => d + m / 60.0,
        [d, m, sec] => d + m / 60.0 + sec / 3600.0,
        _ => return None,
    };
    let v = if negative { -v } else { v };
    v.is_finite().then_some((v, true))
}

/// One line as a point, or why it isn't one.
fn row(line: &str) -> std::result::Result<Row, String> {
    let f = fields(line);
    if f.len() < 3 {
        return Err("fewer than 3 fields".into());
    }
    let number = f[0].clone();
    if number.is_empty() {
        return Err("no point number".into());
    }
    let (a, ang_a) = coordinate(&f[1]).ok_or_else(|| format!("\"{}\" is not a coordinate", f[1]))?;
    let (b, ang_b) = coordinate(&f[2]).ok_or_else(|| format!("\"{}\" is not a coordinate", f[2]))?;
    let z = match f.get(3).map(|s| s.trim()).filter(|s| !s.is_empty()) {
        Some(s) => Some(s.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("\"{s}\" is not an elevation"))?),
        None => None,
    };
    let desc = f.get(4..).map(|r| r.join(",")).unwrap_or_default().trim().to_string();
    Ok(Row { number, a, b, z, desc, angular: ang_a || ang_b })
}

/// Read every line: the points, and the skipped lines (1-based) with the reason.
pub fn parse(text: &str) -> (Vec<Row>, Vec<(usize, String)>) {
    let mut rows = Vec::new();
    let mut skipped = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_start_matches('\u{feff}').trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
            continue;
        }
        if rows.len() >= MAX_POINTS {
            skipped.push((i + 1, format!("more than {MAX_POINTS} points")));
            break;
        }
        match row(line) {
            Ok(r) => rows.push(r),
            Err(e) => skipped.push((i + 1, e)),
        }
    }
    (rows, skipped)
}

/// Whether the points look like latitude/longitude (Texas-like magnitudes, or written as angles)
/// rather than northing/easting.
pub fn detect(rows: &[Row]) -> Format {
    let looks =
        |r: &Row| r.angular || (r.a.abs() <= 90.0 && r.b.abs() <= 180.0 && (15.0..=50.0).contains(&r.a.abs()) && (60.0..=130.0).contains(&r.b.abs()));
    let n = rows.len().min(200);
    if n > 0 && rows.iter().take(n).filter(|r| looks(r)).count() * 2 > n { Format::LatLong } else { Format::Pnezd }
}

fn ensure_layer(s: &mut Session, name: &str, aci: i16) -> Result<()> {
    let d = s.doc_mut()?;
    if d.layer(name).is_none() {
        let mut l = Layer::new(name);
        l.color = Color::from_aci(aci);
        d.layers.push(l);
    }
    Ok(())
}

fn text(at: Vec3, height: f64, value: &str, style: &str) -> EntityKind {
    EntityKind::Text(Text {
        insert: at,
        align_pt: None,
        height,
        value: value.into(),
        rotation: 0.0,
        width_factor: 1.0,
        oblique: 0.0,
        style: style.into(),
        halign: HAlign::Left,
        valign: VAlign::Baseline,
    })
}

/// Shorter elevation text: no trailing zeros past two decimals.
fn elev_text(z: f64) -> String {
    format!("{z:.2}")
}

fn run_pointimport(s: &mut Session, p: &Value) -> Result<Value> {
    let source = str_param(p, "text").ok_or_else(|| bad(ID, "`text` (the file's contents) is required"))?;
    if source.len() > MAX_TEXT {
        return Err(bad(ID, "the file is too large"));
    }
    let (mut rows, skipped) = parse(source);
    if rows.is_empty() {
        return Err(bad(ID, "no points found: each line should be number, northing, easting, elevation, description (or lat/long)"));
    }
    let format = match str_param(p, "format").map(str::to_ascii_lowercase).as_deref() {
        None | Some("auto") | Some("") => detect(&rows),
        Some("pnezd") => Format::Pnezd,
        Some("pllezd" | "plled" | "latlong" | "pllzd") => Format::LatLong,
        Some(other) => return Err(bad(ID, format!("unknown format {other}: auto, pnezd or pllezd"))),
    };
    let height = f64_or(p, "height", 2.0);
    if !(height.is_finite() && height > 0.0) {
        return Err(bad(ID, "`height` must be greater than zero"));
    }
    let labels = p.get("labels").and_then(Value::as_bool).unwrap_or(true);
    let at_elevation = p.get("atElevation").and_then(Value::as_bool).unwrap_or(false);
    // To easting/northing.
    let mut west_assumed = 0usize;
    let mut points: Vec<(Row, f64, f64)> = Vec::with_capacity(rows.len());
    let mut bad_rows: Vec<(usize, String)> = Vec::new();
    match format {
        Format::Pnezd => points.extend(rows.drain(..).map(|r| (r.clone(), r.b, r.a))),
        Format::LatLong => {
            let zone = zone_of(s.doc()?).ok_or_else(|| {
                bad(ID, "these are latitude/longitude: set the drawing's Texas State Plane zone first (Insert ▸ Texas State Plane)")
            })?;
            for (i, r) in rows.drain(..).enumerate() {
                // Texas is west of Greenwich: a longitude written without its minus sign is west.
                let lon = if r.b > 0.0 {
                    west_assumed += 1;
                    -r.b
                } else {
                    r.b
                };
                match zone.forward(r.a, lon) {
                    Some((e, n)) => points.push((r, e, n)),
                    None => bad_rows.push((i + 1, format!("point {}: latitude/longitude out of range", r.number))),
                }
            }
        }
    }
    let style = s.doc()?.header.str("TEXTSTYLE", "Standard");
    for (name, aci) in LAYERS {
        ensure_layer(s, name, aci)?;
    }
    // Points shown as an X, sized with the labels, unless the drawing already chose a style.
    {
        let h = &mut s.doc_mut()?.header;
        if h.i64("PDMODE", 0) == 0 {
            h.set_i64("PDMODE", 3);
            h.set_f64("PDSIZE", height * 0.8);
        }
    }
    let saved_layer = s.doc()?.header.str("CLAYER", "0");
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let result: Result<()> = (|| {
        for (layer, part) in [("PNTS", 0), ("PNT-NO", 1), ("PNT-ELEV", 2), ("PNT-DESC", 3)] {
            if part > 0 && !labels {
                break;
            }
            s.doc_mut()?.header.set_str("CLAYER", layer);
            for (r, e, n) in &points {
                let z = if at_elevation { r.z.unwrap_or(0.0) } else { 0.0 };
                let off = height * 0.7;
                let kind = match part {
                    0 => {
                        bounds = [bounds[0].min(*e), bounds[1].min(*n), bounds[2].max(*e), bounds[3].max(*n)];
                        EntityKind::Point(Point { p: Vec3::new(*e, *n, z), angle: 0.0 })
                    }
                    1 => text(Vec3::new(e + off, n + off * 0.4, z), height, &r.number, &style),
                    2 => match r.z {
                        Some(el) => text(Vec3::new(e + off, n - height * 1.0, z), height, &elev_text(el), &style),
                        None => continue,
                    },
                    _ if r.desc.is_empty() => continue,
                    _ => text(Vec3::new(e + off, n - height * 2.4, z), height, &r.desc, &style),
                };
                s.add_entity(kind)?;
            }
        }
        Ok(())
    })();
    s.doc_mut()?.header.set_str("CLAYER", &saved_layer);
    result?;
    let reported: Vec<Value> =
        skipped.iter().chain(bad_rows.iter()).take(MAX_REPORTED).map(|(line, why)| json!({ "line": line, "reason": why })).collect();
    Ok(json!({
        "imported": points.len(),
        "format": match format { Format::Pnezd => "pnezd", Format::LatLong => "pllezd" },
        "skipped": reported,
        "skippedCount": skipped.len() + bad_rows.len(),
        "westAssumed": west_assumed,
        "bounds": bounds,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_csv_tabs_spaces_and_angles() {
        let r = row("101,13841753.50,3120040.18,45.2,\"IRF 1/2\"\" ROD, CAPPED\"").unwrap();
        assert_eq!((r.number.as_str(), r.a, r.b, r.z, r.desc.as_str()), ("101", 13841753.5, 3120040.18, Some(45.2), "IRF 1/2\" ROD, CAPPED"));
        let r = row("7\t29.76\t-95.37\t\tFENCE COR").unwrap();
        assert_eq!((r.z, r.desc.as_str()), (None, "FENCE COR"));
        let r = row("8 13841753.5 3120040.2 44.0 POWER POLE 12").unwrap();
        assert_eq!(r.desc, "POWER POLE 12");
        assert_eq!(coordinate("29°45'36\"N").map(|c| (c.0 * 1e6).round()), Some(29_760_000.0));
        assert_eq!(coordinate("95 22 12 W").map(|c| (c.0 * 1e6).round()), Some(-95_370_000.0));
        assert!(row("PNT,NORTHING,EASTING,ELEV,DESC").is_err(), "a header line is skipped");
    }

    #[test]
    fn detects_lat_long() {
        let (ll, _) = parse("1,29.76,-95.37,10,A\n2,29.761,-95.371,11,B\n");
        assert_eq!(detect(&ll), Format::LatLong);
        let (ne, _) = parse("1,13841753.5,3120040.2,10,A\n2,13841800,3120100,11,B\n");
        assert_eq!(detect(&ne), Format::Pnezd);
    }
}
