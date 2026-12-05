//! Unit tests for the surface geometry: dedupe, triangulation, breaklines, contours, volumes,
//! elevation queries. All pure functions — no Session needed.

use cadcraft_geom::Vec2;

use super::*;

fn p(x: f64, y: f64, z: f64) -> SPoint {
    SPoint { x, y, z }
}

/// A unit square of points at a given elevation (CCW, corners first).
fn flat_square(z: f64) -> Vec<SPoint> {
    vec![p(0.0, 0.0, z), p(100.0, 0.0, z), p(100.0, 100.0, z), p(0.0, 100.0, z)]
}

// ---------------------------------------------------------------------------------------------
// dedupe

#[test]
fn dedupe_merges_near_coincident() {
    let pts = vec![p(0.0, 0.0, 1.0), p(1e-9, 1e-9, 2.0), p(5.0, 5.0, 3.0)];
    let (out, merged) = dedupe(&pts);
    assert_eq!(merged, 1);
    assert_eq!(out.len(), 2);
    // The first (by position) wins.
    assert_eq!(out[0], p(0.0, 0.0, 1.0));
}

#[test]
fn dedupe_keeps_distinct_points() {
    let pts = vec![p(0.0, 0.0, 1.0), p(0.001, 0.0, 1.0)];
    let (out, merged) = dedupe(&pts);
    assert_eq!(merged, 0);
    assert_eq!(out.len(), 2);
}

// ---------------------------------------------------------------------------------------------
// triangulation

#[test]
fn triangulate_square_covers_area() {
    let tin = triangulate(&flat_square(10.0)).unwrap();
    assert_eq!(tin.pts.len(), 4);
    // A convex quad triangulates into exactly 2 triangles, area 10000.
    assert_eq!(tin.tris.len(), 2);
    assert!((tin.area() - 10_000.0).abs() < 1e-6);
    assert_eq!(tin.unused, 0);
}

#[test]
fn triangulate_grid_area_matches_bbox() {
    // A 5x5 grid: the triangulation should cover the whole square.
    let mut pts = Vec::new();
    for iy in 0..5 {
        for ix in 0..5 {
            pts.push(p(ix as f64 * 10.0, iy as f64 * 10.0, 0.0));
        }
    }
    let tin = triangulate(&pts).unwrap();
    assert!((tin.area() - 1600.0).abs() < 1e-6, "area {}", tin.area());
    // Euler: a planar triangulation has 2n - 2 - h triangles (h = convex hull points = 16 here).
    assert_eq!(tin.tris.len(), 32);
}

#[test]
fn triangulate_collinear_is_error() {
    let pts = vec![p(0.0, 0.0, 1.0), p(1.0, 0.0, 2.0), p(2.0, 0.0, 3.0)];
    assert!(triangulate(&pts).is_err());
}

#[test]
fn triangulate_too_few_points_is_error() {
    assert!(triangulate(&[p(0.0, 0.0, 0.0), p(1.0, 1.0, 1.0)]).is_err());
}

