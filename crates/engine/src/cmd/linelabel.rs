//! LINELABEL: survey labels on lines, arcs and polyline segments, annotative so they keep their
//! plotted size at any drawing scale (like the survey points).
//!
//! A line (or straight polyline segment) gets its grid bearing above and its distance below, at its
//! midpoint and turned to read along it. An arc (or arc segment) gets its radius and arc length
//! above, and its delta angle, chord bearing and chord length below. Each label is a reference to
//! the annotative block `SEG_LABEL` on layer `LINE-LABEL`, with attributes `L1` (above), `L2`
//! (below) and an invisible `SRC` naming the object and segment it labels, so `linelabel.update`
//! can move and rewrite the labels after the linework is edited (and remove the ones whose object
//! is gone). Bearings are measured from grid north (the drawing's +Y), in the direction the object
//! was drawn.

use std::f64::consts::{PI, TAU};
use std::sync::Arc;

use cadcraft_doc::{Attrib, Block, Common, Drawing, Entity, EntityKind, HAlign, Handle, Insert, Text, VAlign};
use cadcraft_geom::{Vec2, Vec3};
use serde_json::{Value, json};

use super::points::{PAPER_HEIGHT, all_scales, ensure_layer};
use super::{CommandSpec, bad};
use crate::{Result, Session};

const ID: &str = "linelabel";
pub const BLOCK: &str = "SEG_LABEL";
pub const LAYER: &str = "LINE-LABEL";
const LAYER_ACI: i16 = 30;
const TAG_ABOVE: &str = "L1";
const TAG_BELOW: &str = "L2";
const TAG_SRC: &str = "SRC";
/// Gap between the linework and the label text, on paper (inches).
const GAP: f64 = 0.03;
/// Most objects labelled in one call.
const MAX_OBJECTS: usize = 20_000;
/// Most segments labelled on one polyline.
const MAX_SEGMENTS: usize = 5_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(ID, "Label Lines and Arcs", run_linelabel).alias(&["labellines", "brgdist", "seglabel"]).params(
            "{handles?: [hex] (lines, arcs, polylines; default the selection), decimals?: distance decimals (default 2)} → {labels, objects, skipped}: \
             bearing/distance on lines and segments, radius/length/delta/chord on arcs; annotative (drawing scale); a new label replaces the old one",
        ),
        CommandSpec::new("linelabel.update", "Update Line Labels", run_update)
            .params("{decimals?} → {updated, removed}: moves and rewrites every line label after its object changed; removes labels whose object is gone"),
    ]
}

/// Whether `i` is a line label.
pub fn is_label(i: &Insert) -> bool {
    i.block.eq_ignore_ascii_case(BLOCK)
}

/// A piece of linework to label.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Line { a: Vec2, b: Vec2 },
    /// From `a` to `b` around `center`, `ccw` or clockwise, sweeping `delta` radians (0 < delta < 2π).
    Arc { a: Vec2, b: Vec2, center: Vec2, radius: f64, delta: f64, ccw: bool },
}

impl Seg {
    /// The label's anchor (the middle of the segment) and the direction it reads along.
    fn anchor(&self) -> (Vec2, f64) {
        match *self {
            Seg::Line { a, b } => ((a + b) * 0.5, (b.y - a.y).atan2(b.x - a.x)),
            Seg::Arc { a, b, center, radius, delta, ccw } => {
                let start = (a.y - center.y).atan2(a.x - center.x);
                let mid = if ccw { start + delta / 2.0 } else { start - delta / 2.0 };
                (center + Vec2::new(mid.cos(), mid.sin()) * radius, (b.y - a.y).atan2(b.x - a.x))
            }
        }
    }
}

/// The segments of `e`, in order (polylines: one per segment, arcs from their bulges).
pub fn segments(e: &Entity) -> Vec<Seg> {
    match &e.kind {
        EntityKind::Line(l) => {
            let (a, b) = (l.a.xy(), l.b.xy());
            if (b - a).len() > 1e-9 { vec![Seg::Line { a, b }] } else { vec![] }
        }
        EntityKind::Arc(c) => {
            let delta = (c.end - c.start).rem_euclid(TAU);
            let delta = if delta < 1e-12 { TAU } else { delta };
            if !(c.radius.is_finite() && c.radius > 0.0) || delta >= TAU - 1e-9 {
                return vec![];
            }
            let at = |t: f64| c.center.xy() + Vec2::new(t.cos(), t.sin()) * c.radius;
            vec![Seg::Arc { a: at(c.start), b: at(c.end), center: c.center.xy(), radius: c.radius, delta, ccw: true }]
        }
        EntityKind::LwPolyline(p) => {
            let n = p.vertices.len();
            let count = if p.closed { n } else { n.saturating_sub(1) };
            (0..count.min(MAX_SEGMENTS))
                .filter_map(|i| {
                    let v = p.vertices.get(i)?;
                    let w = p.vertices.get((i + 1) % n)?;
                    bulge_seg(v.p, w.p, v.bulge)
                })
                .collect()
        }
        _ => vec![],
    }
}

