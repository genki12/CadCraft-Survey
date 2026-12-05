//! Surface commands end to end: TIN, CONTOUR, SURFVOL and TINELEV run through `Session::execute`
//! on real drawings — survey points from the drawing, layers and groups they create, undo, and a
//! DXF save/reopen round trip.

use cadcraft_engine::Session;
use cadcraft_engine::cmd::file::{IoHooks, set_image_decoder, set_io};
use serde_json::json;

fn hooks() {
    set_io(IoHooks {
        read: |b, name| cadcraft_io::read(b, name).map_err(|e| e.to_string()),
        write: |d, name| cadcraft_io::write(d, name).map_err(|e| e.to_string()),
        plot: None,
    });
    set_image_decoder(|b| cadcraft_io::raster::decode(b).map_err(|e| e.to_string()));
}

fn on_layer(s: &Session, layer: &str) -> usize {
    s.doc().unwrap().model.iter().filter(|e| e.common.layer == layer).count()
}

/// A tilted plane over a 100 × 100 square: z rises 0 → 10 → 20 → 10.
fn tilted() -> serde_json::Value {
    json!([[0, 0, 0], [100, 0, 10], [100, 100, 20], [0, 100, 10]])
}

#[test]
fn tin_draws_wireframe_on_its_layer_with_a_group() {
    hooks();
    let mut s = Session::new();
    let r = s.execute("tin", &json!({ "points": tilted() })).unwrap();
    assert_eq!(r["points"].as_u64(), Some(4));
    assert_eq!(r["triangles"].as_u64(), Some(2));
    assert!((r["area"].as_f64().unwrap() - 10_000.0).abs() < 1e-6);
    assert!((r["areaAcres"].as_f64().unwrap() - 10_000.0 / 43560.0).abs() < 1e-9);
    assert_eq!((r["minElev"].as_f64(), r["maxElev"].as_f64()), (Some(0.0), Some(20.0)));
    assert_eq!(r["drawn"].as_u64(), Some(2));
    assert!(r["group"].as_str().is_some(), "a group was made");
    assert_eq!(on_layer(&s, "TIN"), 2);
    // The triangles are closed polylines.
    let d = s.doc().unwrap();
    let closed: Vec<bool> = d
        .model
        .iter()
        .filter(|e| e.common.layer == "TIN")
        .map(|e| matches!(&e.kind, cadcraft_engine::doc::EntityKind::LwPolyline(p) if p.closed))
        .collect();
    assert!(!closed.is_empty() && closed.iter().all(|b| *b));
}

#[test]
fn tin_uses_the_drawing_survey_points_by_default() {
    hooks();
    let mut s = Session::new();
    // PNEZD: number, northing, easting, elevation.
    let ne = "1,0,0,0,A\n2,0,100,10,B\n3,100,100,20,C\n4,100,0,10,D\n";
    let imp = s.execute("pointimport", &json!({ "text": ne })).unwrap();
    assert_eq!(imp["imported"].as_u64(), Some(4));
    let r = s.execute("tin", &json!({})).unwrap();
    assert_eq!(r["points"].as_u64(), Some(4));
    assert_eq!(r["triangles"].as_u64(), Some(2));
    // Wireframe off: still a surface, nothing drawn.
    let r = s.execute("tin", &json!({ "wireframe": false, "group": false })).unwrap();
    assert_eq!(r["drawn"].as_u64(), Some(0));
    assert!(r["group"].is_null());
}

#[test]
fn tin_rejects_bad_input() {
    hooks();
    let mut s = Session::new();
    assert!(s.execute("tin", &json!({ "points": [[0, 0, 0], [1, 1, 1]] })).is_err(), "too few points");
    assert!(s.execute("tin", &json!({ "points": [[0, 0, 0], [1, 0, 0], [2, 0, 0]] })).is_err(), "collinear");
    assert!(s.execute("tin", &json!({ "snap": -1 })).is_err(), "bad snap");
    assert!(s.execute("tin", &json!({ "boundary": [[0, 0]] })).is_err(), "boundary needs 3 points");
    assert!(s.execute("tin", &json!({})).is_err(), "no points at all");
}

