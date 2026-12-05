//! TIN surfaces for survey points: TIN, CONTOUR, SURFVOL and TINELEV.
//!
//! A surface is built from the drawing's survey points (or a `points` list given to the command):
//! the points are triangulated (Delaunay, Bowyer–Watson), optionally with breakline edges forced
//! in (ridge lines, curbs, streams: every breakline vertex snaps to a survey point within `snap`),
//! and optionally clipped to a `boundary` ring (triangles whose centroid falls outside are
//! dropped). Nothing about the surface is stored in the drawing: CONTOUR, SURFVOL and TINELEV
//! rebuild it from the points, so editing a point and running them again gives the new surface.
//!
//! * **TIN** draws the triangulation as closed triangles on layer `TIN` (a wireframe; the
//!   elevations live in the points). It reports the area, the elevation range and the bounds.
//! * **CONTOUR** draws the contours of the surface at a fixed interval as polylines on layer
//!   `CONTOUR`, index contours (every `index` intervals, 5 by default) on `CONTOUR-INDEX` with a
//!   heavier lineweight, and optional elevation labels on `CONTOUR-LBL`, placed along each
//!   contour every `labelSpacing` feet and turned with it.
//! * **SURFVOL** reports the cut and fill between the surface and a reference: a plane at a given
//!   elevation (exact, triangle by triangle) or a second set of points (a grid of sampled
//!   elevations). Cubic feet and yards, acres, and the average depths.
//! * **TINELEV** reports the surface's interpolated elevation at a point (the triangle it falls
//!   in, barycentric interpolation), or says the point is outside the surface.
//!
//! Caps keep the work bounded: 10,000 points per surface, 2,000 breakline polylines (20,000
//! vertices), 5,000 contour levels, 200,000 contour entities, 50,000 labels, 400 × 400 volume
//! cells, 20,000 forced edge flips.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use cadcraft_color::Color;
use cadcraft_doc::{EntityKind, HAlign, Handle, Lineweight, Text, VAlign};
use cadcraft_geom::{PolyVertex, Vec2};
use serde_json::{Value, json};

use super::groups;
use super::helpers::lwpoly;
use super::points::{ensure_layer, survey_points};
use super::{CommandSpec, bad, bool_or, f64_or, point_param};
use crate::{Result, Session};

/// Most points in one surface.
const MAX_POINTS: usize = 10_000;
/// Most breakline polylines and vertices in one run.
const MAX_BREAKLINES: usize = 2_000;
const MAX_BL_VERTS: usize = 20_000;
/// Most edge flips forced in total for one run's breaklines.
const MAX_FLIPS: i64 = 20_000;
/// Most contour levels and contour entities in one run, and labels.
const MAX_LEVELS: f64 = 5_000.0;
const MAX_CONTOURS: usize = 200_000;
const MAX_LABELS: usize = 50_000;
/// Volume grid cells per side (clamped).
const GRID_MIN: u64 = 16;
const GRID_MAX: u64 = 400;
const GRID_DEFAULT: u64 = 100;
/// Most boundary ring vertices.
const MAX_RING: usize = 20_000;
/// A vertex within this fraction of a contour elevation counts as being on it (feet, relative).
const ON_EPS: f64 = 1e-7;
/// Contour chaining and segment de-duplication quantise to this many feet (0.003 mm).
const QUANT: f64 = 1e-5;
/// Layers and colours (ACI) the surface tools draw on.
const L_TIN: (&str, i16) = ("TIN", 8);
const L_CONTOUR: (&str, i16) = ("CONTOUR", 30);
const L_CONTOUR_INDEX: (&str, i16) = ("CONTOUR-INDEX", 30);
const L_CONTOUR_LBL: (&str, i16) = ("CONTOUR-LBL", 30);
/// The index contours' lineweight (0.50 mm), heavier than the ordinary ones.
const INDEX_LW: Lineweight = Lineweight::Mm100(50);
/// Default label spacing (feet), label height (paper inches), snap (feet).
const DEF_SPACING: f64 = 250.0;
const DEF_LABEL_HEIGHT: f64 = 0.1;
const DEF_SNAP: f64 = 0.5;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("tin", "Build TIN (Surface)", run_tin).alias(&["maketin", "buildtin"]).params(
            "{points?: [[x,y,z],...] (default the drawing's survey points), breaklines?: [[[x,y],...],...] (edges forced into the \
                 triangulation; vertices snap to survey points), snap?: feet (default 0.5), boundary?: [[x,y],...] (keep triangles inside), \
                 wireframe?: bool (default true), group?: bool (default true), name?: text} → \
                 {points, merged, unused, skipped, triangles, area, areaAcres, bounds, minElev, maxElev, breaklines: {given, enforced, \
                 failed, skippedVerts}, drawn, group?}",
        ),
        CommandSpec::new("contour", "Draw Contours", run_contour).alias(&["contours"]).params(
            "{interval: feet (required, positive), from?: feet, to?: feet (default the surface's elevation range), points?, breaklines?, \
                 snap?, boundary?, labels?: bool (default true), labelSpacing?: feet (default 250), labelHeight?: paper inches (default 0.1), \
                 index?: every N intervals are index contours (default 5; 0 off), group?: bool (default true), name?: text} → \
                 {contours, indexContours, labels, length, truncated, interval, from, to, bounds, group?}",
        ),
        CommandSpec::new("surfvol", "Surface Volume (Cut/Fill)", run_surfvol)
            .alias(&["earthwork", "cutfill"])
            .params(
                "{points?, breaklines?, snap?, boundary?, plane?: feet (the reference elevation) | to?: [[x,y,z],...] (a second surface's \
                 points), grid?: cells per side (default 100, 16..400, with `to`)} → \
                 {method, areaSqFt, areaAcres, cutCy, fillCy, netCy, cutCf, fillCf, netCf, avgCut, avgFill, cells?}",
            )
            .noundo(),
        CommandSpec::new("tinelev", "Surface Elevation at a Point", run_tinelev)
            .alias(&["surfelev"])
            .params("{at: [x,y], points?, breaklines?, snap?} → {elevation, at}")
            .noundo(),
    ]
}

// ---------------------------------------------------------------------------------------------
// the surface: points, triangulation, breaklines

/// One surface point: easting, northing, elevation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SPoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl SPoint {
    fn xy(self) -> Vec2 {
        Vec2::new(self.x, self.y)
    }
}

/// A triangulated surface: the points and the triangles (indices into `pts`).
#[derive(Clone, Debug, PartialEq)]
pub struct Tin {
    pub pts: Vec<SPoint>,
    pub tris: Vec<[usize; 3]>,
    /// Points the triangulation could not place (exactly on a circumcircle: measure zero).
    pub unused: usize,
}

