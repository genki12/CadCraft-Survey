//! POINTIMPORT: survey points from a text file, one point per line, as
//! `Point number, Northing, Easting, Elevation, Description` (PNEZD) or
//! `Point number, Latitude, Longitude, Elevation, Description` (lat/long, converted through the
//! drawing's Texas State Plane zone).
//!
//! Fields are separated by commas (quotes allowed), tabs or spaces (then the description is the
//! rest of the line). Latitude/longitude are decimal degrees or degrees-minutes-seconds
//! (`29°45'36.5"N`, `29 45 36.5`, `-95:22:12`). Lines that don't read (a header, a blank line)
//! are skipped and reported.
//!
//! A survey point is a reference to block `SVYPT` (a POINT and three attribute definitions) on
//! layer PNTS, with attributes PN (number, layer PNT-NO), ELEV (layer PNT-ELEV) and DESC (layer
//! PNT-DESC): the labels move with the point, each kind of label can be turned off, and any CAD
//! program reads them. POINTADD places points by picking or typing coordinates; POINTEXPORT
//! writes them out as CSV.

use cadcraft_color::Color;
use std::sync::Arc;

use cadcraft_doc::{Attrib, Block, Common, Entity, EntityKind, HAlign, Insert, Layer, Point, Text, VAlign};
use cadcraft_geom::{Vec2, Vec3};
use serde_json::{Value, json};

use super::geo::zone_of;
use super::{CommandSpec, bad, f64_or, point_param, str_param};
use crate::prompt::{Accept, Input, Interactive, Prompt, Step};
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

/// The survey point block (annotative: drawn in plotted inches, scaled by the drawing's
/// annotation scale about the point) and its attribute tags. `SVYPT` is the earlier,
/// non-annotative block, still read for export.
pub const BLOCK: &str = "SURVEY_PT";
const OLD_BLOCK: &str = "SVYPT";
/// Default label height on paper (inches): 0.08", the usual small text on a civil sheet.
pub const PAPER_HEIGHT: f64 = 0.08;
/// Half the width of the point's X on paper (inches).
const MARK: f64 = 0.04;
const TAG_NUMBER: &str = "PN";
const TAG_ELEV: &str = "ELEV";
const TAG_DESC: &str = "DESC";
/// Session-only header variable: the paper label height used last (POINTADD's default).
const HEIGHT_VAR: &str = "CADCRAFT_PTHEIGHT";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("pointadd", "Add Survey Point", run_pointadd).alias(&["addpoint", "cogo"]).params(
            "{at?: [easting, northing] | lat?, lon?, number?: text (default next free), elevation?, description?, height?} → {handle, number, at}; \
             interactive: pick or type locations, then elevation and description, until Enter",
        ).interactive(|_| Ok(Box::new(PointAddM::default()))),
        CommandSpec::new("pointscale", "Survey Point Drawing Scale", run_pointscale).params(
            "{scale: N (1\" = N'; adds 1:N to the scale list if missing)} → {name}: sets the annotation scale (CANNOSCALE) that survey points are drawn at, \
             and makes every survey point support it",
        ),
        CommandSpec::new("pointlist", "List Survey Points", run_pointlist)
            .params("{} → {points: [{handle, number, northing, easting, elevation, description, layer, block, lat?, lon?}], blocks: [names], markers: [[block, label]]}")
            .noundo(),
        CommandSpec::new("pointedit", "Edit Survey Points", run_pointedit).params(
            "{handles: [hex], block?: block name (the marker), layer?, number?, elevation?: number or \"\", description?} → {changed}",
        ),
        CommandSpec::new("pointexport", "Export Survey Points", run_pointexport).params(
            "{format?: \"pnezd\"|\"pllezd\" (default pnezd), handles?: [hex] (default all survey points and POINTs), header?: bool (default true), \
             path?: file to write (desktop; the web downloads it), name?: download name} → {text, count, name}",
        ).noundo(),
        CommandSpec::new("pointimport", "Import Points", run_pointimport).alias(&["importpoints", "pnezd"]).params(
        "{text: file contents, format?: \"auto\"|\"pnezd\"|\"pllezd\" (point, lat, long, elevation, description; default auto), \
         height?: label height on paper in inches (default 0.08; points are annotative), labels?: bool (default true), atElevation?: bool (points at their elevation; default \
         false: Z 0, elevation shown as a label)} → {imported, format, skipped: [{line, reason}], westAssumed, bounds: [xmin, ymin, xmax, ymax]}",
        ),
    ]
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