#[test]
fn tin_boundary_keeps_inside_triangles() {
    hooks();
    let mut s = Session::new();
    // A 200 × 100 rectangle of points; a boundary over the left half keeps fewer triangles.
    let pts = json!([[0, 0, 0], [200, 0, 0], [200, 100, 0], [0, 100, 0], [100, 50, 5]]);
    let all = s.execute("tin", &json!({ "points": pts, "wireframe": false })).unwrap();
    let cut = s.execute("tin", &json!({ "points": pts, "wireframe": false, "boundary": [[-10, -10], [100, -10], [100, 110], [-10, 110]] })).unwrap();
    assert!(cut["triangles"].as_u64().unwrap() < all["triangles"].as_u64().unwrap());
    assert!(cut["area"].as_f64().unwrap() < all["area"].as_f64().unwrap());
}

#[test]
fn contour_draws_levels_index_and_labels() {
    hooks();
    let mut s = Session::new();
    let r = s.execute("contour", &json!({ "points": tilted(), "interval": 5, "index": 2, "labelSpacing": 100, "labelHeight": 0.1 })).unwrap();
    let contours = r["contours"].as_u64().unwrap();
    // Levels 0 and 20 touch a single vertex (no line); 5, 10 and 15 each draw one.
    assert_eq!(contours, 3, "{contours} contour lines");
    assert!(r["indexContours"].as_u64().unwrap() >= 1);
    assert!(r["labels"].as_u64().unwrap() >= 1);
    assert!(r["length"].as_f64().unwrap() > 0.0);
    assert!(!r["truncated"].as_bool().unwrap());
    assert!(r["group"].as_str().is_some());
    assert!(on_layer(&s, "CONTOUR") + on_layer(&s, "CONTOUR-INDEX") >= contours as usize);
    assert!(on_layer(&s, "CONTOUR-LBL") >= r["labels"].as_u64().unwrap() as usize);
    // Labels are text entities carrying the elevation.
    let d = s.doc().unwrap();
    let texts: Vec<String> = d
        .model
        .iter()
        .filter(|e| e.common.layer == "CONTOUR-LBL")
        .filter_map(|e| match &e.kind {
            cadcraft_engine::doc::EntityKind::Text(t) => Some(t.value.clone()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|t| t == "10"), "an index level labelled: {texts:?}");
}

#[test]
fn contour_range_and_validation() {
    hooks();
    let mut s = Session::new();
    assert!(s.execute("contour", &json!({ "points": tilted() })).is_err(), "interval required");
    assert!(s.execute("contour", &json!({ "points": tilted(), "interval": -1 })).is_err());
    assert!(s.execute("contour", &json!({ "points": tilted(), "interval": 5, "from": 30, "to": 10 })).is_err(), "from above to");
    assert!(s.execute("contour", &json!({ "points": tilted(), "interval": 100, "from": 0.5, "to": 1 })).is_err(), "no levels in range");
    let r = s.execute("contour", &json!({ "points": tilted(), "interval": 10, "from": 5, "to": 25, "labels": false })).unwrap();
    assert!(r["contours"].as_u64().unwrap() >= 1);
    assert_eq!(r["labels"].as_u64(), Some(0));
    assert_eq!((r["from"].as_f64(), r["to"].as_f64()), (Some(10.0), Some(20.0)));
}

#[test]
fn contour_undo_removes_everything_it_drew() {
    hooks();
    let mut s = Session::new();
    s.execute("contour", &json!({ "points": tilted(), "interval": 5 })).unwrap();
    assert!(on_layer(&s, "CONTOUR") > 0);
    s.undo().unwrap();
    assert_eq!(on_layer(&s, "CONTOUR"), 0);
    assert_eq!(on_layer(&s, "CONTOUR-LBL"), 0);
}

#[test]
fn surfvol_against_a_plane_is_exact() {
    hooks();
    let mut s = Session::new();
    // The tilted plane over z = 10: half cut, half fill, net 0 by symmetry.
    let r = s.execute("surfvol", &json!({ "points": tilted(), "plane": 10 })).unwrap();
    assert_eq!(r["method"].as_str(), Some("exact"));
    assert!((r["areaSqFt"].as_f64().unwrap() - 10_000.0).abs() < 1e-6);
    assert!(r["cutCf"].as_f64().unwrap() > 0.0 && r["fillCf"].as_f64().unwrap() > 0.0);
    assert!(r["netCf"].as_f64().unwrap().abs() < 1.0, "net {}", r["netCf"]);
    assert!((r["cutCy"].as_f64().unwrap() - r["cutCf"].as_f64().unwrap() / 27.0).abs() < 1e-9);
}

#[test]
fn surfvol_against_a_second_surface_uses_the_grid() {
    hooks();
    let mut s = Session::new();
    let hi = json!([[0, 0, 5], [100, 0, 15], [100, 100, 25], [0, 100, 15]]);
    let r = s.execute("surfvol", &json!({ "points": tilted(), "to": hi, "grid": 32 })).unwrap();
    assert_eq!(r["method"].as_str(), Some("grid"));
    assert_eq!(r["cells"].as_u64(), Some(32 * 32));
    // The second surface is 5 ft above everywhere: all fill.
    assert!((r["fillCf"].as_f64().unwrap() - 50_000.0).abs() < 500.0, "fill {}", r["fillCf"]);
    assert_eq!(r["cutCf"].as_f64().unwrap(), 0.0);
}

#[test]
fn surfvol_rejects_bad_reference() {
    hooks();
    let mut s = Session::new();
    assert!(s.execute("surfvol", &json!({ "points": tilted() })).is_err(), "no reference");
    assert!(s.execute("surfvol", &json!({ "points": tilted(), "plane": 0, "to": tilted() })).is_err(), "both references");
    assert!(s.execute("surfvol", &json!({ "points": tilted(), "to": [[0, 0, 0], [1, 1, 1]] })).is_err(), "to needs 3 points");
}

#[test]
fn tinelev_reports_inside_and_outside() {
    hooks();
    let mut s = Session::new();
    // Plane z = 0.1x + 0.2y over the square... tilted() is z = 0.1x + 0.1y + (x*y)/... check a
    // known interior point instead: the centroid of the square is inside the surface.
    let r = s.execute("tinelev", &json!({ "points": tilted(), "at": [50, 50] })).unwrap();
    let z = r["elevation"].as_f64().unwrap();
    assert!(z.is_finite() && z > 0.0 && z < 20.0, "{z}");
    assert!(s.execute("tinelev", &json!({ "points": tilted(), "at": [500, 500] })).is_err(), "outside");
    assert!(s.execute("tinelev", &json!({ "points": tilted() })).is_err(), "no point");
}

#[test]
fn contours_survive_a_dxf_save_and_reopen() {
    hooks();
    let mut s = Session::new();
    s.execute("contour", &json!({ "points": tilted(), "interval": 5, "index": 2 })).unwrap();
    let before = on_layer(&s, "CONTOUR") + on_layer(&s, "CONTOUR-INDEX");
    let dir = std::env::temp_dir().join(format!("cadcraft-surf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("site.dxf");
    s.execute("saveas", &json!({ "path": path.to_string_lossy() })).unwrap();
    let mut t = Session::new();
    t.execute("open", &json!({ "path": path.to_string_lossy() })).unwrap();
    let after = on_layer(&t, "CONTOUR") + on_layer(&t, "CONTOUR-INDEX");
    assert_eq!(after, before);
    let _ = std::fs::remove_dir_all(&dir);
}