impl Tin {
    /// The total triangle area (square feet).
    pub fn area(&self) -> f64 {
        self.tris.iter().map(|t| self.area2(t).abs() * 0.5).sum()
    }
    /// Twice the signed area of one triangle.
    fn area2(&self, t: &[usize; 3]) -> f64 {
        let (Some(a), Some(b), Some(c)) = (self.pts.get(t[0]), self.pts.get(t[1]), self.pts.get(t[2])) else { return 0.0 };
        (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
    }
}

/// Remove points closer than `1e-7` feet to one already kept (the first wins), and how many were
/// merged. Sorting by position puts the near-coincident ones together.
pub fn dedupe(pts: &[SPoint]) -> (Vec<SPoint>, usize) {
    let mut sorted: Vec<&SPoint> = pts.iter().collect();
    sorted.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(Ordering::Equal).then(a.y.partial_cmp(&b.y).unwrap_or(Ordering::Equal)));
    let mut out: Vec<SPoint> = Vec::with_capacity(pts.len());
    let mut merged = 0;
    for p in sorted {
        let near = out.last().is_some_and(|q| (q.x - p.x).abs() < 1e-7 && (q.y - p.y).abs() < 1e-7);
        if near {
            merged += 1;
        } else {
            out.push(*p);
        }
    }
    (out, merged)
}

/// The edge key of two point indices (the smaller first).
fn ekey(a: usize, b: usize) -> u64 {
    let (lo, hi) = (a.min(b) as u64, a.max(b) as u64);
    (lo << 32) | hi
}

/// The two point indices of an edge key.
fn edec(k: u64) -> (usize, usize) {
    ((k & 0xffff_ffff) as usize, (k >> 32) as usize)
}

/// Whether `p` lies strictly inside the circumcircle of `abc` (false for a degenerate triangle).
/// All coordinates are taken relative to `p`, which keeps the arithmetic small at State Plane
/// magnitudes; the test is `|o − p|² < R²`, written so `o` need not be squared.
fn circum_contains(a: (f64, f64), b: (f64, f64), c: (f64, f64), p: (f64, f64)) -> bool {
    let (ax, ay) = (a.0 - p.0, a.1 - p.1);
    let (bx, by) = (b.0 - p.0, b.1 - p.1);
    let (cx, cy) = (c.0 - p.0, c.1 - p.1);
    let d = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if d.abs() < 1e-6 {
        return false;
    }
    let (a2, b2, c2) = (ax * ax + ay * ay, bx * bx + by * by, cx * cx + cy * cy);
    let ox = (a2 * (by - cy) + b2 * (cy - ay) + c2 * (ay - by)) / d;
    let oy = (a2 * (cx - bx) + b2 * (ax - cx) + c2 * (bx - ax)) / d;
    a2 - 2.0 * (ox * ax + oy * ay) > 0.0
}

/// The super-triangle that holds every point, appended after them (its vertices get indices
/// `n..n+3` so the real points keep theirs).
fn add_super(all: &mut Vec<(f64, f64)>, n: usize) {
    let (mut xmin, mut ymin, mut xmax, mut ymax) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for &(x, y) in all.iter().take(n) {
        xmin = xmin.min(x);
        ymin = ymin.min(y);
        xmax = xmax.max(x);
        ymax = ymax.max(y);
    }
    let dmax = (xmax - xmin).max(ymax - ymin).max(1.0);
    let (xmid, ymid) = ((xmin + xmax) * 0.5, (ymin + ymax) * 0.5);
    all.push((xmid - 20.0 * dmax, ymid - dmax));
    all.push((xmid + 20.0 * dmax, ymid - dmax));
    all.push((xmid, ymid + 20.0 * dmax));
}

/// Bowyer–Watson: insert the points one by one into a triangulation of a super-triangle, removing
/// the triangles whose circumcircle holds the new point and stitching the hole closed. O(n²) in
/// the worst case, which [`MAX_POINTS`] keeps bearable.
pub fn triangulate(pts: &[SPoint]) -> std::result::Result<Tin, String> {
    let n = pts.len();
    if n < 3 {
        return Err("a surface needs at least 3 points".into());
    }
    let mut all: Vec<(f64, f64)> = pts.iter().map(|p| (p.x, p.y)).collect();
    add_super(&mut all, n);
    let mut tris: Vec<[usize; 3]> = vec![[n, n + 1, n + 2]];
    let mut unused = 0;
    for i in 0..n {
        if !insert_point(&all, &mut tris, i)? {
            unused += 1;
        }
        if tris.len() > 4 * n + 8 {
            return Err("the triangulation did not settle".into());
        }
    }
    tris.retain(|t| t.iter().all(|&v| v < n));
    let tin = Tin { pts: pts.to_vec(), tris, unused };
    if !tin.area().is_finite() || tin.area() < 1e-9 {
        return Err("the points are collinear or coincident: no surface".into());
    }
    Ok(tin)
}

/// Insert point `i`: the triangles whose circumcircle holds it, the hole's boundary edges (those
/// used once), and the new fan. `Ok(false)` when no circumcircle holds the point (it sits exactly
/// on one: measure zero, left out).
fn insert_point(all: &[(f64, f64)], tris: &mut Vec<[usize; 3]>, i: usize) -> std::result::Result<bool, String> {
    let Some(&p) = all.get(i) else { return Err("bad point index".into()) };
    let at = |v: usize| all.get(v).copied().unwrap_or((f64::NAN, f64::NAN));
    let mut mask = vec![false; tris.len()];
    let mut nbad = 0;
    for (t, tri) in tris.iter().enumerate() {
        if circum_contains(at(tri[0]), at(tri[1]), at(tri[2]), p) {
            mask[t] = true;
            nbad += 1;
        }
    }
    if nbad == 0 {
        return Ok(false);
    }
    // The hole's boundary: edges used by exactly one bad triangle, with the opposite vertex.
    let mut counts: HashMap<u64, (u32, usize)> = HashMap::new();
    for t in 0..tris.len() {
        if !mask[t] {
            continue;
        }
        let tri = tris[t];
        for (a, b, opp) in [(tri[0], tri[1], tri[2]), (tri[1], tri[2], tri[0]), (tri[2], tri[0], tri[1])] {
            match counts.get_mut(&ekey(a, b)) {
                Some(c) => c.0 += 1,
                None => {
                    counts.insert(ekey(a, b), (1, opp));
                }
            }
        }
    }
    let mut out: Vec<[usize; 3]> = Vec::with_capacity(tris.len() - nbad + counts.len());
    for (t, tri) in tris.drain(..).enumerate() {
        if !mask[t] {
            out.push(tri);
        }
    }
    for (k, (c, _)) in &counts {
        if *c == 1 {
            let (a, b) = edec(*k);
            out.push([i, a, b]);
        }
    }
    *tris = out;
    Ok(true)
}

/// Force the given edges (index pairs) into the triangulation by flipping diagonals: while an
/// edge is missing, an edge that crosses it properly is found and flipped to the other diagonal
/// of its two triangles. Returns (enforced, failed); a flip budget bounds the work, and an edge
/// that cannot be forced is reported, never guessed.
pub fn enforce_breaklines(tin: &mut Tin, segments: &[(usize, usize)]) -> (usize, usize) {
    let mut em = EdgeMap::new(tin);
    let (mut ok, mut failed) = (0, 0);
    let mut budget = MAX_FLIPS;
    for &(a, b) in segments {
        if a == b || tin.pts.get(a).is_none() || tin.pts.get(b).is_none() {
            failed += 1;
            continue;
        }
        if em.has(a, b) {
            ok += 1;
            continue;
        }
        let mut got = false;
        while budget > 0 {
            budget -= 1;
            let Some((c, d)) = em.crossing(tin, a, b) else { break };
            if !em.flip(tin, c, d) {
                break;
            }
            if em.has(a, b) {
                got = true;
                break;
            }
        }
        if got {
            ok += 1;
        } else {
            failed += 1;
        }
    }
    (ok, failed)
}