pub(crate) fn ensure_layer(s: &mut Session, name: &str, aci: i16) -> Result<()> {
    let d = s.doc_mut()?;
    if d.layer(name).is_none() {
        let mut l = Layer::new(name);
        l.color = Color::from_aci(aci);
        d.layers.push(l);
    }
    Ok(())
}

fn text(at: Vec3, height: f64, value: &str, style: &str) -> Text {
    Text {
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
        backwards: false,
        upside_down: false,
    }
}

/// Elevation as shown in the label and written to a file.
fn elev_text(z: f64) -> String {
    format!("{z:.2}")
}

/// Where each label sits from the point, in label heights: number above right, elevation and
/// description below it.
fn label_offsets(h: f64) -> [(&'static str, &'static str, Vec2); 3] {
    [
        (TAG_NUMBER, "PNT-NO", Vec2::new(0.7 * h, 0.28 * h)),
        (TAG_ELEV, "PNT-ELEV", Vec2::new(0.7 * h, -h)),
        (TAG_DESC, "PNT-DESC", Vec2::new(0.7 * h, -2.4 * h)),
    ]
}

/// The layers and block SURVEY_PT, made the first time a survey point is placed.
fn prepare(s: &mut Session, height: f64) -> Result<()> {
    for (name, aci) in LAYERS {
        ensure_layer(s, name, aci)?;
    }
    let style = s.doc()?.header.str("TEXTSTYLE", "Standard");
    let d = s.doc_mut()?;
    d.header.set_f64(HEIGHT_VAR, height);
    if d.block(BLOCK).is_none() {
        let mut b = Block::new(BLOCK);
        b.annotative = true;
        b.description = "Survey point (annotative): number, elevation, description".into();
        let mut push = |d: &mut cadcraft_doc::Drawing, kind: EntityKind| {
            let handle = d.new_handle();
            b.entities.push(Entity { handle, common: Common::default(), kind });
        };
        // The node (a POINT, for Node snaps) and an X that scales with the labels.
        push(d, EntityKind::Point(Point { p: Vec3::ZERO, angle: 0.0 }));
        for (a, b2) in [((-MARK, -MARK), (MARK, MARK)), ((-MARK, MARK), (MARK, -MARK))] {
            push(d, EntityKind::Line(cadcraft_doc::Line { a: Vec3::new(a.0, a.1, 0.0), b: Vec3::new(b2.0, b2.1, 0.0) }));
        }
        for (tag, _, off) in label_offsets(PAPER_HEIGHT) {
            let prompt = match tag {
                TAG_NUMBER => "Point number",
                TAG_ELEV => "Elevation",
                _ => "Description",
            };
            push(
                d,
                EntityKind::AttDef(Attrib {
                    tag: tag.into(),
                    text: text(off.to3(0.0), PAPER_HEIGHT, "", &style),
                    invisible: false,
                    constant: false,
                    prompt: prompt.into(),
                    props: Default::default(),
                    multiline: None,
                    modes: Default::default(),
                }),
            );
        }
        d.blocks.insert(BLOCK.into(), Arc::new(b));
    }
    make_markers(s.doc_mut()?);
    Ok(())
}