/// The segment from `a` to `b` with bulge `bulge` (tan of a quarter of the swept angle,
/// positive counter-clockwise).
fn bulge_seg(a: Vec2, b: Vec2, bulge: f64) -> Option<Seg> {
    let c = (b - a).len();
    if c <= 1e-9 || !bulge.is_finite() {
        return None;
    }
    if bulge.abs() < 1e-9 {
        return Some(Seg::Line { a, b });
    }
    let delta = 4.0 * bulge.abs().atan();
    let radius = c / (2.0 * (delta / 2.0).sin());
    // The centre is off the chord's middle, to the left for a counter-clockwise arc.
    let d = (b - a) * (1.0 / c);
    let left = Vec2::new(-d.y, d.x);
    let h = radius * (delta / 2.0).cos();
    // (cos of half a sweep over 180° is negative: the centre is then on the other side.)
    let side = if bulge > 0.0 { 1.0 } else { -1.0 };
    let center = (a + b) * 0.5 + left * (h * side);
    Some(Seg::Arc { a, b, center, radius, delta, ccw: bulge > 0.0 })
}

/// A grid bearing from `a` to `b`: `N 45°12'34" E`.
pub fn bearing(a: Vec2, b: Vec2) -> String {
    let az = (b.x - a.x).atan2(b.y - a.y).to_degrees().rem_euclid(360.0);
    let (ns, ang, ew) = if az <= 90.0 {
        ('N', az, 'E')
    } else if az <= 180.0 {
        ('S', 180.0 - az, 'E')
    } else if az <= 270.0 {
        ('S', az - 180.0, 'W')
    } else {
        ('N', 360.0 - az, 'W')
    };
    format!("{ns} {} {ew}", dms(ang))
}

/// Degrees as `45°12'34"` (whole seconds, carried).
pub fn dms(deg: f64) -> String {
    let total = (deg.abs() * 3600.0).round() as u64;
    let (d, m, s) = (total / 3600, (total / 60) % 60, total % 60);
    format!("{d}°{m:02}'{s:02}\"")
}

fn feet(v: f64, decimals: usize) -> String {
    format!("{v:.decimals$}'")
}

/// The two label lines for `seg`: above and below.
pub fn label_text(seg: &Seg, decimals: usize) -> (String, String) {
    match *seg {
        Seg::Line { a, b } => (bearing(a, b), feet((b - a).len(), decimals)),
        Seg::Arc { a, b, radius, delta, .. } => (
            format!("R={} L={}", feet(radius, decimals), feet(radius * delta, decimals)),
            format!("Δ={} CB={} C={}", dms(delta.to_degrees()), bearing(a, b), feet((b - a).len(), decimals)),
        ),
    }
}

/// The label block (attribute definitions only; annotative, sized on paper).
fn prepare(s: &mut Session) -> Result<String> {
    ensure_layer(s, LAYER, LAYER_ACI)?;
    let style = s.doc()?.header.str("TEXTSTYLE", "Standard");
    let d = s.doc_mut()?;
    if d.block(BLOCK).is_none() {
        let mut b = Block::new(BLOCK);
        b.annotative = true;
        b.description = "Line/arc label (annotative): bearing and distance, or curve data".into();
        for (tag, y, valign, invisible, prompt) in [
            (TAG_ABOVE, GAP, VAlign::Bottom, false, "Above the line"),
            (TAG_BELOW, -GAP, VAlign::Top, false, "Below the line"),
            (TAG_SRC, 0.0, VAlign::Middle, true, "Labelled object"),
        ] {
            let handle = d.new_handle();
            let at = Vec3::new(0.0, y, 0.0);
            b.entities.push(Entity {
                handle,
                common: Common::default(),
                kind: EntityKind::AttDef(attrib(tag, text(at, 0.0, "", &style, valign), invisible, prompt)),
            });
        }
        d.blocks.insert(BLOCK.into(), Arc::new(b));
    }
    Ok(style)
}

fn text(at: Vec3, rotation: f64, value: &str, style: &str, valign: VAlign) -> Text {
    Text {
        insert: at,
        align_pt: Some(at),
        height: PAPER_HEIGHT,
        value: value.into(),
        rotation,
        width_factor: 1.0,
        oblique: 0.0,
        style: style.into(),
        halign: HAlign::Center,
        valign,
    }
}