/// The mesh's edges and which triangles use them.
struct EdgeMap {
    map: HashMap<u64, Vec<usize>>,
}

impl EdgeMap {
    fn new(tin: &Tin) -> Self {
        let mut em = EdgeMap { map: HashMap::with_capacity(tin.tris.len() * 2) };
        for (ti, tri) in tin.tris.iter().enumerate() {
            em.add_edges(ti, *tri);
        }
        em
    }
    fn has(&self, a: usize, b: usize) -> bool {
        self.map.contains_key(&ekey(a, b))
    }
    fn add_edges(&mut self, ti: usize, tri: [usize; 3]) {
        for (a, b) in [(tri[0], tri[1]), (tri[1], tri[2]), (tri[2], tri[0])] {
            self.map.entry(ekey(a, b)).or_default().push(ti);
        }
    }
    /// An edge properly crossing `ab` (strictly: no shared endpoints, no touching), if any.
    fn crossing(&self, tin: &Tin, a: usize, b: usize) -> Option<(usize, usize)> {
        let pa = tin.pts.get(a)?.xy();
        let pb = tin.pts.get(b)?.xy();
        for &k in self.map.keys() {
            let (c, d) = edec(k);
            let (Some(pc), Some(pd)) = (tin.pts.get(c).map(|p| p.xy()), tin.pts.get(d).map(|p| p.xy())) else { continue };
            if proper_cross(pa, pb, pc, pd) {
                return Some((c, d));
            }
        }
        None
    }
    /// Replace the diagonal `cd` of its two triangles with `uv` (the opposite vertices).
    fn flip(&mut self, tin: &mut Tin, c: usize, d: usize) -> bool {
        let k = ekey(c, d);
        let Some(shared) = self.map.get(&k).filter(|v| v.len() == 2).map(|v| [v[0], v[1]]) else { return false };
        let (i, j) = (shared[0], shared[1]);
        let (Some(u), Some(v)) = (other_vertex(tin.tris.get(i).copied(), c, d), other_vertex(tin.tris.get(j).copied(), c, d)) else {
            return false;
        };
        if let Some(list) = self.map.get_mut(&k) {
            list.retain(|&t| t != i && t != j);
        }
        if self.map.get(&k).is_some_and(Vec::is_empty) {
            self.map.remove(&k);
        }
        if tin.tris.get(i).is_none() || tin.tris.get(j).is_none() {
            return false;
        }
        tin.tris[i] = [u, c, v];
        tin.tris[j] = [u, v, d];
        self.add_edges(i, [u, c, v]);
        self.add_edges(j, [u, v, d]);
        true
    }
}

fn other_vertex(tri: Option<[usize; 3]>, c: usize, d: usize) -> Option<usize> {
    tri?.into_iter().find(|&v| v != c && v != d)
}

/// Strictly proper segment crossing: each segment's endpoints strictly on opposite sides of the
/// other (a product of the two side tests below zero says exactly that).
fn proper_cross(p1: Vec2, p2: Vec2, p3: Vec2, p4: Vec2) -> bool {
    let (d1, d2) = (cross3(p1, p2, p3), cross3(p1, p2, p4));
    let (d3, d4) = (cross3(p3, p4, p1), cross3(p3, p4, p2));
    d1 * d2 < 0.0 && d3 * d4 < 0.0
}

fn cross3(o: Vec2, a: Vec2, b: Vec2) -> f64 {
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
}

// ---------------------------------------------------------------------------------------------
// elevation queries

/// A uniform grid of triangles for fast "which triangle is this point in" lookups.
pub struct TinIndex {
    xmin: f64,
    ymin: f64,
    cell: f64,
    buckets: HashMap<(i64, i64), Vec<u32>>,
}

impl TinIndex {
    pub fn new(tin: &Tin) -> Self {
        let bnds = bounds_of(tin);
        let cell = ((bnds[2] - bnds[0]).max(bnds[3] - bnds[1]).max(1.0) / 64.0).max(1e-6);
        let mut idx = TinIndex { xmin: bnds[0], ymin: bnds[1], cell, buckets: HashMap::new() };
        for (ti, t) in tin.tris.iter().enumerate() {
            let (Some(a), Some(b), Some(c)) = (tin.pts.get(t[0]), tin.pts.get(t[1]), tin.pts.get(t[2])) else { continue };
            let (bx0, bx1) = (a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x));
            let (by0, by1) = (a.y.min(b.y).min(c.y), a.y.max(b.y).max(c.y));
            let cx0 = (((bx0 - idx.xmin) / cell).floor() as i64).max(0);
            let cy0 = (((by0 - idx.ymin) / cell).floor() as i64).max(0);
            let cx1 = (((bx1 - idx.xmin) / cell).floor() as i64).max(0);
            let cy1 = (((by1 - idx.ymin) / cell).floor() as i64).max(0);
            for cx in cx0..=cx1 {
                for cy in cy0..=cy1 {
                    idx.buckets.entry((cx, cy)).or_default().push(ti as u32);
                }
            }
        }
        idx
    }

    /// The surface's elevation at `(x, y)`: the triangle holding the point, interpolated
    /// barycentrically. `None` outside the surface (or for a non-finite point).
    pub fn elevation(&self, tin: &Tin, x: f64, y: f64) -> Option<f64> {
        if !x.is_finite() || !y.is_finite() {
            return None;
        }
        let cx = ((x - self.xmin) / self.cell).floor() as i64;
        let cy = ((y - self.ymin) / self.cell).floor() as i64;
        for &ti in self.buckets.get(&(cx, cy))? {
            if let Some(z) = tri_elevation(tin, ti as usize, x, y) {
                return Some(z);
            }
        }
        None
    }
}

/// One triangle's barycentric interpolation, or `None` when the point is not in it (a point on a
/// shared edge counts in both, with the same elevation either way).
fn tri_elevation(tin: &Tin, ti: usize, x: f64, y: f64) -> Option<f64> {
    let t = tin.tris.get(ti)?;
    let (a, b, c) = (tin.pts.get(t[0])?, tin.pts.get(t[1])?, tin.pts.get(t[2])?);
    let den = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    if den.abs() < 1e-12 {
        return None;
    }
    let s = ((x - a.x) * (c.y - a.y) - (c.x - a.x) * (y - a.y)) / den;
    let t = ((b.x - a.x) * (y - a.y) - (x - a.x) * (b.y - a.y)) / den;
    const TOL: f64 = 1e-9;
    if s < -TOL || t < -TOL || s + t > 1.0 + TOL {
        return None;
    }
    Some(a.z + s * (b.z - a.z) + t * (c.z - a.z))
}