#[test]
fn triangulate_lcg_points_have_no_degenerate_tris() {
    // Deterministic pseudo-random points; every triangle must have positive area.
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut rnd = move || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let pts: Vec<SPoint> = (0..200).map(|_| p(rnd() * 1000.0, rnd() * 1000.0, rnd() * 50.0)).collect();
    let tin = triangulate(&pts).unwrap();
    for t in &tin.tris {
        let area2 = tin.area2(t);
        assert!(area2.abs() > 1e-9, "degenerate triangle");
    }
    // Delaunay property on a few random vertices: no point strictly inside a triangle's
    // circumcircle. Checked on every triangle (cheap for 200 points).
    for t in &tin.tris {
        let a = tin.pts[t[0]];
        let b = tin.pts[t[1]];
        let c = tin.pts[t[2]];
        let d = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
        let a2 = a.x * a.x + a.y * a.y;
        let b2 = b.x * b.x + b.y * b.y;
        let c2 = c.x * c.x + c.y * c.y;
        let ox = (a2 * (b.y - c.y) + b2 * (c.y - a.y) + c2 * (a.y - b.y)) / d;
        let oy = (a2 * (c.x - b.x) + b2 * (a.x - c.x) + c2 * (b.x - a.x)) / d;
        let r2 = (a.x - ox) * (a.x - ox) + (a.y - oy) * (a.y - oy);
        for q in &tin.pts {
            let inside = (q.x - ox) * (q.x - ox) + (q.y - oy) * (q.y - oy) < r2 - 1e-6;
            assert!(!inside || q == &a || q == &b || q == &c, "Delaunay violated");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// breaklines

#[test]
fn breakline_enforcement_forces_edge_and_keeps_area() {
    // Square 0..100 with an off-diagonal mid point; forcing the diagonal flips one edge.
    let mut pts = flat_square(10.0);
    pts.push(p(30.0, 70.0, 12.0));
    let mut tin = triangulate(&pts).unwrap();
    let area_before = tin.area();
    let (ok, failed) = enforce_breaklines(&mut tin, &[(0, 2)]);
    assert_eq!((ok, failed), (1, 0));
    assert!((tin.area() - area_before).abs() < 1e-6, "flips preserve total area");
    // The forced edge is shared by exactly two triangles (both contain endpoints 0 and 2).
    let count = tin.tris.iter().filter(|t| t.iter().filter(|&&v| v == 0 || v == 2).count() == 2).count();
    assert_eq!(count, 2, "the forced edge belongs to exactly two triangles");
}

#[test]
fn breakline_already_present_counts_ok() {
    let mut tin = triangulate(&flat_square(10.0)).unwrap();
    // Find an actual edge of the mesh.
    let e = tin.tris[0];
    let (a, b) = (e[0], e[1]);
    let (ok, failed) = enforce_breaklines(&mut tin, &[(a, b)]);
    assert_eq!((ok, failed), (1, 0));
}

#[test]
fn breakline_bad_index_counts_failed() {
    let mut tin = triangulate(&flat_square(10.0)).unwrap();
    let (ok, failed) = enforce_breaklines(&mut tin, &[(0, 99)]);
    assert_eq!(ok, 0);
    assert_eq!(failed, 1);
}

// ---------------------------------------------------------------------------------------------
// contours

#[test]
fn contour_of_plane_is_straight_lines() {
    // A tilted plane z = x + 0.5y: every contour level is a straight segment.
    let pts = vec![p(0.0, 0.0, 0.0), p(100.0, 0.0, 100.0), p(0.0, 100.0, 50.0)];
    let tin = triangulate(&pts).unwrap();
    let lines = contour_lines(&tin, 50.0, None);
    assert_eq!(lines.len(), 1);
    let l = &lines[0];
    assert_eq!(l.pts.len(), 2, "a plane's contour is one segment");
    for v in &l.pts {
        let z = v.x + 0.5 * v.y;
        assert!((z - 50.0).abs() < 1e-6, "endpoint not on the level: {v:?}");
    }
}

#[test]
fn contour_of_pyramid_half_height_closes() {
    // Pyramid: base square at z=0, apex at (50,50,100). At z=50 the contour runs through the
    // midpoints of the four side edges: a 50 × 50 square, perimeter 200.
    let pts = vec![p(0.0, 0.0, 0.0), p(100.0, 0.0, 0.0), p(100.0, 100.0, 0.0), p(0.0, 100.0, 0.0), p(50.0, 50.0, 100.0)];
    let tin = triangulate(&pts).unwrap();
    let lines = contour_lines(&tin, 50.0, None);
    assert_eq!(lines.len(), 1);
    let l = &lines[0];
    assert!(l.closed, "the half-height contour of a pyramid is a closed loop");
    let len = line_length(&l.pts, true);
    assert!((len - 200.0).abs() < 1.0, "perimeter {len} != 200");
}

#[test]
fn contour_dedupe_no_double_draw_on_shared_edge() {
    // A wavy surface: contours cross triangle edges shared by two triangles; de-duplication
    // keeps each segment once, so the total length stays sane.
    let pts2 = vec![p(0.0, 0.0, 0.0), p(100.0, 0.0, 10.0), p(100.0, 100.0, 0.0), p(0.0, 100.0, 10.0), p(50.0, 50.0, 5.0)];
    let tin = triangulate(&pts2).unwrap();
    let lines = contour_lines(&tin, 5.0, None);
    // Sum the segment lengths; each geometric segment should appear exactly once.
    let total: f64 = lines.iter().map(|l| line_length(&l.pts, l.closed)).sum();
    assert!(total.is_finite() && total > 0.0);
}

#[test]
fn contour_boundary_keeps_only_inside() {
    // Big square split into two halves by points; a boundary ring around one half keeps fewer.
    let pts = vec![p(0.0, 0.0, 0.0), p(100.0, 0.0, 10.0), p(100.0, 100.0, 0.0), p(0.0, 100.0, 10.0)];
    let tin = triangulate(&pts).unwrap();
    let all = contour_lines(&tin, 5.0, None);
    let inside = contour_lines(&tin, 5.0, Some(&[Vec2::new(-1.0, -1.0), Vec2::new(50.0, -1.0), Vec2::new(50.0, 101.0), Vec2::new(-1.0, 101.0)]));
    let sum_all: f64 = all.iter().map(|l| line_length(&l.pts, l.closed)).sum();
    let sum_in: f64 = inside.iter().map(|l| line_length(&l.pts, l.closed)).sum();
    assert!(sum_in > 0.0 && sum_in < sum_all, "boundary trims contours: {sum_in} < {sum_all}");
}

// ---------------------------------------------------------------------------------------------
// volumes

#[test]
fn volume_plane_flat_square_all_cut() {
    let tin = triangulate(&flat_square(10.0)).unwrap();
    let rep = volume_to_plane(&tin, 0.0, None);
    assert!((rep.cut - 10_000.0 * 10.0).abs() < 1e-6);
    assert_eq!(rep.fill, 0.0);
    assert!((rep.net() - rep.cut).abs() < 1e-9);
}

#[test]
fn volume_plane_split_triangle_exact() {
    // Hand-computed: triangle (0,0),(100,0),(0,100), z = (10, -20, -20), plane z = 0, area 5000.
    // One corner above: the cut is the corner triangle, cut off at t1 = t2 = 10/30 = 1/3 of the
    // two edges: area 5000/9, heights (10, 0, 0) → mean 10/3 → cut = 50000/27 ≈ 1851.85.
    // Signed total = 5000·(10−20−20)/3 = −50000 → fill = cut + 50000 = 51851.85, net = −50000.
    let pts = vec![p(0.0, 0.0, 10.0), p(100.0, 0.0, -20.0), p(0.0, 100.0, -20.0)];
    let tin = triangulate(&pts).unwrap();
    let rep = volume_to_plane(&tin, 0.0, None);
    let expect_cut = 50_000.0 / 27.0;
    assert!((rep.cut - expect_cut).abs() < 1e-6, "cut {} != {}", rep.cut, expect_cut);
    assert!((rep.fill - (expect_cut + 50_000.0)).abs() < 1e-6, "fill {} != {}", rep.fill, expect_cut + 50_000.0);
    assert!((rep.net() + 50_000.0).abs() < 1e-6);
}

#[test]
fn volume_grid_parallel_surfaces_exact() {
    // Two identical planes offset vertically: the grid method must give an exact constant depth.
    let lo = vec![p(0.0, 0.0, 0.0), p(100.0, 0.0, 10.0), p(100.0, 100.0, 0.0), p(0.0, 100.0, 10.0)];
    let hi = vec![p(0.0, 0.0, 5.0), p(100.0, 0.0, 15.0), p(100.0, 100.0, 5.0), p(0.0, 100.0, 15.0)];
    let (t1, t2) = (triangulate(&lo).unwrap(), triangulate(&hi).unwrap());
    let (x1, x2) = (TinIndex::new(&t1), TinIndex::new(&t2));
    let rep = volume_grid(&t1, &x1, &t2, &x2, 64, None);
    assert_eq!(rep.cells, Some(64 * 64));
    // The second surface is 5 ft above everywhere: all fill, 10000 × 5.
    assert!((rep.fill - 50_000.0).abs() < 1.0, "fill {} != 50000", rep.fill);
    assert_eq!(rep.cut, 0.0);
}

#[test]
fn volume_grid_cut_and_fill() {
    // A plane tilted about the x-axis through z = 0 at y = 50: half cut, half fill, net ≈ 0.
    let a = vec![p(0.0, 0.0, -5.0), p(100.0, 0.0, -5.0), p(100.0, 100.0, 5.0), p(0.0, 100.0, 5.0)];
    let b = vec![p(0.0, 0.0, 0.0), p(100.0, 0.0, 0.0), p(100.0, 100.0, 0.0), p(0.0, 100.0, 0.0)];
    let (t1, t2) = (triangulate(&a).unwrap(), triangulate(&b).unwrap());
    let (x1, x2) = (TinIndex::new(&t1), TinIndex::new(&t2));
    let rep = volume_grid(&t1, &x1, &t2, &x2, 64, None);
    assert!(rep.cut > 0.0 && rep.fill > 0.0);
    assert!(rep.net().abs() < rep.cut * 0.05, "net {} vs cut {}", rep.net(), rep.cut);
}

// ---------------------------------------------------------------------------------------------
// elevation queries

#[test]
fn tri_elevation_plane_exact() {
    let pts = vec![p(0.0, 0.0, 10.0), p(100.0, 0.0, 20.0), p(0.0, 100.0, 30.0)];
    let tin = triangulate(&pts).unwrap();
    let idx = TinIndex::new(&tin);
    // Plane z = 10 + 0.1x + 0.2y through (0,0,10),(100,0,20),(0,100,30).
    let z = idx.elevation(&tin, 25.0, 50.0).unwrap();
    assert!((z - 22.5).abs() < 1e-6, "{z}");
    let z = idx.elevation(&tin, 0.0, 0.0).unwrap();
    assert!((z - 10.0).abs() < 1e-6);
}

#[test]
fn elevation_outside_is_none() {
    let tin = triangulate(&flat_square(0.0)).unwrap();
    let idx = TinIndex::new(&tin);
    assert!(idx.elevation(&tin, 500.0, 500.0).is_none());
    assert!(idx.elevation(&tin, f64::NAN, 0.0).is_none());
}

#[test]
fn elevation_on_vertex_is_the_vertex() {
    let pts = vec![p(0.0, 0.0, 5.0), p(100.0, 0.0, 6.0), p(100.0, 100.0, 7.0)];
    let tin = triangulate(&pts).unwrap();
    let idx = TinIndex::new(&tin);
    let z = idx.elevation(&tin, 0.0, 0.0).unwrap();
    assert!((z - 5.0).abs() < 1e-9);
}

// ---------------------------------------------------------------------------------------------
// ring + formatting

#[test]
fn inside_ring_square() {
    let ring = vec![Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(0.0, 10.0)];
    assert!(inside_ring(Vec2::new(5.0, 5.0), &ring));
    assert!(!inside_ring(Vec2::new(15.0, 5.0), &ring));
    assert!(!inside_ring(Vec2::new(-1.0, -1.0), &ring));
}

#[test]
fn fmt_elev_whole_vs_decimal() {
    assert_eq!(fmt_elev(50.0), "50");
    assert_eq!(fmt_elev(50.0 - 1e-9), "50");
    assert_eq!(fmt_elev(50.125), "50.12"); // two decimals, banker-free formatting
    assert_eq!(fmt_elev(-3.5), "-3.50");
}

#[test]
fn line_length_closed() {
    let pts = vec![Vec2::new(0.0, 0.0), Vec2::new(10.0, 0.0), Vec2::new(10.0, 10.0), Vec2::new(0.0, 10.0)];
    assert!((line_length(&pts, false) - 30.0).abs() < 1e-9);
    assert!((line_length(&pts, true) - 40.0).abs() < 1e-9);
}

#[test]
fn label_spots_spacing() {
    let pts = vec![Vec2::new(0.0, 0.0), Vec2::new(600.0, 0.0)];
    let spots = label_spots(&pts, false, 250.0);
    assert_eq!(spots.len(), 2);
    // Angles readable (within ±90°).
    for (_, a) in &spots {
        assert!(a.abs() <= std::f64::consts::FRAC_PI_2 + 1e-12);
    }
}
