//! Survey imports into the drawing:
//!
//! * LEGALPLOT draws a legal description that has already been read (by the metes-and-bounds
//!   reader, `/api/jobs/{id}/cad`): each tract's boundary as a closed polyline with its arcs, the
//!   commencing courses and any centerline, monuments, and the tract name and area. Each tract
//!   becomes a group, so one click picks the whole tract to move or rotate it, and the new
//!   objects are left selected. Bearings and distances are labelled with LINELABEL.
//! * KMZIMPORT reads a Google Earth KMZ or KML: polygons, paths and placemarks, projected into
//!   the drawing's Texas State Plane zone (longitude/latitude taken on the zone's datum, as
//!   KMZEXPORT writes them), on a layer named after the file, grouped.

use cadcraft_color::Color;
use cadcraft_doc::{EntityKind, HAlign, Handle, Point, Text, VAlign};
use cadcraft_geom::{PolyVertex, Vec2, Vec3};
use serde_json::{Value, json};

use super::geo::zone_of;
use super::helpers::{circle, lwpoly};
use super::points::ensure_layer;
use super::{CommandSpec, bad, bool_or, point_param, str_param};
use crate::{Result, Session};

const PLOT: &str = "legalplot";
const KMZ_IN: &str = "kmzimport";

/// Layers for a plotted description, with their colours.
const L_BDY: (&str, i16) = ("LEGAL-BDY", 3);
const L_TIE: (&str, i16) = ("LEGAL-TIE", 5);
const L_CL: (&str, i16) = ("LEGAL-CL", 30);
const L_MON: (&str, i16) = ("LEGAL-MON", 1);
const L_TXT: (&str, i16) = ("LEGAL-TEXT", 7);

/// Most vertices accepted for one figure, and figures for one import.
const MAX_VERTS: usize = 200_000;
const MAX_FIGURES: usize = 50_000;
/// Largest KMZ/KML accepted (bytes, after base64 decoding / unzipping).
const MAX_BYTES: usize = 64 << 20;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(PLOT, "Plot Legal Description", run_legalplot).alias(&["plotlegal", "legalimport"]).params(
            "{tracts: [{label?, parcel?: [[x,y,bulge]], centerline?: [[x,y,bulge]], ties?: [[x,y,bulge]], monuments?: [[x,y,text]], area_acres?}], \
                 at?: [x,y] (put the first point here instead), labels?: bool (bearing/distance labels, default true), group?: bool (default true), \
                 name?: text} → {handles, groups, bounds, first}",
        ),
        CommandSpec::new(KMZ_IN, "Import KMZ/KML (Google Earth)", run_kmzimport).alias(&["importkmz", "kmlimport", "importkml"]).params(
            "{data: base64 of the .kmz or .kml file | text: KML, name?: file name (the layer is KML-<name>), group?: bool (default true)} → \
                 {polygons, paths, points, handles, layer, bounds, skipped}",
        ),
    ]
}

// ---------------------------------------------------------------------------------------------
// LEGALPLOT