/// Whether a point is inside a ring (ray casting; the ring closes itself).
fn inside_ring(p: Vec2, ring: &[Vec2]) -> bool {
    if ring.len() < 3 {
        return true;
    }
    let mut inside = false;
    let mut j = ring.len() - 1;
    for i in 0..ring.len() {
        let (pi, pj) = (ring[i], ring[j]);
        if (pi.y > p.y) != (pj.y > p.y) {
            let x_at = pi.x + (p.y - pi.y) / (pj.y - pi.y) * (pj.x - pi.x);
            if p.x < x_at {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

/// `[xmin, ymin, xmax, ymax]` of a surface's points.
fn bounds_of(tin: &Tin) -> [f64; 4] {
    let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for p in &tin.pts {
        b[0] = b[0].min(p.x);
        b[1] = b[1].min(p.y);
        b[2] = b[2].max(p.x);
        b[3] = b[3].max(p.y);
    }
    b
}

// ---------------------------------------------------------------------------------------------
// contours

/// One contour line: the elevation, its vertices (2D) and whether it closes on itself.
#[derive(Clone, Debug, PartialEq)]
pub struct ContrLine {
    pub elev: f64,
    pub pts: Vec<Vec2>,
    pub closed: bool,
}

/// The contours of `tin` at one elevation: every triangle is walked for the edges the level
/// crosses (marching triangles), the segments are chained into lines, and segments shared by two
/// triangles are kept once. A `boundary` ring keeps only the triangles whose centroid is inside.
pub fn contour_lines(tin: &Tin, elev: f64, boundary: Option<&[Vec2]>) -> Vec<ContrLine> {
    if !elev.is_finite() {
        return Vec::new();
    }
    let segs = contour_segments(tin, elev, boundary);
    chain(&segs, elev)
}

/// Every contour segment of one level, de-duplicated (a segment on an edge shared by two
/// triangles, or laid exactly along the level on a flat bench, would otherwise be drawn twice).
/// Per triangle, the level meets the boundary in exactly two points (or an edge lies along it);
/// those two points are joined. A vertex exactly at the level counts as a meeting point.
fn contour_segments(tin: &Tin, elev: f64, boundary: Option<&[Vec2]>) -> Vec<(Vec2, Vec2)> {
    let eps = ON_EPS * (1.0 + elev.abs());
    let mut segs: Vec<(Vec2, Vec2)> = Vec::new();
    let mut seen: HashSet<((i64, i64), (i64, i64))> = HashSet::new();
    for t in &tin.tris {
        let (Some(a), Some(b), Some(c)) = (tin.pts.get(t[0]), tin.pts.get(t[1]), tin.pts.get(t[2])) else { continue };
        if let Some(ring) = boundary
            && !inside_ring(Vec2::new((a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0), ring)
        {
            continue;
        }
        let ps = [a, b, c];
        let above = [a.z >= elev, b.z >= elev, c.z >= elev];
        let on = [(a.z - elev).abs() <= eps, (b.z - elev).abs() <= eps, (c.z - elev).abs() <= eps];
        // Edges laid exactly at the level (a bench or a ridge): they are the contour.
        for (i, j) in [(0usize, 1usize), (1, 2), (2, 0)] {
            if on[i] && on[j] {
                push_seg(&mut segs, &mut seen, ps[i].xy(), ps[j].xy());
            }
        }
        // The level's meeting points on this triangle's boundary, then join the two.
        let mut hits: Vec<Vec2> = Vec::with_capacity(3);
        for (i, j) in [(0usize, 1usize), (1, 2), (2, 0)] {
            if on[i] && on[j] {
                continue;
            }
            if on[i] {
                push_hit(&mut hits, ps[i].xy());
            } else if on[j] {
                push_hit(&mut hits, ps[j].xy());
            } else if above[i] != above[j] {
                let t = ((elev - ps[i].z) / (ps[j].z - ps[i].z)).clamp(0.0, 1.0);
                push_hit(&mut hits, ps[i].xy().lerp(ps[j].xy(), t));
            }
        }
        if hits.len() == 2 {
            push_seg(&mut segs, &mut seen, hits[0], hits[1]);
        }
    }
    segs
}

/// A meeting point of the level with the triangle's boundary, kept once (a vertex at the level is
/// met from both of its edges).
fn push_hit(hits: &mut Vec<Vec2>, v: Vec2) {
    if !hits.iter().any(|h| h.dist(v) < 1e-9) {
        hits.push(v);
    }
}

fn push_seg(segs: &mut Vec<(Vec2, Vec2)>, seen: &mut HashSet<((i64, i64), (i64, i64))>, a: Vec2, b: Vec2) {
    if a.dist(b) < 1e-9 {
        return;
    }
    let (ka, kb) = (quant(a), quant(b));
    let key = if ka <= kb { (ka, kb) } else { (kb, ka) };
    if seen.insert(key) {
        segs.push((a, b));
    }
}

/// A point quantised for de-duplication and chaining (within `QUANT` feet, the same key).
fn quant(v: Vec2) -> (i64, i64) {
    ((v.x / QUANT).round() as i64, (v.y / QUANT).round() as i64)
}

/// Chain the segments into lines: walk from each unused segment, following shared endpoints,
/// until the chain closes or runs out.
fn chain(segs: &[(Vec2, Vec2)], elev: f64) -> Vec<ContrLine> {
    let mut by_key: HashMap<(i64, i64), Vec<u32>> = HashMap::new();
    for (si, (a, b)) in segs.iter().enumerate() {
        by_key.entry(quant(*a)).or_default().push(si as u32);
        by_key.entry(quant(*b)).or_default().push(si as u32);
    }
    let mut used = vec![false; segs.len()];
    let mut out = Vec::new();
    for s0 in 0..segs.len() {
        if used[s0] {
            continue;
        }
        used[s0] = true;
        let start = quant(segs[s0].0);
        let mut cur = quant(segs[s0].1);
        let mut pts = vec![segs[s0].0, segs[s0].1];
        let mut closed = false;
        while let Some(si) = by_key.get(&cur).and_then(|v| v.iter().copied().find(|&s| !used[s as usize])) {
            used[si as usize] = true;
            let seg = segs[si as usize];
            let next = if quant(seg.0) == cur { seg.1 } else { seg.0 };
            pts.push(next);
            cur = quant(next);
            if cur == start {
                closed = true;
                break;
            }
        }
        if closed {
            pts.pop();
        }
        let min_len = if closed { 3 } else { 2 };
        if pts.len() >= min_len {
            out.push(ContrLine { elev, pts, closed });
        }
    }
    out
}

/// The length of a contour (feet).
fn line_length(pts: &[Vec2], closed: bool) -> f64 {
    let mut l: f64 = pts.windows(2).map(|w| w[0].dist(w[1])).sum();
    if closed && pts.len() >= 2 {
        l += pts.first().zip(pts.last()).map_or(0.0, |(a, b)| a.dist(*b));
    }
    l
}

/// Where contour labels go along a line: every `spacing` feet of arc (one at the middle of a
/// shorter line), each with the direction the text turns to (readable left to right).
fn label_spots(pts: &[Vec2], closed: bool, spacing: f64) -> Vec<(Vec2, f64)> {
    if pts.len() < 2 || !spacing.is_finite() || spacing <= 0.0 {
        return Vec::new();
    }
    let total = line_length(pts, closed);
    if total < 2.0 {
        return Vec::new();
    }
    let mut next = if total >= spacing { spacing * 0.5 } else { total * 0.5 };
    let wrap = if closed { pts.first().zip(pts.last()).map(|(a, b)| (*a, *b)) } else { None };
    let pairs = pts.windows(2).map(|w| (w[0], w[1])).chain(wrap);
    let mut out = Vec::new();
    let mut acc = 0.0;
    for (a, b) in pairs {
        let l = a.dist(b);
        if l < 1e-12 {
            continue;
        }
        while next < acc + l - 0.25 {
            let t = ((next - acc) / l).clamp(0.0, 1.0);
            let mut angle = (b - a).normalized().angle();
            if angle > std::f64::consts::FRAC_PI_2 || angle < -std::f64::consts::FRAC_PI_2 {
                angle += std::f64::consts::PI;
            }
            out.push((a.lerp(b, t), angle));
            next += spacing;
        }
        acc += l;
    }
    out
}

/// An elevation as a label: whole feet without decimals, otherwise two.
fn fmt_elev(e: f64) -> String {
    if (e - e.round()).abs() < 1e-6 { format!("{}", e.round() as i64) } else { format!("{e:.2}") }
}

// ---------------------------------------------------------------------------------------------
// volumes

/// What a volume run found: areas (square feet) and volumes (cubic feet), as positive numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VolReport {
    /// The area the volumes cover (the surface's, or the compared cells').
    pub area: f64,
    /// Cut: the surface above the reference.
    pub cut: f64,
    /// Fill: the surface below the reference.
    pub fill: f64,
    /// The part of the area that is cut, and the part that is fill.
    pub cut_area: f64,
    pub fill_area: f64,
    /// Compared cells (grid method only).
    pub cells: Option<usize>,
}

impl VolReport {
    /// Cut minus fill, cubic feet (positive: net cut).
    pub fn net(&self) -> f64 {
        self.cut - self.fill
    }
}

/// The exact volume between a surface and a plane at `z`: every triangle contributes the prism
/// between its own plane and the reference; a triangle the plane crosses is split at the crossing
/// line, so cut and fill are exact, not approximated.
pub fn volume_to_plane(tin: &Tin, z: f64, boundary: Option<&[Vec2]>) -> VolReport {
    let mut rep = VolReport::default();
    for t in &tin.tris {
        let (Some(a), Some(b), Some(c)) = (tin.pts.get(t[0]), tin.pts.get(t[1]), tin.pts.get(t[2])) else { continue };
        if let Some(ring) = boundary
            && !inside_ring(Vec2::new((a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0), ring)
        {
            continue;
        }
        triangle_prism(a, b, c, z, &mut rep);
    }
    rep
}

/// One triangle's prism against the plane at `z`: the whole triangle when it is entirely above or
/// below, otherwise the corner the plane cuts off exactly, and the rest as cut. `rep.cut` and
/// `rep.fill` grow as positive numbers; `cut − fill` is the net, exact.
fn triangle_prism(a: &SPoint, b: &SPoint, c: &SPoint, z: f64, rep: &mut VolReport) {
    let area = 0.5 * ((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)).abs();
    if !area.is_finite() || area < 1e-12 {
        return;
    }
    let h = [a.z - z, b.z - z, c.z - z];
    if !h.iter().all(|v| v.is_finite()) {
        return;
    }
    let total = area * (h[0] + h[1] + h[2]) / 3.0;
    let neg = h.iter().filter(|v| **v < 0.0).count();
    rep.area += area;
    match neg {
        0 => {
            rep.cut += total;
            rep.cut_area += area;
        }
        3 => {
            rep.fill += -total;
            rep.fill_area += area;
        }
        1 => {
            // The one negative corner is cut off as a small triangle: its two edges cross the
            // plane at the fractions t1, t2 of their lengths, so its area is area·t1·t2 and the
            // mean of its heights is h/3.
            let (i, j, k) = match h.iter().position(|v| *v < 0.0) {
                Some(0) => (0, 1, 2),
                Some(1) => (1, 2, 0),
                _ => (2, 0, 1),
            };
            let (t1, t2) = (h[i] / (h[i] - h[j]), h[i] / (h[i] - h[k]));
            let mag = area * t1 * t2 * (-h[i]) / 3.0;
            rep.fill += mag;
            rep.fill_area += area * t1 * t2;
            rep.cut += (total + mag).max(0.0);
            rep.cut_area += area * (1.0 - t1 * t2).max(0.0);
        }
        _ => {
            // Two negative: the positive corner's small triangle is the cut; the rest is fill.
            let i = h.iter().position(|v| *v >= 0.0).unwrap_or(0);
            let (j, k) = ((i + 1) % 3, (i + 2) % 3);
            let (t1, t2) = (h[i] / (h[i] - h[j]), h[i] / (h[i] - h[k]));
            let cut = area * t1 * t2 * h[i] / 3.0;
            rep.cut += cut;
            rep.cut_area += area * t1 * t2;
            rep.fill += (cut - total).max(0.0);
            rep.fill_area += area * (1.0 - t1 * t2).max(0.0);
        }
    }
}

/// The volume between two surfaces on a grid of cell centres (the standard spot-elevation
/// method): each cell compares the two interpolated elevations. Exact for plane over plane;
/// approximate elsewhere, finer with more cells.
pub fn volume_grid(t1: &Tin, x1: &TinIndex, t2: &Tin, x2: &TinIndex, grid: u64, boundary: Option<&[Vec2]>) -> VolReport {
    let (b1, b2) = (bounds_of(t1), bounds_of(t2));
    let (xmin, ymin) = (b1[0].min(b2[0]), b1[1].min(b2[1]));
    let (xmax, ymax) = (b1[2].max(b2[2]), b1[3].max(b2[3]));
    let (w, h) = ((xmax - xmin).max(0.0), (ymax - ymin).max(0.0));
    if !(w.is_finite() && h.is_finite()) || (w <= 0.0 && h <= 0.0) {
        return VolReport::default();
    }
    let cell = (w.max(h) / grid as f64).max(1e-9);
    let nx = (w / cell).ceil().clamp(1.0, 4096.0) as usize;
    let ny = (h / cell).ceil().clamp(1.0, 4096.0) as usize;
    let cell_area = (w / nx as f64) * (h / ny as f64);
    let mut rep = VolReport::default();
    let mut cells = 0;
    for iy in 0..ny {
        let y = ymin + (iy as f64 + 0.5) * (h / ny as f64);
        for ix in 0..nx {
            let x = xmin + (ix as f64 + 0.5) * (w / nx as f64);
            if let Some(ring) = boundary
                && !inside_ring(Vec2::new(x, y), ring)
            {
                continue;
            }
            let (Some(z1), Some(z2)) = (x1.elevation(t1, x, y), x2.elevation(t2, x, y)) else { continue };
            cells += 1;
            let dh = z1 - z2;
            if dh >= 0.0 {
                rep.cut += cell_area * dh;
                rep.cut_area += cell_area;
            } else {
                rep.fill += cell_area * (-dh);
                rep.fill_area += cell_area;
            }
        }
    }
    rep.area = rep.cut_area + rep.fill_area;
    rep.cells = Some(cells);
    rep
}

// ---------------------------------------------------------------------------------------------
// the commands

/// A surface request as the commands take it: where the points come from, breaklines, the snap
/// and an optional boundary ring.
struct SurfaceReq<'a> {
    points: Option<&'a Value>,
    breaklines: Option<&'a Value>,
    snap: f64,
    boundary: Option<Vec<Vec2>>,
}

/// What building a surface produced, for the commands to report and draw.
struct Surf {
    tin: Tin,
    merged: usize,
    skipped: usize,
    bl_given: usize,
    bl_enforced: usize,
    bl_failed: usize,
    bl_skipped_verts: usize,
    bounds: [f64; 4],
    min_z: f64,
    max_z: f64,
}

fn parse_req<'a>(p: &'a Value, cmd: &'a str) -> Result<SurfaceReq<'a>> {
    let snap = f64_or(p, "snap", DEF_SNAP);
    if !(snap.is_finite() && snap > 0.0 && snap <= 100.0) {
        return Err(bad(cmd, "`snap` must be a number between 0 and 100 feet"));
    }
    let boundary = match p.get("boundary") {
        None | Some(Value::Null) => None,
        Some(v) => Some(ring(cmd, v)?),
    };
    let opt = |key: &str| p.get(key).filter(|v| !v.is_null());
    Ok(SurfaceReq { points: opt("points"), breaklines: opt("breaklines"), snap, boundary })
}

/// A closed ring of `[x, y]` points: at least three, all finite.
fn ring(cmd: &str, v: &Value) -> Result<Vec<Vec2>> {
    let Some(arr) = v.as_array() else { return Err(bad(cmd, "`boundary` must be a list of [x, y] points")) };
    if arr.len() > MAX_RING {
        return Err(bad(cmd, format!("`boundary` has more than {MAX_RING} points")));
    }
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let Some(a) = item.as_array() else { return Err(bad(cmd, format!("`boundary` point {i} must be [x, y]"))) };
        let (Some(x), Some(y)) = (a.first().and_then(Value::as_f64), a.get(1).and_then(Value::as_f64)) else {
            return Err(bad(cmd, format!("`boundary` point {i} must be [x, y]")));
        };
        if !x.is_finite() || !y.is_finite() {
            return Err(bad(cmd, format!("`boundary` point {i} is not a number")));
        }
        out.push(Vec2::new(x, y));
    }
    if out.len() < 3 {
        return Err(bad(cmd, "`boundary` needs at least 3 points"));
    }
    Ok(out)
}

/// The surface points: the list in `src` (`[[x, y, z], ...]`, named by `what` in messages) when
/// given, else the drawing's survey points. Points without a finite elevation are skipped and
/// counted.
fn collect_points(s: &Session, src: Option<&Value>, what: &str, cmd: &str) -> Result<(Vec<SPoint>, usize)> {
    let mut out: Vec<SPoint> = Vec::new();
    let mut skipped = 0;
    match src {
        Some(Value::Array(arr)) => {
            if arr.len() > MAX_POINTS {
                return Err(bad(cmd, format!("`{what}` has more than {MAX_POINTS} entries")));
            }
            for item in arr {
                match point3(item) {
                    Some(p) => out.push(p),
                    None => skipped += 1,
                }
            }
        }
        Some(_) => return Err(bad(cmd, format!("`{what}` must be a list of [x, y, z] points"))),
        None => {
            let d = s.doc()?;
            let pts = survey_points(d, None);
            if pts.len() > MAX_POINTS {
                return Err(bad(cmd, format!("the drawing has more than {MAX_POINTS} survey points")));
            }
            for sp in &pts {
                match sp.elevation.filter(|z| z.is_finite()) {
                    Some(z) if sp.at.x.is_finite() && sp.at.y.is_finite() => out.push(SPoint { x: sp.at.x, y: sp.at.y, z }),
                    _ => skipped += 1,
                }
            }
        }
    }
    if out.len() < 3 {
        let where_from = if src.is_some() { format!("`{what}`") } else { "the drawing".to_string() };
        return Err(bad(
            cmd,
            format!("only {} usable point(s) in {where_from} ({skipped} skipped); a surface needs at least 3 with elevations", out.len()),
        ));
    }
    Ok((out, skipped))
}

/// One `[x, y, z]`, or `None` when it is not three finite numbers.
fn point3(v: &Value) -> Option<SPoint> {
    let a = v.as_array()?;
    let (x, y, z) = (a.first()?.as_f64()?, a.get(1)?.as_f64()?, a.get(2)?.as_f64()?);
    (x.is_finite() && y.is_finite() && z.is_finite()).then_some(SPoint { x, y, z })
}

/// The breakline polylines snapped to the surface points: every vertex within `snap` feet of a
/// point becomes that point's index (a vertex near none is skipped and counted), and consecutive
/// snapped vertices make the edges to force in.
fn snap_breaklines(pts: &[SPoint], given: &Value, snap: f64, cmd: &str) -> Result<(Vec<(usize, usize)>, usize)> {
    let Some(arr) = given.as_array() else { return Err(bad(cmd, "`breaklines` must be a list of polylines, each a list of [x, y]")) };
    if arr.len() > MAX_BREAKLINES {
        return Err(bad(cmd, format!("`breaklines` has more than {MAX_BREAKLINES} polylines")));
    }
    let mut verts: Vec<Vec<Vec2>> = Vec::new();
    let mut total = 0;
    for item in arr {
        let Some(poly) = item.as_array() else { return Err(bad(cmd, "`breaklines` must be a list of polylines, each a list of [x, y]")) };
        if poly.len() < 2 {
            continue;
        }
        let mut line = Vec::new();
        for v in poly {
            total += 1;
            if total > MAX_BL_VERTS {
                return Err(bad(cmd, format!("`breaklines` has more than {MAX_BL_VERTS} vertices")));
            }
            if let Some(p) = point3(v).map(|p| p.xy()) {
                line.push(p);
            }
        }
        if line.len() >= 2 {
            verts.push(line);
        }
    }
    // A grid of the surface points, cells `snap` wide: a point within `snap` is in the 3×3 around.
    let bnds = bounds_of_pts(pts);
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    for (i, p) in pts.iter().enumerate() {
        let cell = (((p.x - bnds[0]) / snap).floor() as i64, ((p.y - bnds[1]) / snap).floor() as i64);
        grid.entry(cell).or_default().push(i);
    }
    let mut segments: Vec<(usize, usize)> = Vec::new();
    let mut skipped = 0;
    for line in &verts {
        let mut snapped: Vec<usize> = Vec::with_capacity(line.len());
        for v in line {
            match nearest(pts, &grid, *v, snap, bnds) {
                Some(i) => snapped.push(i),
                None => skipped += 1,
            }
        }
        for w in snapped.windows(2) {
            if w[0] != w[1] {
                segments.push((w[0], w[1]));
            }
        }
    }
    Ok((segments, skipped))
}

fn bounds_of_pts(pts: &[SPoint]) -> [f64; 4] {
    let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for p in pts {
        b[0] = b[0].min(p.x);
        b[1] = b[1].min(p.y);
        b[2] = b[2].max(p.x);
        b[3] = b[3].max(p.y);
    }
    b
}

/// The surface point nearest `v` within `snap` feet, or `None`.
fn nearest(pts: &[SPoint], grid: &HashMap<(i64, i64), Vec<usize>>, v: Vec2, snap: f64, bnds: [f64; 4]) -> Option<usize> {
    let cx = ((v.x - bnds[0]) / snap).floor() as i64;
    let cy = ((v.y - bnds[1]) / snap).floor() as i64;
    let mut best: Option<(f64, usize)> = None;
    for dx in -1..=1 {
        for dy in -1..=1 {
            for &i in grid.get(&(cx + dx, cy + dy)).into_iter().flatten() {
                let d = pts[i].xy().dist(v);
                if d <= snap && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, i));
                }
            }
        }
    }
    best.map(|(_, i)| i)
}