fn attrib(tag: &str, text: Text, invisible: bool, prompt: &str) -> Attrib {
    Attrib {
        tag: tag.into(),
        text,
        invisible,
        constant: false,
        prompt: prompt.into(),
        props: cadcraft_doc::AttribProps { layer: Some(LAYER.into()), ..Default::default() },
        multiline: None,
        modes: Default::default(),
    }
}

/// The label reference for segment `index` of object `src`: at the segment's middle, turned to
/// read left to right (or bottom to top).
fn label_insert(seg: &Seg, src: Handle, index: usize, decimals: usize, style: &str) -> Insert {
    let (at, mut angle) = seg.anchor();
    if angle > PI / 2.0 + 1e-9 || angle <= -PI / 2.0 + 1e-9 {
        angle += PI;
    }
    let angle = angle.rem_euclid(TAU);
    let (sin, cos) = angle.sin_cos();
    let place = |dy: f64| (at + Vec2::new(-sin * dy, cos * dy)).to3(0.0);
    let (above, below) = label_text(seg, decimals);
    let attribs = vec![
        attrib(TAG_ABOVE, text(place(GAP), angle, &above, style, VAlign::Bottom), false, ""),
        attrib(TAG_BELOW, text(place(-GAP), angle, &below, style, VAlign::Top), false, ""),
        attrib(TAG_SRC, text(place(0.0), angle, &format!("{}:{index}", src.hex()), style, VAlign::Middle), true, ""),
    ];
    Insert { block: BLOCK.into(), insert: at.to3(0.0), rotation: angle, attribs, ..Insert::default() }
}

/// The object and segment a label names.
fn source_of(i: &Insert) -> Option<(Handle, usize)> {
    let v = i.attribs.iter().find(|a| a.tag.eq_ignore_ascii_case(TAG_SRC))?.text.value.trim().to_string();
    let (h, n) = v.split_once(':')?;
    Some((Handle::parse_hex(h)?, n.parse().ok()?))
}

fn decimals(p: &Value) -> usize {
    p.get("decimals").and_then(Value::as_u64).map_or(2, |d| d.min(6) as usize)
}

fn labels_of(d: &Drawing, src: &[Handle]) -> Vec<Handle> {
    d.model
        .iter()
        .filter(|e| matches!(&e.kind, EntityKind::Insert(i) if is_label(i) && source_of(i).is_some_and(|(h, _)| src.contains(&h))))
        .map(|e| e.handle)
        .collect()
}

fn run_linelabel(s: &mut Session, p: &Value) -> Result<Value> {
    let handles: Vec<Handle> = match p.get("handles").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| v.as_str().and_then(Handle::parse_hex)).collect(),
        None => s.selection(),
    };
    if handles.is_empty() {
        return Err(bad(ID, "select the lines, arcs or polylines to label first"));
    }
    let dec = decimals(p);
    let mut todo: Vec<(Handle, Vec<Seg>)> = Vec::new();
    let mut skipped = 0;
    {
        let d = s.doc()?;
        for h in handles.iter().take(MAX_OBJECTS) {
            let segs = d.entity(*h).map(|e| segments(e)).unwrap_or_default();
            if segs.is_empty() {
                skipped += 1;
            } else {
                todo.push((*h, segs));
            }
        }
    }
    if todo.is_empty() {
        return Err(bad(ID, "nothing to label: choose lines, arcs or polylines"));
    }
    let style = prepare(s)?;
    // A new label replaces the object's old ones.
    let old = labels_of(s.doc()?, &todo.iter().map(|t| t.0).collect::<Vec<_>>());
    for h in old {
        s.doc_mut()?.remove_entity(h);
    }
    let scales = all_scales(s.doc()?);
    let saved = s.doc()?.header.str("CLAYER", "0");
    s.doc_mut()?.header.set_str("CLAYER", LAYER);
    let mut n = 0;
    let mut result = Ok(());
    'outer: for (src, segs) in &todo {
        for (i, seg) in segs.iter().enumerate() {
            match s.add_entity(EntityKind::Insert(label_insert(seg, *src, i, dec, &style))) {
                Ok(h) => {
                    let sc = scales.clone();
                    if let Err(e) = s.doc_mut().and_then(|d| d.modify_entity(h, |e| e.common.anno_scales = sc).map_err(Into::into)) {
                        result = Err(e);
                        break 'outer;
                    }
                    n += 1;
                }
                Err(e) => {
                    result = Err(e);
                    break 'outer;
                }
            }
        }
    }
    s.doc_mut()?.header.set_str("CLAYER", &saved);
    result?;
    Ok(json!({ "labels": n, "objects": todo.len(), "skipped": skipped }))
}