fn verts_of(v: Option<&Value>) -> Vec<PolyVertex> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .take(MAX_VERTS)
                .filter_map(|p| {
                    let p = p.as_array()?;
                    let (x, y) = (p.first()?.as_f64()?, p.get(1)?.as_f64()?);
                    let b = p.get(2).and_then(Value::as_f64).filter(|b| b.is_finite()).unwrap_or(0.0);
                    (x.is_finite() && y.is_finite()).then(|| PolyVertex { bulge: b, ..PolyVertex::new(Vec2::new(x, y)) })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn on_layer(s: &mut Session, h: Handle, layer: &str) -> Result<()> {
    let name = layer.to_string();
    s.doc_mut()?.modify_entity(h, |e| {
        e.common.layer = name;
        e.common.color = Color::ByLayer;
    })?;
    Ok(())
}

fn add_on(s: &mut Session, kind: EntityKind, layer: &str, out: &mut Vec<Handle>) -> Result<Handle> {
    let h = s.add_entity(kind)?;
    on_layer(s, h, layer)?;
    out.push(h);
    Ok(h)
}

fn text_kind(at: Vec2, height: f64, value: &str, style: &str, centered: bool) -> EntityKind {
    EntityKind::Text(Text {
        insert: at.to3(0.0),
        align_pt: centered.then(|| at.to3(0.0)),
        height,
        value: value.into(),
        rotation: 0.0,
        width_factor: 1.0,
        oblique: 0.0,
        style: style.into(),
        halign: if centered { HAlign::Center } else { HAlign::Left },
        valign: if centered { VAlign::Middle } else { VAlign::Baseline },
        backwards: false,
        upside_down: false,
    })
}

/// Area-weighted centroid of a closed vertex ring (bulges ignored: only for placing the label).
fn centroid(vs: &[PolyVertex]) -> Option<Vec2> {
    let o = vs.first()?.p;
    let (mut a, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for i in 0..vs.len() {
        let (p, q) = (vs[i].p - o, vs[(i + 1) % vs.len()].p - o);
        let c = p.x * q.y - q.x * p.y;
        a += c;
        cx += (p.x + q.x) * c;
        cy += (p.y + q.y) * c;
    }
    if a.abs() < 1e-9 {
        let n = vs.len() as f64;
        return Some(Vec2::new(vs.iter().map(|v| v.p.x).sum::<f64>() / n, vs.iter().map(|v| v.p.y).sum::<f64>() / n));
    }
    Some(Vec2::new(o.x + cx / (3.0 * a), o.y + cy / (3.0 * a)))
}

fn run_legalplot(s: &mut Session, p: &Value) -> Result<Value> {
    let tracts = p.get("tracts").and_then(Value::as_array).ok_or_else(|| bad(PLOT, "`tracts` is required"))?.clone();
    if tracts.is_empty() {
        return Err(bad(PLOT, "the description has no tracts to draw"));
    }
    let parsed: Vec<_> = tracts
        .iter()
        .map(|t| {
            (
                str_param(t, "label").unwrap_or("").to_string(),
                verts_of(t.get("parcel")),
                verts_of(t.get("centerline")),
                verts_of(t.get("ties")),
                t.get("monuments").and_then(Value::as_array).cloned().unwrap_or_default(),
                t.get("area_acres").and_then(Value::as_f64),
            )
        })
        .collect();
    if parsed.iter().all(|t| t.1.len() < 2 && t.2.len() < 2 && t.3.len() < 2) {
        return Err(bad(PLOT, "the description has no courses to draw"));
    }
    // The first point named (start of the commencing courses, else of the centerline, else the
    // point of beginning): what `at` moves.
    let first = parsed
        .first()
        .and_then(|t| {
            if t.3.len() >= 2 {
                t.3.first()
            } else if t.2.len() >= 2 {
                t.2.first()
            } else {
                t.1.first()
            }
        })
        .map(|v| v.p)
        .unwrap_or_default();
    let shift = point_param(p, "at").filter(|a| a.x.is_finite() && a.y.is_finite()).map_or(Vec2::new(0.0, 0.0), |a| a - first);
    let mv = |vs: &[PolyVertex]| -> Vec<PolyVertex> { vs.iter().map(|v| PolyVertex { p: v.p + shift, ..*v }).collect() };

    for (name, aci) in [L_BDY, L_TIE, L_CL, L_MON, L_TXT] {
        ensure_layer(s, name, aci)?;
    }
    let (factor, style) = {
        let d = s.doc()?;
        (d.current_anno_scale().factor().max(1.0), d.header.str("TEXTSTYLE", "Standard"))
    };
    let labels = bool_or(p, "labels", true);
    let grouped = bool_or(p, "group", true);
    let title = str_param(p, "name").unwrap_or("Legal description").to_string();
    let mut all: Vec<Handle> = Vec::new();
    let mut groups: Vec<String> = Vec::new();
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut grow = |vs: &[PolyVertex]| {
        for v in vs {
            bounds = [bounds[0].min(v.p.x), bounds[1].min(v.p.y), bounds[2].max(v.p.x), bounds[3].max(v.p.y)];
        }
    };
    for (i, (label, parcel, centerline, ties, monuments, acres)) in parsed.iter().enumerate() {
        let mut mine: Vec<Handle> = Vec::new();
        let mut linework: Vec<Handle> = Vec::new();
        if parcel.len() >= 2 {
            let vs = mv(parcel);
            grow(&vs);
            let h = add_on(s, lwpoly(vs.clone(), true), L_BDY.0, &mut mine)?;
            linework.push(h);
            let name = if label.is_empty() { if parsed.len() > 1 { format!("Tract {}", i + 1) } else { String::new() } } else { label.clone() };
            if let Some(c) = centroid(&vs) {
                let mut lines = Vec::new();
                if !name.is_empty() {
                    lines.push(name);
                }
                if let Some(a) = acres.filter(|a| a.is_finite() && *a > 0.0) {
                    lines.push(format!("{a:.3} ACRES"));
                }
                let h0 = 0.12 * factor;
                for (k, line) in lines.iter().enumerate() {
                    let at = Vec2::new(c.x, c.y + (lines.len() as f64 / 2.0 - k as f64 - 0.5) * h0 * 1.6);
                    add_on(s, text_kind(at, h0, line, &style, true), L_TXT.0, &mut mine)?;
                }
            }
        }
        if centerline.len() >= 2 {
            let vs = mv(centerline);
            grow(&vs);
            linework.push(add_on(s, lwpoly(vs, false), L_CL.0, &mut mine)?);
        }
        if ties.len() >= 2 {
            let vs = mv(ties);
            grow(&vs);
            linework.push(add_on(s, lwpoly(vs, false), L_TIE.0, &mut mine)?);
        }
        for m in monuments.iter().take(MAX_FIGURES) {
            let Some(a) = m.as_array() else { continue };
            let (Some(x), Some(y)) = (a.first().and_then(Value::as_f64), a.get(1).and_then(Value::as_f64)) else { continue };
            let at = Vec2::new(x, y) + shift;
            add_on(s, circle(at, 0.04 * factor), L_MON.0, &mut mine)?;
            let txt = a.get(2).and_then(Value::as_str).unwrap_or("").trim();
            if !txt.is_empty() {
                let h0 = 0.06 * factor;
                let txt: String = txt.chars().take(120).collect();
                add_on(s, text_kind(at + Vec2::new(0.08 * factor, -h0 * 0.5), h0, &txt, &style, false), L_MON.0, &mut mine)?;
            }
        }
        if labels && !linework.is_empty() {
            let space = s.space();
            let handles_now = |s: &Session| -> Result<Vec<Handle>> { Ok(s.doc()?.space(&space).map(|st| st.handles()).unwrap_or_default()) };
            let before: std::collections::HashSet<Handle> = handles_now(s)?.into_iter().collect();
            let hs: Vec<String> = linework.iter().map(|h| h.hex()).collect();
            if super::linelabel::run_linelabel(s, &json!({ "handles": hs })).is_ok() {
                let added: Vec<Handle> = handles_now(s)?.into_iter().filter(|h| !before.contains(h)).collect();
                mine.extend(added);
            }
        }
        if grouped && !mine.is_empty() {
            let desc = if parsed.len() > 1 { format!("{title}: {}", parsed[i].0) } else { title.clone() };
            groups.push(super::groups::create(s, None, &desc, &mine, true)?);
        }
        all.extend(mine);
    }
    s.set_selection(all.clone());
    let at = first + shift;
    Ok(json!({
        "handles": all.iter().map(|h| h.hex()).collect::<Vec<_>>(),
        "groups": groups,
        "bounds": bounds,
        "first": [at.x, at.y],
    }))
}

// ---------------------------------------------------------------------------------------------
// KMZIMPORT

fn u16_at(b: &[u8], i: usize) -> Option<usize> {
    b.get(i..i + 2).map(|s| usize::from(u16::from_le_bytes([s[0], s[1]])))
}
fn u32_at(b: &[u8], i: usize) -> Option<usize> {
    b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]) as usize)
}