/// Build the surface a request describes: points in (deduplicated), triangulated, breaklines
/// forced, boundary clipped, with its statistics.
fn build_surface(s: &Session, req: &SurfaceReq<'_>, cmd: &str) -> Result<Surf> {
    let (pts, skipped) = collect_points(s, req.points, "points", cmd)?;
    let (pts, merged) = dedupe(&pts);
    if pts.len() < 3 {
        return Err(bad(cmd, format!("only {} point(s) left after merging duplicates; a surface needs at least 3", pts.len())));
    }
    let mut tin = triangulate(&pts).map_err(|e| bad(cmd, e))?;
    let (segments, bl_skipped) = match req.breaklines {
        Some(v) => snap_breaklines(&tin.pts, v, req.snap, cmd)?,
        None => (Vec::new(), 0),
    };
    let bl_given = segments.len();
    let (bl_enforced, bl_failed) = if segments.is_empty() { (0, 0) } else { enforce_breaklines(&mut tin, &segments) };
    if let Some(r) = &req.boundary {
        let keep: Vec<bool> = tin.tris.iter().map(|t| centroid_in(&tin, t, r)).collect();
        tin.tris = tin.tris.into_iter().zip(keep).filter(|(_, k)| *k).map(|(t, _)| t).collect();
        if tin.tris.is_empty() {
            return Err(bad(cmd, "no triangles fall inside the boundary"));
        }
    }
    let bnds = bounds_of(&tin);
    let (mut min_z, mut max_z) = (f64::INFINITY, f64::NEG_INFINITY);
    for p in &tin.pts {
        min_z = min_z.min(p.z);
        max_z = max_z.max(p.z);
    }
    Ok(Surf { tin, merged, skipped, bl_given, bl_enforced, bl_failed, bl_skipped_verts: bl_skipped, bounds: bnds, min_z, max_z })
}