/// The circle, square and triangle marker blocks (annotative, the X's size on paper), each
/// with the node POINT at its base.
fn make_markers(d: &mut cadcraft_doc::Drawing) {
    let r = MARK * 1.2;
    let line = |a: (f64, f64), b: (f64, f64)| EntityKind::Line(cadcraft_doc::Line { a: Vec3::new(a.0, a.1, 0.0), b: Vec3::new(b.0, b.1, 0.0) });
    let shapes: [(&str, Vec<EntityKind>); 3] = [
        ("SURVEY_PT_CIRCLE", vec![EntityKind::Circle(cadcraft_doc::Circle { center: Vec3::ZERO, radius: r })]),
        ("SURVEY_PT_SQUARE", vec![line((-r, -r), (r, -r)), line((r, -r), (r, r)), line((r, r), (-r, r)), line((-r, r), (-r, -r))]),
        ("SURVEY_PT_TRIANGLE", {
            let (a, b, c) = ((0.0, r * 1.15), (-r, -r * 0.6), (r, -r * 0.6));
            vec![line(a, b), line(b, c), line(c, a)]
        }),
    ];
    for (name, parts) in shapes {
        if d.block(name).is_some() {
            continue;
        }
        let mut b = Block::new(name);
        b.annotative = true;
        b.description = "Survey point marker (annotative)".into();
        for kind in std::iter::once(EntityKind::Point(Point { p: Vec3::ZERO, angle: 0.0 })).chain(parts) {
            let handle = d.new_handle();
            b.entities.push(Entity { handle, common: Common::default(), kind });
        }
        d.blocks.insert(name.into(), Arc::new(b));
    }
}

/// One survey point to place.
pub struct NewPoint<'a> {
    pub at: Vec2,
    pub z: f64,
    pub number: &'a str,
    pub elevation: Option<f64>,
    pub description: &'a str,
    pub height: f64,
}

/// Place a survey point (call [`prepare`] first): a SVYPT reference on PNTS with its labels.
fn place(s: &mut Session, pt: &NewPoint<'_>, style: &str) -> Result<cadcraft_doc::Handle> {
    let attribs = label_offsets(pt.height)
        .into_iter()
        .map(|(tag, layer, off)| {
            let value = match tag {
                TAG_NUMBER => pt.number.to_string(),
                TAG_ELEV => pt.elevation.map(elev_text).unwrap_or_default(),
                _ => pt.description.to_string(),
            };
            Attrib {
                tag: tag.into(),
                text: text((pt.at + off).to3(pt.z), pt.height, &value, style),
                invisible: false,
                constant: false,
                prompt: String::new(),
                props: cadcraft_doc::AttribProps { layer: Some(layer.into()), ..Default::default() },
                multiline: None,
                modes: Default::default(),
            }
        })
        .collect();
    let d = s.doc_mut()?;
    let saved = d.header.str("CLAYER", "0");
    d.header.set_str("CLAYER", "PNTS");
    let added = s.add_entity(EntityKind::Insert(Insert { block: BLOCK.into(), insert: pt.at.to3(pt.z), attribs, ..Insert::default() }));
    s.doc_mut()?.header.set_str("CLAYER", &saved);
    let h = added?;
    // Annotative at every scale of the drawing's list, so it resizes whichever one is chosen.
    let scales = all_scales(s.doc()?);
    s.doc_mut()?.modify_entity(h, |e| e.common.anno_scales = scales)?;
    Ok(h)
}

/// The drawing's scales, the current one included.
pub(crate) fn all_scales(d: &cadcraft_doc::Drawing) -> Vec<cadcraft_doc::AnnoScale> {
    let mut v: Vec<_> = d.scales.iter().filter(|s| s.is_valid()).cloned().collect();
    let cur = d.current_anno_scale();
    if !v.iter().any(|s| s.name == cur.name) {
        v.push(cur);
    }
    v.truncate(cadcraft_doc::MAX_SCALES);
    v
}

/// A survey point as read back from the drawing.
#[derive(Clone, Debug, PartialEq)]
pub struct SurveyPoint {
    pub handle: cadcraft_doc::Handle,
    pub number: String,
    pub at: Vec3,
    pub elevation: Option<f64>,
    pub description: String,
    pub layer: String,
    /// The block the point is drawn with (empty for a plain POINT).
    pub block: String,
    /// Every attribute on the reference, as (tag, value), in order (empty for a plain POINT).
    pub attributes: Vec<(String, String)>,
}

