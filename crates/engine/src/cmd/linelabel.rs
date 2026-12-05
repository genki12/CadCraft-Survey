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

use cadcraft_doc::{Attrib, Block, Common, Entity, EntityKind, HAlign, Handle, Insert, Text, VAlign};
use cadcraft_geom::{Vec2, Vec3};
use serde_json::{Value, json};

use super::curves::pick_at;
use super::points::{PAPER_HEIGHT, all_scales, ensure_layer};
use super::{CommandSpec, bad};
use crate::prompt::{Accept, Input, Interactive, Prompt, Step};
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
/// Session-only header variables: the text style and plotted height chosen for labels (LABELSTYLE).
pub const STYLE_VAR: &str = "CADCRAFT_LBLSTYLE";
pub const HEIGHT_VAR: &str = "CADCRAFT_LBLHEIGHT";
/// Most objects labelled in one call.
const MAX_OBJECTS: usize = 20_000;
/// Most segments labelled on one polyline.
const MAX_SEGMENTS: usize = 5_000;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new(ID, "Label Lines and Arcs", run_linelabel).alias(&["labellines", "brgdist", "seglabel"]).params(
            "{handles?: [hex] (lines, arcs, polylines; default the selection), decimals?: distance decimals (default 2)} → {labels, objects, skipped}: \
             bearing/distance on lines and segments, radius/length/delta/chord on arcs; annotative (drawing scale); a new label replaces the old one; \
             interactive: labels the selection, then each line, arc or polyline segment as it is picked, until Enter",
        )
        .interactive(|_| Ok(Box::new(LabelM::default()))),
        CommandSpec::new("labelstyle", "Label Font and Height", run_labelstyle).params(
            "{handles?: [hex] (line labels and survey points; default the selection), font?: font file or name (a text style for it is made or reused), \
             style?: text style name, height?: plotted text height in inches} → {changed, style}: the font and size of the labels' text; \
             new labels use them too",
        ),
        CommandSpec::new("textfont", "Text Font", run_textfont).alias(&["font"]).params(
            "{handles?: [hex] (text, mtext, attribute definitions, line labels, survey points; default the selection), font: font file or name} \
             → {changed, style}: draws the text in that font (a text style for it is made or reused); with no handles and nothing selected it \
             makes that style current, so new text uses the font",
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
    Line {
        a: Vec2,
        b: Vec2,
    },
    /// From `a` to `b` around `center`, `ccw` or clockwise, sweeping `delta` radians (0 < delta < 2π).
    Arc {
        a: Vec2,
        b: Vec2,
        center: Vec2,
        radius: f64,
        delta: f64,
        ccw: bool,
    },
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
    let style = label_style(s.doc()?);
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

/// The text style new labels use: the one chosen with LABELSTYLE, else the current one.
fn label_style(d: &cadcraft_doc::Drawing) -> String {
    let chosen = d.header.str(STYLE_VAR, "");
    if !chosen.is_empty() && d.text_styles.iter().any(|t| t.name.eq_ignore_ascii_case(&chosen)) {
        chosen
    } else {
        d.header.str("TEXTSTYLE", "Standard")
    }
}

/// The plotted height new labels use (inches).
fn label_height(d: &cadcraft_doc::Drawing) -> f64 {
    let h = d.header.f64(HEIGHT_VAR, PAPER_HEIGHT);
    if h.is_finite() && h > 0.0 { h } else { PAPER_HEIGHT }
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
        backwards: false,
        upside_down: false,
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
fn label_insert(seg: &Seg, src: Handle, index: usize, decimals: usize, style: &str, height: f64) -> Insert {
    let (at, mut angle) = seg.anchor();
    if angle > PI / 2.0 + 1e-9 || angle <= -PI / 2.0 + 1e-9 {
        angle += PI;
    }
    let angle = angle.rem_euclid(TAU);
    let (sin, cos) = angle.sin_cos();
    let place = |dy: f64| (at + Vec2::new(-sin * dy, cos * dy)).to3(0.0);
    let (above, below) = label_text(seg, decimals);
    let text = |at, angle, value: &str, style, valign| Text { height, ..text(at, angle, value, style, valign) };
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

/// Label segments `items` (index, segment) of `src`, replacing the labels those segments had
/// (or every label of `src` when `whole`). Returns the number of labels added.
fn add_labels(s: &mut Session, src: Handle, items: &[(usize, Seg)], whole: bool, dec: usize) -> Result<usize> {
    let style = prepare(s)?;
    let old: Vec<Handle> = s
        .doc()?
        .model
        .iter()
        .filter(|e| {
            matches!(&e.kind, EntityKind::Insert(i) if is_label(i)
                && source_of(i).is_some_and(|(h, n)| h == src && (whole || items.iter().any(|(k, _)| *k == n))))
        })
        .map(|e| e.handle)
        .collect();
    for h in old {
        s.doc_mut()?.remove_entity(h);
    }
    let scales = all_scales(s.doc()?);
    let height = label_height(s.doc()?);
    let saved = s.doc()?.header.str("CLAYER", "0");
    s.doc_mut()?.header.set_str("CLAYER", LAYER);
    let mut n = 0;
    let mut result = Ok(());
    for (i, seg) in items {
        let added = s.add_entity(EntityKind::Insert(label_insert(seg, src, *i, dec, &style, height))).and_then(|h| {
            let sc = scales.clone();
            s.doc_mut()?.modify_entity(h, |e| e.common.anno_scales = sc).map_err(Into::into)
        });
        if let Err(e) = added {
            result = Err(e);
            break;
        }
        n += 1;
    }
    s.doc_mut()?.header.set_str("CLAYER", &saved);
    result.map(|()| n)
}

/// The segment of `segs` nearest `p`.
fn nearest_segment(segs: &[Seg], p: Vec2) -> usize {
    let dist = |seg: &Seg| match *seg {
        Seg::Line { a, b } => {
            let d = b - a;
            let t = ((p - a).dot(d) / d.dot(d).max(1e-300)).clamp(0.0, 1.0);
            (a + d * t - p).len()
        }
        Seg::Arc { a, b, center, radius, delta, ccw } => {
            let start = (a.y - center.y).atan2(a.x - center.x);
            let at = (p.y - center.y).atan2(p.x - center.x);
            let along = if ccw { (at - start).rem_euclid(TAU) } else { (start - at).rem_euclid(TAU) };
            if along <= delta { ((p - center).len() - radius).abs() } else { (p - a).len().min((p - b).len()) }
        }
    };
    segs.iter().enumerate().min_by(|x, y| dist(x.1).total_cmp(&dist(y.1))).map_or(0, |(i, _)| i)
}

pub(crate) fn run_linelabel(s: &mut Session, p: &Value) -> Result<Value> {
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
    let mut n = 0;
    for (src, segs) in &todo {
        let items: Vec<(usize, Seg)> = segs.iter().copied().enumerate().collect();
        n += add_labels(s, *src, &items, true, dec)?;
    }
    Ok(json!({ "labels": n, "objects": todo.len(), "skipped": skipped }))
}

/// LINELABEL typed or from the toolbar: the objects already selected are labelled at once, then
/// each line, arc or polyline segment as it is picked (Whole: every segment of a picked polyline),
/// until Enter.
#[derive(Default)]
struct LabelM {
    whole: bool,
    added: usize,
}

impl Interactive for LabelM {
    fn name(&self) -> &'static str {
        "LINELABEL"
    }
    fn begin(&mut self, s: &mut Session) -> Result<Step> {
        if s.doc().is_ok_and(|d| d.current_anno_scale().factor() <= 1.0) {
            s.echo("The drawing scale is 1:1, so labels draw at their plotted size (tiny in feet). Choose a drawing scale such as 1:40 (1\" = 40') in the status bar.");
        }
        let sel = s.selection();
        if !sel.is_empty()
            && let Ok(v) = run_linelabel(s, &json!({ "handles": sel.iter().map(|h| h.hex()).collect::<Vec<_>>() }))
        {
            self.added += v.get("labels").and_then(Value::as_u64).unwrap_or(0) as usize;
            s.echo(format!("Labelled the {} selected object(s).", v.get("objects").and_then(Value::as_u64).unwrap_or(0)));
        }
        Ok(Step::Continue)
    }
    fn prompt(&self, _s: &Session) -> Prompt {
        let msg = if self.whole { "Select line, arc or polyline to label (whole polyline)" } else { "Select line, arc or polyline segment to label" };
        Prompt::new(msg, Accept::POINT).kw(&[if self.whole { "Segment" } else { "Whole" }])
    }
    fn input(&mut self, s: &mut Session, i: Input) -> Result<Step> {
        match i {
            Input::Point(p) => {
                let picked = pick_at(s, p).and_then(|h| s.doc().ok()?.entity(h).map(|e| (h, segments(e))));
                match picked {
                    Some((h, segs)) if !segs.is_empty() => {
                        let items: Vec<(usize, Seg)> = if self.whole || segs.len() == 1 {
                            segs.iter().copied().enumerate().collect()
                        } else {
                            let k = nearest_segment(&segs, p);
                            vec![(k, segs[k])]
                        };
                        let n = add_labels(s, h, &items, self.whole, 2)?;
                        self.added += n;
                        if let [(_, seg)] = items.as_slice() {
                            let (a, b) = label_text(seg, 2);
                            s.echo(format!("{a}  {b}"));
                        } else {
                            s.echo(format!("Labelled {n} segment(s)."));
                        }
                    }
                    Some(_) => s.echo("That is not a line, arc or polyline."),
                    None => s.echo("Nothing there: pick on a line, arc or polyline."),
                }
                Ok(Step::Continue)
            }
            Input::Keyword(k) => {
                let k = k.to_ascii_lowercase();
                if "whole".starts_with(&k) {
                    self.whole = true;
                } else if "segment".starts_with(&k) {
                    self.whole = false;
                }
                Ok(Step::Continue)
            }
            // Esc ends like Enter: the labels placed so far stay.
            Input::Enter | Input::Cancel => {
                s.echo(format!("{} label(s) added.", self.added));
                Ok(Step::Done)
            }
            _ => Ok(Step::Continue),
        }
    }
}

fn run_update(s: &mut Session, p: &Value) -> Result<Value> {
    let dec = p.get("decimals").is_some().then(|| decimals(p));
    let (updated, removed) = refresh(s.doc_mut()?, dec, |_| true);
    Ok(json!({ "updated": updated, "removed": removed }))
}

/// The decimals a label was made with: the digits after the point of the first number in its
/// text (bearings have none), 2 when there is none.
fn decimals_of(i: &Insert) -> usize {
    i.attribs
        .iter()
        .filter(|a| !a.tag.eq_ignore_ascii_case(TAG_SRC))
        .find_map(|a| {
            let v = &a.text.value;
            let dot = v.char_indices().find(|&(k, c)| c == '.' && v[..k].ends_with(|c: char| c.is_ascii_digit()))?.0;
            Some(v[dot + 1..].chars().take_while(char::is_ascii_digit).count())
        })
        .unwrap_or(2)
}

/// Bring the labels whose object `follow(handle)` says to check up to date: re-place and rewrite
/// them on their segment, or remove them when the object (or the segment) is gone. `dec` forces
/// the decimals; otherwise each label keeps its own. Returns (updated, removed).
fn refresh(d: &mut cadcraft_doc::Drawing, dec: Option<usize>, follow: impl Fn(Handle) -> bool) -> (usize, usize) {
    let style = d.header.str("TEXTSTYLE", "Standard");
    let mut changes: Vec<(Handle, Option<Insert>)> = Vec::new();
    for e in d.model.iter() {
        let EntityKind::Insert(i) = &e.kind else { continue };
        let Some((h, n)) = source_of(i).filter(|(h, _)| is_label(i) && follow(*h)) else { continue };
        match d.entity(h).and_then(|src| segments(src).get(n).copied()) {
            Some(seg) => {
                let style = i.attribs.first().map_or(style.as_str(), |a| a.text.style.as_str());
                let new = label_insert(&seg, h, n, dec.unwrap_or_else(|| decimals_of(i)), style, PAPER_HEIGHT);
                if new.insert != i.insert
                    || new.rotation != i.rotation
                    || new.attribs.iter().zip(&i.attribs).any(|(x, y)| x.text.value != y.text.value)
                {
                    changes.push((e.handle, Some(new)));
                }
            }
            None => changes.push((e.handle, None)),
        }
    }
    let (mut updated, mut removed) = (0, 0);
    for (h, new) in changes {
        let Some(new) = new else {
            d.remove_entity(h);
            removed += 1;
            continue;
        };
        let _ = d.modify_entity(h, |e| {
            if let EntityKind::Insert(i) = &mut e.kind {
                // Keep the layers, props and height the user gave the label's text.
                // Keep underlining (TEXTFORMAT) too.
                let props: Vec<_> = i
                    .attribs
                    .iter()
                    .map(|a| (a.tag.clone(), a.props.clone(), a.text.height, super::textformat::text_underlined(&a.text.value)))
                    .collect();
                let mut new = new;
                for a in &mut new.attribs {
                    if let Some((_, pr, ht, u)) = props.iter().find(|(t, ..)| t.eq_ignore_ascii_case(&a.tag)) {
                        a.props = pr.clone();
                        a.text.height = *ht;
                        if *u && !a.invisible {
                            a.text.value = format!("%%u{}", a.text.value);
                        }
                    }
                }
                i.insert = new.insert;
                i.rotation = new.rotation;
                i.attribs = new.attribs;
            }
        });
        updated += 1;
    }
    (updated, removed)
}

/// The post-command pass: labels follow the objects they label. A label whose object a command
/// erased is removed with it; one whose object changed is re-placed and rewritten. Returns the
/// number of labels touched.
pub fn follow_edits(after: &mut Arc<cadcraft_doc::Drawing>, before: &cadcraft_doc::Drawing) -> usize {
    let changed = |h: Handle| match (before.entity(h), after.entity(h)) {
        (Some(b), Some(a)) => !Arc::ptr_eq(a, b) && a != b,
        (None, None) => false,
        _ => true,
    };
    let stale: std::collections::HashSet<Handle> = after
        .model
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Insert(i) if is_label(i) => source_of(i).map(|(h, _)| h).filter(|h| changed(*h)),
            _ => None,
        })
        .collect();
    if stale.is_empty() {
        return 0;
    }
    let (u, r) = refresh(Arc::make_mut(after), None, |h| stale.contains(&h));
    u + r
}