/// The KML inside a KMZ (a ZIP): `doc.kml` if present, else the first `.kml`. Read from the
/// central directory, so data descriptors are fine; stored or deflated entries.
pub fn kml_from_zip(z: &[u8]) -> std::result::Result<Vec<u8>, String> {
    let eocd =
        (0..z.len().saturating_sub(21)).rev().take(65_557).find(|&i| z[i..].starts_with(b"PK\x05\x06")).ok_or("not a KMZ (no ZIP directory)")?;
    let count = u16_at(z, eocd + 10).ok_or("bad ZIP")?;
    let mut at = u32_at(z, eocd + 16).ok_or("bad ZIP")?;
    let mut best: Option<(bool, usize, usize, usize, usize)> = None; // (is doc.kml, method, comp size, size, local header)
    for _ in 0..count {
        if !z.get(at..).is_some_and(|r| r.starts_with(b"PK\x01\x02")) {
            break;
        }
        let method = u16_at(z, at + 10).ok_or("bad ZIP")?;
        let csize = u32_at(z, at + 20).ok_or("bad ZIP")?;
        let size = u32_at(z, at + 24).ok_or("bad ZIP")?;
        let nlen = u16_at(z, at + 28).ok_or("bad ZIP")?;
        let xlen = u16_at(z, at + 30).ok_or("bad ZIP")?;
        let clen = u16_at(z, at + 32).ok_or("bad ZIP")?;
        let local = u32_at(z, at + 42).ok_or("bad ZIP")?;
        let name = String::from_utf8_lossy(z.get(at + 46..at + 46 + nlen).ok_or("bad ZIP")?).to_ascii_lowercase();
        if name.ends_with(".kml") {
            let doc = name.rsplit('/').next() == Some("doc.kml");
            if best.is_none_or(|b| doc && !b.0) {
                best = Some((doc, method, csize, size, local));
            }
        }
        at += 46 + nlen + xlen + clen;
    }
    let (_, method, csize, size, local) = best.ok_or("the KMZ holds no .kml file")?;
    if size > MAX_BYTES {
        return Err("the KML inside the KMZ is too large".into());
    }
    if !z.get(local..).is_some_and(|r| r.starts_with(b"PK\x03\x04")) {
        return Err("bad ZIP entry".into());
    }
    let start = local + 30 + u16_at(z, local + 26).ok_or("bad ZIP")? + u16_at(z, local + 28).ok_or("bad ZIP")?;
    let data = z.get(start..start + csize).ok_or("the KMZ is cut short")?;
    match method {
        0 => Ok(data.to_vec()),
        8 => miniz_oxide::inflate::decompress_to_vec_with_limit(data, MAX_BYTES).map_err(|e| format!("could not unzip the KML: {e:?}")),
        m => Err(format!("unsupported ZIP compression method {m}")),
    }
}