/// Whether `i` is a survey point: a reference with a point-number attribute (whatever block it
/// is drawn with now), or one of the survey point blocks.
pub(crate) fn is_survey_insert(i: &Insert) -> bool {
    i.attribs.iter().any(|a| a.tag.eq_ignore_ascii_case(TAG_NUMBER)) || i.block.eq_ignore_ascii_case(BLOCK) || i.block.eq_ignore_ascii_case(OLD_BLOCK)
}

/// The marker blocks made with the survey point block (annotative, sized in plotted inches),
/// shown first in the block choice.
pub const MARKERS: [(&str, &str); 4] =
    [(BLOCK, "X"), ("SURVEY_PT_CIRCLE", "Circle"), ("SURVEY_PT_SQUARE", "Square"), ("SURVEY_PT_TRIANGLE", "Triangle")];

/// The survey point an entity is: a SVYPT reference (its attributes), or a plain POINT (no
/// number; its Z as the elevation when not 0).
fn survey_point(e: &Entity) -> Option<SurveyPoint> {
    match &e.kind {
        EntityKind::Insert(i) if is_survey_insert(i) => {
            let get =
                |tag: &str| i.attribs.iter().find(|a| a.tag.eq_ignore_ascii_case(tag)).map(|a| a.text.value.trim().to_string()).unwrap_or_default();
            let elev = get(TAG_ELEV);
            Some(SurveyPoint {
                handle: e.handle,
                layer: e.common.layer.clone(),
                block: i.block.clone(),
                number: get(TAG_NUMBER),
                at: i.insert,
                elevation: elev.parse::<f64>().ok().filter(|v| v.is_finite()).or((i.insert.z != 0.0).then_some(i.insert.z)),
                description: get(TAG_DESC),
                attributes: i.attribs.iter().map(|a| (a.tag.clone(), a.text.value.trim().to_string())).collect(),
            })
        }
        EntityKind::Point(p) => Some(SurveyPoint {
            handle: e.handle,
            layer: e.common.layer.clone(),
            block: String::new(),
            number: String::new(),
            at: p.p,
            elevation: (p.p.z != 0.0).then_some(p.p.z),
            description: String::new(),
            attributes: Vec::new(),
        }),
        _ => None,
    }
}

/// Every survey point in model space (or the ones in `only`), in drawing order.
pub fn survey_points(d: &cadcraft_doc::Drawing, only: Option<&[cadcraft_doc::Handle]>) -> Vec<SurveyPoint> {
    d.model.iter().filter(|e| only.is_none_or(|hs| hs.contains(&e.handle))).filter_map(|e| survey_point(e)).collect()
}