fn run_update(s: &mut Session, p: &Value) -> Result<Value> {
    let dec = decimals(p);
    let style = s.doc()?.header.str("TEXTSTYLE", "Standard");
    let mut changes: Vec<(Handle, Option<Insert>)> = Vec::new();
    {
        let d = s.doc()?;
        for e in d.model.iter() {
            let EntityKind::Insert(i) = &e.kind else { continue };
            if !is_label(i) {
                continue;
            }
            let seg = source_of(i).and_then(|(h, n)| d.entity(h).and_then(|src| segments(src).get(n).copied()).map(|seg| (h, n, seg)));
            match seg {
                Some((h, n, seg)) => {
                    let style = i.attribs.first().map_or(style.as_str(), |a| a.text.style.as_str());
                    let new = label_insert(&seg, h, n, dec, style);
                    if new.insert != i.insert || new.rotation != i.rotation || new.attribs.iter().zip(&i.attribs).any(|(x, y)| x.text.value != y.text.value) {
                        changes.push((e.handle, Some(new)));
                    }
                }
                None => changes.push((e.handle, None)),
            }
        }
    }
    let (mut updated, mut removed) = (0, 0);
    let d = s.doc_mut()?;
    for (h, new) in changes {
        match new {
            Some(new) => {
                d.modify_entity(h, |e| {
                    if let EntityKind::Insert(i) = &mut e.kind {
                        // Keep the layers and props the user gave the label's text.
                        let props: Vec<_> = i.attribs.iter().map(|a| (a.tag.clone(), a.props.clone(), a.text.height)).collect();
                        let mut new = new;
                        for a in &mut new.attribs {
                            if let Some((_, pr, ht)) = props.iter().find(|(t, _, _)| t.eq_ignore_ascii_case(&a.tag)) {
                                a.props = pr.clone();
                                a.text.height = *ht;
                            }
                        }
                        i.insert = new.insert;
                        i.rotation = new.rotation;
                        i.attribs = new.attribs;
                    }
                })?;
                updated += 1;
            }
            None => {
                d.remove_entity(h);
                removed += 1;
            }
        }
    }
    Ok(json!({ "updated": updated, "removed": removed }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearings_by_quadrant() {
        let o = Vec2::new(0.0, 0.0);
        assert_eq!(bearing(o, Vec2::new(1.0, 1.0)), "N 45°00'00\" E");
        assert_eq!(bearing(o, Vec2::new(1.0, -1.0)), "S 45°00'00\" E");
        assert_eq!(bearing(o, Vec2::new(-1.0, -1.0)), "S 45°00'00\" W");
        assert_eq!(bearing(o, Vec2::new(-1.0, 1.0)), "N 45°00'00\" W");
        assert_eq!(bearing(o, Vec2::new(0.0, 5.0)), "N 0°00'00\" E");
        assert_eq!(dms(10.999_999), "11°00'00\"");
        assert_eq!(dms(12.0 + 34.0 / 60.0 + 56.0 / 3600.0), "12°34'56\"");
    }

    #[test]
    fn bulge_arcs_match_their_geometry() {
        // A quarter circle of radius 10, counter-clockwise from (10,0) to (0,10) about the origin.
        let b = (PI / 2.0 / 4.0).tan();
        let Some(Seg::Arc { center, radius, delta, .. }) = bulge_seg(Vec2::new(10.0, 0.0), Vec2::new(0.0, 10.0), b) else { panic!("arc") };
        assert!((center - Vec2::new(0.0, 0.0)).len() < 1e-9 && (radius - 10.0).abs() < 1e-9 && (delta - PI / 2.0).abs() < 1e-12);
        // Clockwise the other way round: centre at (10,10).
        let Some(Seg::Arc { center, .. }) = bulge_seg(Vec2::new(10.0, 0.0), Vec2::new(0.0, 10.0), -b) else { panic!("arc") };
        assert!((center - Vec2::new(10.0, 10.0)).len() < 1e-9);
        // Over 180°: a 270° sweep, radius 10 about the origin, from (10,0) ccw to (0,-10).
        let b = (1.5 * PI / 4.0).tan();
        let Some(Seg::Arc { center, radius, .. }) = bulge_seg(Vec2::new(10.0, 0.0), Vec2::new(0.0, -10.0), b) else { panic!("arc") };
        assert!((center - Vec2::new(0.0, 0.0)).len() < 1e-9 && (radius - 10.0).abs() < 1e-9, "{center:?} {radius}");
    }

    #[test]
    fn curve_text() {
        let seg = Seg::Arc { a: Vec2::new(10.0, 0.0), b: Vec2::new(0.0, 10.0), center: Vec2::new(0.0, 0.0), radius: 10.0, delta: PI / 2.0, ccw: true };
        let (a, b) = label_text(&seg, 2);
        assert_eq!(a, "R=10.00' L=15.71'");
        assert_eq!(b, "Δ=90°00'00\" CB=N 45°00'00\" W C=14.14'");
    }
}