/// One shape read from the KML: a name and either a point, a path or a polygon's rings.
#[derive(Debug, PartialEq)]
pub enum Figure {
    Point(String, (f64, f64)),
    Path(String, Vec<(f64, f64)>),
    Ring(String, Vec<(f64, f64)>),
}

fn unescape(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("<![CDATA[").and_then(|x| x.strip_suffix("]]>")).unwrap_or(s);
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&").trim().to_string()
}

/// Tag name without a namespace prefix, from the text after '<'.
fn tag_name(t: &str) -> &str {
    let end = t.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(t.len());
    let n = &t[..end];
    n.rsplit(':').next().unwrap_or(n)
}

/// Longitude,latitude[,altitude] tuples.
fn coords(text: &str) -> Vec<(f64, f64)> {
    text.split_whitespace()
        .filter_map(|t| {
            let mut it = t.split(',');
            let lon = it.next()?.trim().parse::<f64>().ok()?;
            let lat = it.next()?.trim().parse::<f64>().ok()?;
            (lon.is_finite() && lat.is_finite()).then_some((lon, lat))
        })
        .collect()
}

/// Placemarks' geometry from KML text: a small tag scanner (KML is regular enough; no DTDs).
pub fn parse_kml(kml: &str) -> Vec<Figure> {
    let mut out = Vec::new();
    let mut name = String::new();
    let mut in_placemark = false;
    let mut stack: Vec<String> = Vec::new();
    let mut i = 0;
    while let Some(off) = kml[i..].find('<') {
        let lt = i + off;
        if kml[lt..].starts_with("<!--") {
            i = kml[lt..].find("-->").map_or(kml.len(), |e| lt + e + 3);
            continue;
        }
        if kml[lt..].starts_with("<![CDATA[") || kml[lt..].starts_with("<?") || kml[lt..].starts_with("<!") {
            let close = if kml[lt..].starts_with("<![CDATA[") { "]]>" } else { ">" };
            i = kml[lt..].find(close).map_or(kml.len(), |e| lt + e + close.len());
            continue;
        }
        let Some(gt) = kml[lt..].find('>').map(|e| lt + e) else { break };
        let inner = &kml[lt + 1..gt];
        let closing = inner.starts_with('/');
        let self_closing = inner.ends_with('/');
        let tag = tag_name(inner.trim_start_matches('/')).to_string();
        i = gt + 1;
        if closing {
            if tag == "Placemark" {
                in_placemark = false;
            }
            if let Some(pos) = stack.iter().rposition(|t| *t == tag) {
                stack.truncate(pos);
            }
            continue;
        }
        if self_closing {
            continue;
        }
        // Text content up to the next tag (or the CDATA block).
        let text_end = |from: usize| -> (String, usize) {
            let rest = &kml[from..];
            if rest.trim_start().starts_with("<![CDATA[") {
                let s0 = from + rest.find("<![CDATA[").unwrap_or(0);
                let e = kml[s0..].find("]]>").map_or(kml.len(), |e| s0 + e + 3);
                (kml[s0..e].to_string(), e)
            } else {
                let e = rest.find('<').map_or(kml.len(), |e| from + e);
                (kml[from..e].to_string(), e)
            }
        };
        match tag.as_str() {
            "Placemark" => {
                in_placemark = true;
                name.clear();
            }
            "name" if in_placemark && !stack.iter().any(|t| matches!(t.as_str(), "Point" | "LineString" | "Polygon" | "LinearRing")) => {
                let (t, e) = text_end(i);
                name = unescape(&t);
                i = e;
            }
            "coordinates" if in_placemark => {
                let (t, e) = text_end(i);
                i = e;
                let pts = coords(&t);
                let parent = stack.iter().rev().find(|t| matches!(t.as_str(), "Point" | "LineString" | "LinearRing" | "gx:Track")).cloned();
                match parent.as_deref() {
                    Some("Point") if !pts.is_empty() => out.push(Figure::Point(name.clone(), pts[0])),
                    Some("LinearRing") if pts.len() >= 3 => out.push(Figure::Ring(name.clone(), pts)),
                    Some("LineString") if pts.len() >= 2 => out.push(Figure::Path(name.clone(), pts)),
                    _ => {}
                }
                if out.len() >= MAX_FIGURES {
                    break;
                }
            }
            _ => {}
        }
        stack.push(tag);
    }
    out
}