/// The next point number: one more than the largest whole number used.
pub fn next_number(d: &cadcraft_doc::Drawing) -> String {
    let max = survey_points(d, None).iter().filter_map(|p| p.number.parse::<u64>().ok()).max().unwrap_or(0);
    (max.saturating_add(1)).to_string()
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
    let height = f64_or(p, "height", PAPER_HEIGHT);
    if !(height.is_finite() && height > 0.0) {
        return Err(bad(ID, "`height` must be greater than zero"));
    }
    let labels = p.get("labels").and_then(Value::as_bool).unwrap_or(true);
    let at_elevation = p.get("atElevation").and_then(Value::as_bool).unwrap_or(false);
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
    prepare(s, height)?;
    let style = s.doc()?.header.str("TEXTSTYLE", "Standard");
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (r, e, n) in &points {
        bounds = [bounds[0].min(*e), bounds[1].min(*n), bounds[2].max(*e), bounds[3].max(*n)];
        let (number, desc, elev) = if labels { (r.number.as_str(), r.desc.as_str(), r.z) } else { ("", "", None) };
        let h = place(
            s,
            &NewPoint {
                at: Vec2::new(*e, *n),
                z: if at_elevation { r.z.unwrap_or(0.0) } else { 0.0 },
                number,
                elevation: elev,
                description: desc,
                height,
            },
            &style,
        )?;
        // Without labels the values are still kept, as invisible attributes.
        if !labels {
            set_invisible_values(s, h, r)?;
        }
    }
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

/// Labels off: the point keeps its number, elevation and description as invisible attributes.
fn set_invisible_values(s: &mut Session, h: cadcraft_doc::Handle, r: &Row) -> Result<()> {
    s.doc_mut()?.modify_entity(h, |e| {
        if let EntityKind::Insert(i) = &mut e.kind {
            for a in &mut i.attribs {
                a.text.value = match a.tag.as_str() {
                    TAG_NUMBER => r.number.clone(),
                    TAG_ELEV => r.z.map(elev_text).unwrap_or_default(),
                    _ => r.desc.clone(),
                };
                a.invisible = true;
            }
        }
    })?;
    Ok(())
}

const ADD: &str = "pointadd";

fn run_pointadd(s: &mut Session, p: &Value) -> Result<Value> {
    let at = match point_param(p, "at") {
        Some(at) => at,
        None => {
            let (Some(lat), Some(lon)) = (p.get("lat").and_then(Value::as_f64), p.get("lon").and_then(Value::as_f64)) else {
                return Err(bad(ADD, "give `at` [easting, northing], or `lat` and `lon`"));
            };
            let zone = zone_of(s.doc()?).ok_or_else(|| bad(ADD, "latitude/longitude need a Texas State Plane zone (Insert ▸ Texas State Plane)"))?;
            let lon = if lon > 0.0 { -lon } else { lon };
            let (e, n) = zone.forward(lat, lon).ok_or_else(|| bad(ADD, "latitude/longitude out of range"))?;
            Vec2::new(e, n)
        }
    };
    if !(at.x.is_finite() && at.y.is_finite()) {
        return Err(bad(ADD, "`at` must be a point"));
    }
    let height =
        p.get("height").and_then(Value::as_f64).unwrap_or_else(|| s.doc().map(|d| d.header.f64(HEIGHT_VAR, PAPER_HEIGHT)).unwrap_or(PAPER_HEIGHT));
    if !(height.is_finite() && height > 0.0) {
        return Err(bad(ADD, "`height` must be greater than zero"));
    }
    let number = match str_param(p, "number").map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => n.to_string(),
        None => {
            p.get("number").and_then(Value::as_u64).map(|n| n.to_string()).unwrap_or_else(|| s.doc().map(next_number).unwrap_or_else(|_| "1".into()))
        }
    };
    let elevation =
        p.get("elevation").and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|t| t.trim().parse().ok()))).filter(|v: &f64| v.is_finite());
    let description = str_param(p, "description").unwrap_or("").to_string();
    prepare(s, height)?;
    let style = s.doc()?.header.str("TEXTSTYLE", "Standard");
    let h = place(s, &NewPoint { at, z: 0.0, number: &number, elevation, description: &description, height }, &style)?;
    Ok(json!({ "handle": h.hex(), "number": number, "at": [at.x, at.y] }))
}