fn centroid_in(tin: &Tin, t: &[usize; 3], ring: &[Vec2]) -> bool {
    let (Some(a), Some(b), Some(c)) = (tin.pts.get(t[0]), tin.pts.get(t[1]), tin.pts.get(t[2])) else { return false };
    inside_ring(Vec2::new((a.x + b.x + c.x) / 3.0, (a.y + b.y + c.y) / 3.0), ring)
}

fn on_layer(s: &mut Session, h: Handle, layer: &str) -> Result<()> {
    let name = layer.to_string();
    s.doc_mut()?.modify_entity(h, |e| {
        e.common.layer = name.clone();
        e.common.color = Color::ByLayer;
    })?;
    Ok(())
}

fn run_tin(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "tin";
    let req = parse_req(p, cmd)?;
    let surf = build_surface(s, &req, cmd)?;
    ensure_layer(s, L_TIN.0, L_TIN.1)?;
    let wireframe = bool_or(p, "wireframe", true);
    let mut handles: Vec<Handle> = Vec::new();
    if wireframe {
        for t in &surf.tin.tris {
            let (Some(a), Some(b), Some(c)) = (surf.tin.pts.get(t[0]), surf.tin.pts.get(t[1]), surf.tin.pts.get(t[2])) else { continue };
            let vs = vec![PolyVertex::new(a.xy()), PolyVertex::new(b.xy()), PolyVertex::new(c.xy())];
            let h = s.add_entity(lwpoly(vs, true))?;
            on_layer(s, h, L_TIN.0)?;
            handles.push(h);
        }
    }
    let group = make_group(s, p, "TIN", &handles)?;
    let area = surf.tin.area();
    Ok(json!({
        "points": surf.tin.pts.len(),
        "merged": surf.merged,
        "unused": surf.tin.unused,
        "skipped": surf.skipped,
        "triangles": surf.tin.tris.len(),
        "area": area,
        "areaAcres": area / 43560.0,
        "bounds": surf.bounds,
        "minElev": surf.min_z,
        "maxElev": surf.max_z,
        "breaklines": { "given": surf.bl_given, "enforced": surf.bl_enforced, "failed": surf.bl_failed, "skippedVerts": surf.bl_skipped_verts },
        "drawn": handles.len(),
        "group": group,
    }))
}