/// Layer names: letters, digits, space, - and _ only.
fn layer_name(file: &str) -> String {
    let stem = file.rsplit(['/', '\\']).next().unwrap_or(file);
    let stem = stem
        .strip_suffix(".kmz")
        .or_else(|| stem.strip_suffix(".kml"))
        .or_else(|| stem.strip_suffix(".KMZ"))
        .or_else(|| stem.strip_suffix(".KML"))
        .unwrap_or(stem);
    let clean: String = stem.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).take(60).collect();
    format!("KML-{}", if clean.trim().is_empty() { "IMPORT".into() } else { clean.trim().to_string() })
}

fn run_kmzimport(s: &mut Session, p: &Value) -> Result<Value> {
    let zone = zone_of(s.doc()?).ok_or_else(|| bad(KMZ_IN, "set the drawing's Texas State Plane zone first (Survey ▸ State Plane)"))?;
    let raw: Vec<u8> = if let Some(d) = str_param(p, "data") {
        if d.len() > MAX_BYTES / 3 * 4 + 1024 {
            return Err(bad(KMZ_IN, "the file is too large"));
        }
        super::file::base64_decode(d.trim()).ok_or_else(|| bad(KMZ_IN, "the file data is not base64"))?
    } else if let Some(t) = str_param(p, "text") {
        t.as_bytes().to_vec()
    } else {
        return Err(bad(KMZ_IN, "give `data` (base64 of the file) or `text` (KML)"));
    };
    let kml_bytes = if raw.starts_with(b"PK") { kml_from_zip(&raw).map_err(|e| bad(KMZ_IN, e))? } else { raw };
    let kml = String::from_utf8_lossy(&kml_bytes);
    let figures = parse_kml(&kml);
    if figures.is_empty() {
        return Err(bad(KMZ_IN, "no points, paths or polygons found in the file"));
    }
    let layer = layer_name(str_param(p, "name").unwrap_or("import"));
    ensure_layer(s, &layer, 2)?;
    let (factor, style) = {
        let d = s.doc()?;
        (d.current_anno_scale().factor().max(1.0), d.header.str("TEXTSTYLE", "Standard"))
    };
    let proj = |(lon, lat): (f64, f64)| zone.forward(lat, lon).map(|(x, y)| Vec2::new(x, y));
    let (mut polygons, mut paths, mut points, mut skipped) = (0, 0, 0, 0);
    let mut hs: Vec<Handle> = Vec::new();
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut grow = |v: Vec2| bounds = [bounds[0].min(v.x), bounds[1].min(v.y), bounds[2].max(v.x), bounds[3].max(v.y)];
    for f in &figures {
        match f {
            Figure::Point(name, ll) => {
                let Some(at) = proj(*ll) else {
                    skipped += 1;
                    continue;
                };
                grow(at);
                add_on(s, EntityKind::Point(Point { p: Vec3::new(at.x, at.y, 0.0), angle: 0.0 }), &layer, &mut hs)?;
                if !name.is_empty() {
                    let h0 = 0.08 * factor;
                    let txt: String = name.chars().take(120).collect();
                    add_on(s, text_kind(at + Vec2::new(h0 * 0.6, h0 * 0.3), h0, &txt, &style, false), &layer, &mut hs)?;
                }
                points += 1;
            }
            Figure::Path(_, pts) | Figure::Ring(_, pts) => {
                let mut vs: Vec<PolyVertex> = pts.iter().take(MAX_VERTS).filter_map(|ll| proj(*ll)).map(PolyVertex::new).collect();
                let ring = matches!(f, Figure::Ring(..));
                if ring && vs.len() > 2 && vs.first().map(|v| v.p) == vs.last().map(|v| v.p) {
                    vs.pop(); // KML repeats the first point to close a ring
                }
                vs.dedup_by(|a, b| a.p == b.p);
                if vs.len() < 2 {
                    skipped += 1;
                    continue;
                }
                vs.iter().for_each(|v| grow(v.p));
                add_on(s, lwpoly(vs, ring), &layer, &mut hs)?;
                if ring { polygons += 1 } else { paths += 1 }
            }
        }
    }
    if hs.is_empty() {
        return Err(bad(KMZ_IN, "nothing in the file falls inside the zone"));
    }
    let mut group = Value::Null;
    if bool_or(p, "group", true) {
        group = json!(super::groups::create(s, None, &format!("Imported {layer}"), &hs, true)?);
    }
    s.set_selection(hs.clone());
    Ok(json!({
        "polygons": polygons, "paths": paths, "points": points, "skipped": skipped, "layer": layer, "group": group,
        "handles": hs.iter().map(|h| h.hex()).collect::<Vec<_>>(), "bounds": bounds,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kml_shapes_are_read() {
        let k = r#"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document><name>Doc</name>
        <Placemark><name>Tract &amp; 1</name><Polygon><outerBoundaryIs><LinearRing><coordinates>
        -95.1,29.7,0 -95.0,29.7,0 -95.0,29.8,0 -95.1,29.7,0</coordinates></LinearRing></outerBoundaryIs></Polygon></Placemark>
        <Placemark><name><![CDATA[Road]]></name><LineString><coordinates>-95.1,29.7 -95.2,29.75</coordinates></LineString></Placemark>
        <!-- <Placemark><Point><coordinates>0,0</coordinates></Point></Placemark> -->
        <Placemark><name>IR</name><Point><coordinates>-95.05,29.72,0</coordinates></Point></Placemark></Document></kml>"#;
        let f = parse_kml(k);
        assert_eq!(f.len(), 3, "{f:?}");
        assert!(matches!(&f[0], Figure::Ring(n, p) if n == "Tract & 1" && p.len() == 4));
        assert!(matches!(&f[1], Figure::Path(n, p) if n == "Road" && p.len() == 2));
        assert!(matches!(&f[2], Figure::Point(n, (x, _)) if n == "IR" && (*x + 95.05).abs() < 1e-9));
    }

    #[test]
    fn kmz_from_our_own_export_reads_back() {
        let kml = "<kml><Placemark><name>A</name><LineString><coordinates>-97,30 -97.1,30.1</coordinates></LineString></Placemark></kml>";
        let z = super::super::kmz::zip_one("doc.kml", kml.as_bytes()).unwrap();
        assert_eq!(kml_from_zip(&z).unwrap(), kml.as_bytes());
    }
}