/// POINTADD at the command line: a location (picked or typed; `L` for latitude/longitude), the
/// elevation and the description, then the next point, until Enter.
#[derive(Default)]
struct PointAddM {
    stage: Stage,
    at: Option<Vec2>,
    /// Defaults carried to the next point.
    elevation: Option<f64>,
    description: String,
    added: usize,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Stage {
    #[default]
    Location,
    LatLong,
    Elevation,
    Description,
}

impl Interactive for PointAddM {
    fn name(&self) -> &'static str {
        "POINTADD"
    }
    fn prompt(&self, s: &Session) -> Prompt {
        let next = s.doc().map(next_number).unwrap_or_default();
        match self.stage {
            Stage::Location => {
                Prompt::new(format!("Point {next}: specify location (click, or type easting,northing)"), Accept::POINT).kw(&["Latlong"])
            }
            Stage::LatLong => Prompt::new(format!("Point {next}: enter latitude,longitude"), Accept::TEXT),
            Stage::Elevation => {
                let d = self.elevation.map(elev_text).unwrap_or_else(|| ".".into());
                Prompt::new("Enter elevation (. for none)", Accept { point: false, number: true, text: true, select: false, enter: true }).default(d)
            }
            Stage::Description => Prompt::new("Enter description", Accept::TEXT).default(self.description.clone()),
        }
    }
    fn input(&mut self, s: &mut Session, i: Input) -> Result<Step> {
        match (self.stage, i) {
            (_, Input::Cancel) => Ok(Step::Cancel),
            (Stage::Location, Input::Point(p)) => {
                self.at = Some(p);
                self.stage = Stage::Elevation;
                Ok(Step::Continue)
            }
            (Stage::Location, Input::Keyword(k)) if k.eq_ignore_ascii_case("latlong") || k.eq_ignore_ascii_case("l") => {
                self.stage = Stage::LatLong;
                Ok(Step::Continue)
            }
            (Stage::Location, Input::Enter) => {
                s.echo(format!("{} survey point(s) added.", self.added));
                Ok(Step::Done)
            }
            (Stage::LatLong, Input::Text(t)) => {
                let parts: Vec<&str> = t.split([',', ' ', ';', '\t']).filter(|x| !x.trim().is_empty()).collect();
                let ll = match parts.as_slice() {
                    [a, b] => coordinate(a).zip(coordinate(b)).map(|((lat, _), (lon, _))| (lat, lon)),
                    _ => None,
                };
                let zone = s.doc().ok().and_then(zone_of);
                match (ll, zone) {
                    (Some((lat, lon)), Some(z)) => match z.forward(lat, if lon > 0.0 { -lon } else { lon }) {
                        Some((e, n)) => {
                            self.at = Some(Vec2::new(e, n));
                            self.stage = Stage::Elevation;
                        }
                        None => s.echo("Latitude/longitude out of range."),
                    },
                    (_, None) => {
                        s.echo("Set a Texas State Plane zone first (Insert ▸ Texas State Plane).");
                        self.stage = Stage::Location;
                    }
                    (None, _) => s.echo("Type latitude,longitude, e.g. 29.7604,-95.3698"),
                }
                Ok(Step::Continue)
            }
            (Stage::LatLong, Input::Enter) => {
                self.stage = Stage::Location;
                Ok(Step::Continue)
            }
            (Stage::Elevation, Input::Enter) => {
                self.stage = Stage::Description;
                Ok(Step::Continue)
            }
            (Stage::Elevation, Input::Text(t)) => {
                let t = t.trim();
                if t == "." || t.is_empty() {
                    self.elevation = None;
                } else if let Ok(v) = t.parse::<f64>() {
                    self.elevation = v.is_finite().then_some(v);
                } else {
                    s.echo("Type a number, or . for no elevation.");
                    return Ok(Step::Continue);
                }
                self.stage = Stage::Description;
                Ok(Step::Continue)
            }
            (Stage::Description, Input::Enter) => self.finish(s),
            (Stage::Description, Input::Text(t)) => {
                self.description = t.trim().to_string();
                self.finish(s)
            }
            _ => Ok(Step::Continue),
        }
    }
}

impl PointAddM {
    fn finish(&mut self, s: &mut Session) -> Result<Step> {
        if let Some(at) = self.at.take() {
            let mut p = json!({ "at": [at.x, at.y], "description": self.description });
            if let Some(z) = self.elevation {
                p["elevation"] = json!(z);
            }
            let r = run_pointadd(s, &p)?;
            self.added += 1;
            s.echo(format!("Point {} added.", r["number"].as_str().unwrap_or("")));
        }
        self.stage = Stage::Location;
        Ok(Step::Continue)
    }
}

/// A CSV field: quoted when it holds a comma, a quote or a line break.
fn csv(f: &str) -> String {
    if f.contains([',', '"', '\n', '\r']) { format!("\"{}\"", f.replace('"', "\"\"")) } else { f.to_string() }
}