/// The text style for `font`: an existing style using exactly that font, else a new one named
/// `LABEL-<font>`.
fn style_for_font(s: &mut Session, font: &str) -> Result<String> {
    style_named_for_font(s, font, "LABEL")
}

/// The text style for `font`: an existing style using exactly that font, else a new one named
/// `<prefix>-<font>`.
pub(crate) fn style_named_for_font(s: &mut Session, font: &str, prefix: &str) -> Result<String> {
    let font = font.trim();
    if font.is_empty() || font.len() > 255 {
        return Err(bad("labelstyle", "`font` must be a font file or name"));
    }
    if let Some(t) = s.doc()?.text_styles.iter().find(|t| t.font.eq_ignore_ascii_case(font) && t.big_font.is_empty() && !t.vertical) {
        return Ok(t.name.clone());
    }
    let stem = std::path::Path::new(font).file_stem().map_or_else(|| font.to_string(), |f| f.to_string_lossy().to_string());
    let name: String =
        format!("{prefix}-{stem}").chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(60).collect();
    // STYLE makes the new style current; new text keeps the style the user chose.
    let current = s.doc()?.header.str("TEXTSTYLE", "Standard");
    s.execute("style", &json!({ "name": name, "font": font }))?;
    s.doc_mut()?.header.set_str("TEXTSTYLE", &current);
    Ok(name)
}