/// The contour settings, validated.
struct ContourOpts<'a> {
    labels: bool,
    spacing: f64,
    height: f64,
    style: &'a str,
}

/// The contour levels to draw, as `k` numbers (the level is `k × interval`).
fn contour_range(p: &Value, surf: &Surf, interval: f64, cmd: &str) -> Result<(i64, i64)> {
    let from = p.get("from").and_then(Value::as_f64).filter(|v| v.is_finite());
    let to = p.get("to").and_then(Value::as_f64).filter(|v| v.is_finite());
    if let (Some(f), Some(t)) = (from, to)
        && f >= t
    {
        return Err(bad(cmd, "`from` must be below `to`"));
    }
    let (lo, hi) = (from.unwrap_or(surf.min_z), to.unwrap_or(surf.max_z));
    let k0 = (lo / interval).ceil();
    let k1 = (hi / interval).floor();
    if !(k0.is_finite() && k1.is_finite()) || k1 < k0 {
        return Err(bad(cmd, format!("no contour levels between {lo:.2} and {hi:.2} at a {interval} ft interval")));
    }
    if k1 - k0 + 1.0 > MAX_LEVELS {
        return Err(bad(
            cmd,
            format!("that range needs more than {MAX_LEVELS} contours at a {interval} ft interval: raise the interval or narrow the range"),
        ));
    }
    Ok((k0 as i64, k1 as i64))
}

/// What a contour run drew.
#[derive(Default)]
struct ContourOut {
    handles: Vec<Handle>,
    contours: usize,
    index: usize,
    labels: usize,
    length: f64,
    truncated: bool,
}

fn run_contour(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "contour";
    let Some(interval) = p.get("interval").and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0 && *v <= 1e6) else {
        return Err(bad(cmd, "`interval` (the contour interval in feet) is required, positive"));
    };
    let req = parse_req(p, cmd)?;
    let surf = build_surface(s, &req, cmd)?;
    let (k0, k1) = contour_range(p, &surf, interval, cmd)?;
    ensure_contour_layers(s)?;
    let style = s.doc()?.header.str("TEXTSTYLE", "Standard");
    let factor = s.doc()?.current_anno_scale().factor().max(1.0);
    let spacing = f64_or(p, "labelSpacing", DEF_SPACING);
    if !(spacing.is_finite() && spacing > 0.5) {
        return Err(bad(cmd, "`labelSpacing` must be greater than 0.5 feet"));
    }
    let lheight = f64_or(p, "labelHeight", DEF_LABEL_HEIGHT);
    if !(lheight.is_finite() && lheight > 0.0 && lheight <= 2.0) {
        return Err(bad(cmd, "`labelHeight` must be a paper height between 0 and 2 inches"));
    }
    let index = p.get("index").and_then(Value::as_u64).unwrap_or(5);
    if index > 100 {
        return Err(bad(cmd, "`index` must be between 0 and 100"));
    }
    let opts = ContourOpts { labels: bool_or(p, "labels", true), spacing, height: lheight * factor, style: &style };
    let boundary = req.boundary.as_deref();
    let mut out = ContourOut::default();
    'levels: for k in k0..=k1 {
        let elev = k as f64 * interval;
        let is_index = index > 0 && k.rem_euclid(index as i64) == 0;
        for line in contour_lines(&surf.tin, elev, boundary) {
            draw_contour_line(s, &line, elev, is_index, &opts, &mut out)?;
            if out.truncated {
                break 'levels;
            }
        }
    }
    let group = make_group(s, p, "CONTOURS", &out.handles)?;
    Ok(json!({
        "contours": out.contours,
        "indexContours": out.index,
        "labels": out.labels,
        "length": out.length,
        "truncated": out.truncated,
        "interval": interval,
        "from": (k0 as f64) * interval,
        "to": (k1 as f64) * interval,
        "bounds": surf.bounds,
        "group": group,
    }))
}