fn run_pointscale(s: &mut Session, p: &Value) -> Result<Value> {
    let n = p
        .get("scale")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0 && *n <= 1e6)
        .ok_or_else(|| bad("pointscale", "`scale` must be a number (1\" = N')"))?;
    let name = format!("1:{}", if n.fract() == 0.0 { format!("{n:.0}") } else { format!("{n}") });
    let d = s.doc_mut()?;
    let sc = match d.scales.iter().find(|x| x.is_valid() && (x.factor() - n).abs() < 1e-9) {
        Some(x) => x.clone(),
        None => {
            let x = cadcraft_doc::AnnoScale::new(&name, 1.0, n);
            d.scales.push(x.clone());
            x
        }
    };
    d.header.set_str("CANNOSCALE", &sc.name);
    // Survey points and line labels made before this scale was in the list support it too.
    let hs: Vec<cadcraft_doc::Handle> = d
        .model
        .iter()
        .filter(|e| matches!(&e.kind, EntityKind::Insert(i) if is_survey_insert(i) || super::linelabel::is_label(i)))
        .filter(|e| !e.common.anno_scales.iter().any(|x| x.name == sc.name))
        .map(|e| e.handle)
        .collect();
    for h in hs {
        let add = sc.clone();
        d.modify_entity(h, |e| e.common.anno_scales.push(add))?;
    }
    Ok(json!({ "name": sc.name }))
}

/// Blocks a point can be drawn with: the markers first, then the drawing's other named blocks
/// (no anonymous, layout or xref-dependent ones).
pub fn point_blocks(d: &cadcraft_doc::Drawing) -> Vec<String> {
    let mut out: Vec<String> = MARKERS.iter().map(|(n, _)| n.to_string()).filter(|n| d.block(n).is_some()).collect();
    for name in d.blocks.keys() {
        if name.starts_with('*') || name.contains('|') || out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
            continue;
        }
        out.push(name.clone());
    }
    out
}

fn run_pointlist(s: &mut Session, _p: &Value) -> Result<Value> {
    let d = s.doc()?;
    let zone = zone_of(d);
    let pts: Vec<Value> = survey_points(d, None)
        .iter()
        .map(|p| {
            let mut v = json!({
                "handle": p.handle.hex(), "number": p.number, "northing": p.at.y, "easting": p.at.x, "elevation": p.elevation,
                "description": p.description, "layer": p.layer, "block": p.block,
            });
            if let Some((lat, lon)) = zone.and_then(|z| z.inverse(p.at.x, p.at.y)) {
                v["lat"] = json!(lat);
                v["lon"] = json!(lon);
            }
            v
        })
        .collect();
    Ok(json!({ "points": pts, "blocks": point_blocks(d), "markers": MARKERS }))
}

const EDIT: &str = "pointedit";

fn run_pointedit(s: &mut Session, p: &Value) -> Result<Value> {
    let hs: Vec<cadcraft_doc::Handle> = p
        .get("handles")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter().filter_map(|v| v.as_str().and_then(cadcraft_doc::Handle::parse_hex).or_else(|| v.as_u64().map(cadcraft_doc::Handle))).collect()
        })
        .unwrap_or_default();
    if hs.is_empty() {
        return Err(bad(EDIT, "`handles` (the points) is required"));
    }
    let block = str_param(p, "block").map(str::trim).filter(|b| !b.is_empty()).map(str::to_string);
    let layer = str_param(p, "layer").map(str::trim).filter(|l| !l.is_empty()).map(str::to_string);
    let number = str_param(p, "number").map(|n| n.trim().to_string());
    let description = str_param(p, "description").map(|n| n.trim().to_string());
    let elevation: Option<String> = match p.get("elevation") {
        None | Some(Value::Null) => None,
        Some(v) => Some(match v.as_f64() {
            Some(z) if z.is_finite() => elev_text(z),
            _ => match v.as_str().map(str::trim) {
                Some("") => String::new(),
                Some(t) => {
                    elev_text(t.parse::<f64>().ok().filter(|z| z.is_finite()).ok_or_else(|| bad(EDIT, format!("\"{t}\" is not an elevation")))?)
                }
                None => return Err(bad(EDIT, "`elevation` must be a number or \"\"")),
            },
        }),
    };
    let d = s.doc_mut()?;
    if let Some(b) = &block
        && d.block(b).is_none()
    {
        return Err(bad(EDIT, format!("there is no block {b}")));
    }
    if let Some(l) = &layer
        && d.layer(l).is_none()
    {
        d.layers.push(Layer::new(l));
    }
    let mut changed = 0;
    for h in hs {
        let is_point = d.entity(h).is_some_and(|e| matches!(&e.kind, EntityKind::Insert(i) if is_survey_insert(i)));
        if !is_point {
            continue;
        }
        d.modify_entity(h, |e| {
            if let Some(l) = &layer {
                e.common.layer = l.clone();
            }
            if let EntityKind::Insert(i) = &mut e.kind {
                if let Some(b) = &block {
                    i.block = b.clone();
                }
                for a in &mut i.attribs {
                    let new = match a.tag.to_ascii_uppercase().as_str() {
                        TAG_NUMBER => number.clone(),
                        TAG_ELEV => elevation.clone(),
                        TAG_DESC => description.clone(),
                        _ => None,
                    };
                    if let Some(v) = new {
                        a.text.value = v;
                    }
                }
            }
        })?;
        changed += 1;
    }
    Ok(json!({ "changed": changed }))
}