/// TEXTFONT: the font of text, mtext, attribute definitions and labels, or of new text.
fn run_textfont(s: &mut Session, p: &Value) -> Result<Value> {
    let font = p.get("font").and_then(Value::as_str).ok_or_else(|| bad("textfont", "`font` (a font file or name) is required"))?;
    let handles: Vec<Handle> = match p.get("handles").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| v.as_str().and_then(Handle::parse_hex)).collect(),
        None => s.selection(),
    };
    let style = style_named_for_font(s, font, "FONT")?;
    if handles.is_empty() {
        s.execute("style.current", &json!({ "name": style }))?;
        return Ok(json!({ "changed": 0, "style": style, "current": true }));
    }
    let (labels, texts): (Vec<Handle>, Vec<Handle>) = {
        let d = s.doc()?;
        let kind = |h: &Handle| d.entity(*h).map(|e| &e.kind);
        let labels = handles.iter().copied().filter(|h| matches!(kind(h), Some(EntityKind::Insert(i)) if is_labelled(i))).collect();
        let texts =
            handles.iter().copied().filter(|h| matches!(kind(h), Some(EntityKind::Text(_) | EntityKind::MText(_) | EntityKind::AttDef(_)))).collect();
        (labels, texts)
    };
    let mut changed = 0;
    if !labels.is_empty() {
        let hexes: Vec<String> = labels.iter().map(|h| h.hex()).collect();
        let r = s.execute("labelstyle", &json!({ "handles": hexes, "style": style }))?;
        changed += r["changed"].as_u64().unwrap_or(0);
    }
    let d = s.doc_mut()?;
    for h in texts {
        d.modify_entity(h, |e| match &mut e.kind {
            EntityKind::Text(t) => t.style = style.clone(),
            EntityKind::MText(t) => {
                t.style = style.clone();
                // Inline font codes (imported drawings) would override the new font.
                t.contents = super::textformat::mtext_strip_fonts(&t.contents);
            }
            EntityKind::AttDef(a) => a.text.style = style.clone(),
            _ => {}
        })?;
        changed += 1;
    }
    Ok(json!({ "changed": changed, "style": style }))
}