fn ensure_contour_layers(s: &mut Session) -> Result<()> {
    for (name, aci) in [L_CONTOUR, L_CONTOUR_LBL] {
        ensure_layer(s, name, aci)?;
    }
    let d = s.doc_mut()?;
    if d.layer(L_CONTOUR_INDEX.0).is_none() {
        let mut l = cadcraft_doc::Layer::new(L_CONTOUR_INDEX.0);
        l.color = Color::from_aci(L_CONTOUR_INDEX.1);
        l.lineweight = INDEX_LW;
        d.layers.push(l);
    }
    Ok(())
}

/// One contour line as a polyline (index contours heavier, on their own layer), then its labels.
fn draw_contour_line(s: &mut Session, line: &ContrLine, elev: f64, is_index: bool, o: &ContourOpts<'_>, out: &mut ContourOut) -> Result<()> {
    let min_len = if line.closed { 3 } else { 2 };
    if line.pts.len() < min_len {
        return Ok(());
    }
    let layer = if is_index { L_CONTOUR_INDEX.0 } else { L_CONTOUR.0 };
    let h = s.add_entity(EntityKind::LwPolyline(cadcraft_doc::LwPolyline {
        vertices: line.pts.iter().map(|&v| PolyVertex::new(v)).collect(),
        closed: line.closed,
        const_width: 0.0,
        elevation: elev,
        plinegen: false,
    }))?;
    on_layer(s, h, layer)?;
    out.handles.push(h);
    out.contours += 1;
    out.index += usize::from(is_index);
    out.length += line_length(&line.pts, line.closed);
    if out.handles.len() > MAX_CONTOURS {
        out.truncated = true;
        return Ok(());
    }
    if o.labels {
        place_labels(s, line, elev, o, out)?;
    }
    Ok(())
}

/// The elevation labels along one contour, on `CONTOUR-LBL`, turned with the contour.
fn place_labels(s: &mut Session, line: &ContrLine, elev: f64, o: &ContourOpts<'_>, out: &mut ContourOut) -> Result<()> {
    let value = fmt_elev(elev);
    for (at, angle) in label_spots(&line.pts, line.closed, o.spacing) {
        if out.labels >= MAX_LABELS {
            out.truncated = true;
            return Ok(());
        }
        let h = s.add_entity(EntityKind::Text(Text {
            insert: at.to3(0.0),
            align_pt: Some(at.to3(0.0)),
            height: o.height,
            value: value.clone(),
            rotation: angle,
            width_factor: 1.0,
            oblique: 0.0,
            style: o.style.into(),
            halign: HAlign::Center,
            valign: VAlign::Middle,
            backwards: false,
            upside_down: false,
        }))?;
        on_layer(s, h, L_CONTOUR_LBL.0)?;
        out.handles.push(h);
        out.labels += 1;
    }
    Ok(())
}

fn run_surfvol(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "surfvol";
    let plane = p.get("plane").and_then(Value::as_f64).filter(|v| v.is_finite());
    let to = p.get("to").filter(|v| !v.is_null());
    match (plane, to) {
        (Some(_), Some(_)) => return Err(bad(cmd, "give `plane` (a reference elevation) or `to` (a second set of points), not both")),
        (None, None) => return Err(bad(cmd, "give `plane` (the reference elevation in feet) or `to` (a second surface's points)")),
        _ => {}
    }
    let req = parse_req(p, cmd)?;
    let surf = build_surface(s, &req, cmd)?;
    let boundary = req.boundary.as_deref();
    let rep = if let Some(z) = plane {
        volume_to_plane(&surf.tin, z, boundary)
    } else {
        let (pts2, _) = collect_points(s, to, "to", cmd)?;
        let (pts2, _) = dedupe(&pts2);
        if pts2.len() < 3 {
            return Err(bad(cmd, "`to` needs at least 3 points with elevations"));
        }
        let mut tin2 = triangulate(&pts2).map_err(|e| bad(cmd, e))?;
        if let Some(r) = boundary {
            let keep: Vec<bool> = tin2.tris.iter().map(|t| centroid_in(&tin2, t, r)).collect();
            tin2.tris = tin2.tris.into_iter().zip(keep).filter(|(_, k)| *k).map(|(t, _)| t).collect();
        }
        if tin2.tris.is_empty() {
            return Err(bad(cmd, "`to` has no triangles inside the boundary"));
        }
        let grid = p.get("grid").and_then(Value::as_u64).unwrap_or(GRID_DEFAULT).clamp(GRID_MIN, GRID_MAX);
        let (x1, x2) = (TinIndex::new(&surf.tin), TinIndex::new(&tin2));
        volume_grid(&surf.tin, &x1, &tin2, &x2, grid, boundary)
    };
    Ok(vol_json(&rep, plane.is_some()))
}

fn vol_json(rep: &VolReport, exact: bool) -> Value {
    let (cut, fill) = (rep.cut, rep.fill);
    json!({
        "method": if exact { "exact" } else { "grid" },
        "areaSqFt": rep.area,
        "areaAcres": rep.area / 43560.0,
        "cutCy": cut / 27.0,
        "fillCy": fill / 27.0,
        "netCy": (cut - fill) / 27.0,
        "cutCf": cut,
        "fillCf": fill,
        "netCf": cut - fill,
        "avgCut": if rep.cut_area > 0.0 { Some(cut / rep.cut_area) } else { None },
        "avgFill": if rep.fill_area > 0.0 { Some(fill / rep.fill_area) } else { None },
        "cells": rep.cells,
    })
}

fn run_tinelev(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "tinelev";
    let Some(at) = point_param(p, "at").filter(|v| v.x.is_finite() && v.y.is_finite()) else {
        return Err(bad(cmd, "`at` [x, y] is required"));
    };
    let req = parse_req(p, cmd)?;
    let surf = build_surface(s, &req, cmd)?;
    let idx = TinIndex::new(&surf.tin);
    match idx.elevation(&surf.tin, at.x, at.y) {
        Some(z) => Ok(json!({ "elevation": z, "at": [at.x, at.y] })),
        None => Err(bad(cmd, "the point is outside the surface")),
    }
}

/// The group the objects were put in (`name` appended to the description), or `None`.
fn make_group(s: &mut Session, p: &Value, what: &str, handles: &[Handle]) -> Result<Option<String>> {
    if handles.is_empty() || !bool_or(p, "group", true) {
        return Ok(None);
    }
    let desc = match p.get("name").and_then(Value::as_str).map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => format!("{what}: {}", n.chars().take(120).collect::<String>()),
        None => what.to_string(),
    };
    Ok(Some(groups::create(s, None, &desc, handles, true)?))
}

#[cfg(test)]
mod tests;