const EXPORT: &str = "pointexport";

fn run_pointexport(s: &mut Session, p: &Value) -> Result<Value> {
    let latlong = match str_param(p, "format").map(str::to_ascii_lowercase).as_deref() {
        None | Some("pnezd") | Some("") => false,
        Some("pllezd" | "plled" | "latlong") => true,
        Some(other) => return Err(bad(EXPORT, format!("unknown format {other}: pnezd or pllezd"))),
    };
    let only: Option<Vec<cadcraft_doc::Handle>> = p.get("handles").and_then(Value::as_array).map(|a| {
        a.iter().filter_map(|v| v.as_str().and_then(cadcraft_doc::Handle::parse_hex).or_else(|| v.as_u64().map(cadcraft_doc::Handle))).collect()
    });
    let d = s.doc()?;
    let zone = zone_of(d);
    if latlong && zone.is_none() {
        return Err(bad(EXPORT, "latitude/longitude need a Texas State Plane zone (Insert ▸ Texas State Plane)"));
    }
    let pts = survey_points(d, only.as_deref());
    if pts.is_empty() {
        return Err(bad(EXPORT, "no survey points to export"));
    }
    let mut out = String::new();
    if p.get("header").and_then(Value::as_bool).unwrap_or(true) {
        out += if latlong { "Point,Latitude,Longitude,Elevation,Description\r\n" } else { "Point,Northing,Easting,Elevation,Description\r\n" };
    }
    let mut auto = 0u64;
    for pt in &pts {
        let number = if pt.number.is_empty() {
            auto += 1;
            format!("P{auto}")
        } else {
            pt.number.clone()
        };
        let elev = pt.elevation.map(elev_text).unwrap_or_default();
        let (a, b) = match (latlong, zone) {
            (true, Some(z)) => match z.inverse(pt.at.x, pt.at.y) {
                Some((lat, lon)) => (format!("{lat:.8}"), format!("{lon:.8}")),
                None => continue,
            },
            _ => (format!("{:.4}", pt.at.y), format!("{:.4}", pt.at.x)),
        };
        out += &format!("{},{a},{b},{elev},{}\r\n", csv(&number), csv(&pt.description));
    }
    let name =
        str_param(p, "name").map(str::to_string).unwrap_or_else(|| if latlong { "points-latlong.csv".into() } else { "points-pnezd.csv".into() });
    if let Some(path) = str_param(p, "path").map(str::trim).filter(|x| !x.is_empty()) {
        #[cfg(not(target_arch = "wasm32"))]
        std::fs::write(path, out.as_bytes()).map_err(|e| bad(EXPORT, format!("{path}: {e}")))?;
        #[cfg(target_arch = "wasm32")]
        let _ = path;
    } else if let Some(deliver) = super::file::deliver() {
        deliver(&name, "text/csv", out.as_bytes()).map_err(|e| bad(EXPORT, e))?;
    }
    Ok(json!({ "text": out, "count": pts.len(), "name": name }))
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