/// Whether `i` carries labels LABELSTYLE changes: a line label or a survey point.
pub fn is_labelled(i: &Insert) -> bool {
    is_label(i) || super::points::is_survey_insert(i)
}

fn run_labelstyle(s: &mut Session, p: &Value) -> Result<Value> {
    let handles: Vec<Handle> = match p.get("handles").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(|v| v.as_str().and_then(Handle::parse_hex)).collect(),
        None => s.selection(),
    };
    let height = match p.get("height") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_f64()
                .filter(|h| h.is_finite() && *h > 0.0 && *h <= 10.0)
                .ok_or_else(|| bad("labelstyle", "`height` must be a number of inches, over 0"))?,
        ),
    };
    let style = match (p.get("font").and_then(Value::as_str), p.get("style").and_then(Value::as_str)) {
        (Some(f), _) => Some(style_for_font(s, f)?),
        (None, Some(st)) => {
            let st = st.trim();
            match s.doc()?.text_styles.iter().find(|t| t.name.eq_ignore_ascii_case(st)) {
                Some(t) => Some(t.name.clone()),
                None => return Err(bad("labelstyle", format!("no text style {st}"))),
            }
        }
        (None, None) => None,
    };
    if style.is_none() && height.is_none() {
        return Err(bad("labelstyle", "give `font`, `style` or `height`"));
    }
    let targets: Vec<Handle> = {
        let d = s.doc()?;
        handles.into_iter().filter(|h| matches!(d.entity(*h).map(|e| &e.kind), Some(EntityKind::Insert(i)) if is_labelled(i))).collect()
    };
    let d = s.doc_mut()?;
    if let Some(st) = &style {
        d.header.set_str(STYLE_VAR, st);
    }
    if let Some(h) = height {
        d.header.set_f64(HEIGHT_VAR, h);
    }
    for h in &targets {
        d.modify_entity(*h, |e| {
            let EntityKind::Insert(i) = &mut e.kind else { return };
            let o = i.insert;
            for a in &mut i.attribs {
                if let Some(st) = &style {
                    a.text.style = st.clone();
                }
                if let Some(nh) = height
                    && a.text.height > 0.0
                {
                    // Survey point labels sit off the point by multiples of their height: keep the layout.
                    let k = nh / a.text.height;
                    if !is_label_tag(&a.tag) {
                        a.text.insert = o + (a.text.insert - o) * k;
                        a.text.align_pt = a.text.align_pt.map(|q| o + (q - o) * k);
                    }
                    a.text.height = nh;
                }
            }
        })?;
    }
    Ok(json!({ "changed": targets.len(), "style": style }))
}

/// The tags of a line label (placed against the line, not off a point).
fn is_label_tag(tag: &str) -> bool {
    [TAG_ABOVE, TAG_BELOW, TAG_SRC].iter().any(|t| tag.eq_ignore_ascii_case(t))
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
        let seg =
            Seg::Arc { a: Vec2::new(10.0, 0.0), b: Vec2::new(0.0, 10.0), center: Vec2::new(0.0, 0.0), radius: 10.0, delta: PI / 2.0, ccw: true };
        let (a, b) = label_text(&seg, 2);
        assert_eq!(a, "R=10.00' L=15.71'");
        assert_eq!(b, "Δ=90°00'00\" CB=N 45°00'00\" W C=14.14'");
    }
}
