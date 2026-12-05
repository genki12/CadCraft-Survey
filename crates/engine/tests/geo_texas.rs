//! Texas State Plane coordinate system (GEOGRAPHICLOCATION, GEOPOINT) and aerial underlays
//! (GEOMAP): the zone is kept with the drawing through a DXF save, points convert to latitude
//! and longitude, and an aerial image lands on layer AERIAL behind everything.

use cadcraft_engine::Session;
use cadcraft_engine::cmd::file::{IoHooks, base64_encode, set_image_decoder, set_io};
use cadcraft_engine::doc::{EntityKind, Raster};
use serde_json::{Value, json};

fn hooks() {
    set_io(IoHooks {
        read: |b, name| cadcraft_io::read(b, name).map_err(|e| e.to_string()),
        write: |d, name| cadcraft_io::write(d, name).map_err(|e| e.to_string()),
        plot: None,
    });
    set_image_decoder(|b| cadcraft_io::raster::decode(b).map_err(|e| e.to_string()));
}

#[test]
fn zone_converts_points_and_survives_a_dxf_save() {
    hooks();
    let mut s = Session::new();
    assert!(s.execute("geopoint", &json!({ "point": [0, 0] })).is_err(), "no zone yet");
    assert!(s.execute("geographiclocation", &json!({ "epsg": 4326 })).is_err());
    let r = s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    assert_eq!((r["epsg"].as_u64(), r["datum"].as_str()), (Some(2278), Some("NAD83")));
    assert_eq!(r["zones"].as_array().map(Vec::len), Some(10));

    // Downtown Houston (PROJ: -95.37, 29.76 -> 3120040.1766, 13841753.5047 US ft).
    let p = s.execute("geopoint", &json!({ "point": [3120040.1766, 13841753.5047] })).unwrap();
    assert!((p["lat"].as_f64().unwrap() - 29.76).abs() < 1e-7 && (p["lon"].as_f64().unwrap() + 95.37).abs() < 1e-7);
    let back = s.execute("geopoint", &json!({ "lat": 29.76, "lon": -95.37 })).unwrap();
    assert!((back["point"][0].as_f64().unwrap() - 3120040.1766).abs() < 0.01);

    let dir = std::env::temp_dir().join(format!("cadcraft-geo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("site.dxf");
    s.execute("line", &json!({ "points": [[3120000, 13841700], [3120100, 13841800]] })).unwrap();
    s.execute("saveas", &json!({ "path": path.to_string_lossy() })).unwrap();
    let mut t = Session::new();
    t.execute("open", &json!({ "path": path.to_string_lossy() })).unwrap();
    assert_eq!(t.execute("geographiclocation", &json!({})).unwrap()["epsg"].as_u64(), Some(2278));
    assert_eq!(t.execute("geographiclocation", &json!({ "clear": true })).unwrap()["epsg"], json!(null));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn geomap_attaches_behind_everything_on_layer_aerial() {
    hooks();
    let mut s = Session::new();
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    s.execute("line", &json!({ "points": [[0, 0], [10, 10]] })).unwrap();
    let url = s.execute("geomap.url", &json!({ "bounds": [3114000, 13838000, 3118000, 13840000], "pixels": 1024 })).unwrap();
    assert_eq!(url["size"], json!([1024, 512]));
    assert!(url["url"].as_str().unwrap().starts_with("https://services.arcgisonline.com/"));
    let png = cadcraft_io::raster::encode_png(&Raster::new(4, 2, vec![90; 32]).unwrap()).unwrap();
    let r = s.execute("geomap", &json!({ "data": base64_encode(&png), "bounds": [3114000, 13838000, 3118000, 13840000], "source": "naip" })).unwrap();
    assert!(r["credit"].as_str().unwrap().contains("USGS"));
    let d = s.doc().unwrap();
    let first = d.model.iter().next().unwrap();
    let EntityKind::Image(img) = &first.kind else { panic!("the aerial is not first in draw order") };
    assert_eq!((img.insert.x, img.insert.y, img.u.x * 4.0), (3114000.0, 13838000.0, 4000.0));
    assert_eq!(first.common.layer, "AERIAL");
    assert_eq!(d.header.str("CLAYER", "0"), "0", "the current layer is put back");
    assert!(s.execute("geomap", &json!({ "data": "@@", "bounds": [0, 0, 1, 1] })).is_err());
    assert!(s.execute("geomap.url", &json!({ "bounds": [5, 5, 1, 1] })).is_err());
}

fn survey(s: &Session) -> Vec<cadcraft_engine::cmd::points::SurveyPoint> {
    cadcraft_engine::cmd::points::survey_points(s.doc().unwrap(), None)
}

#[test]
fn pointimport_reads_both_formats() {
    hooks();
    let mut s = Session::new();
    let ne = "PNT,NORTHING,EASTING,ELEV,DESC\n101,13841753.5047,3120040.1766,45.20,IRF\n102,13841800,3120100,,\"FENCE, COR\"\n";
    let r = s.execute("pointimport", &json!({ "text": ne })).unwrap();
    assert_eq!((r["imported"].as_u64(), r["format"].as_str(), r["skippedCount"].as_u64()), (Some(2), Some("pnezd"), Some(1)));
    let pts = survey(&s);
    assert_eq!(pts.len(), 2);
    assert_eq!((pts[0].number.as_str(), pts[0].at.x, pts[0].at.y, pts[0].elevation), ("101", 3120040.1766, 13841753.5047, Some(45.2)));
    assert_eq!((pts[1].elevation, pts[1].description.as_str()), (None, "FENCE, COR"));
    let d = s.doc().unwrap();
    let first = d.model.iter().next().unwrap();
    assert_eq!(first.common.layer, "PNTS");
    let EntityKind::Insert(ins) = &first.kind else { panic!("a survey point is a block reference") };
    let layers: Vec<_> = ins.attribs.iter().map(|a| (a.tag.clone(), a.props.layer.clone().unwrap_or_default(), a.text.value.clone())).collect();
    assert_eq!(layers[0], ("PN".into(), "PNT-NO".into(), "101".into()));
    assert_eq!(layers[1], ("ELEV".into(), "PNT-ELEV".into(), "45.20".into()));
    assert!(d.block("SURVEY_PT").unwrap().annotative, "the survey point block is annotative");
    assert!(!first.common.anno_scales.is_empty());
    assert_eq!(ins.attribs[0].text.height, 0.08, "labels are sized in plotted inches");
    assert_eq!(d.header.str("CLAYER", "?"), "0");
    // One undo takes the whole import away.
    s.execute("u", &json!({})).unwrap();
    assert_eq!(survey(&s).len(), 0);

    // Latitude/longitude needs the zone; a longitude without its minus sign is read as west.
    let ll = "1,29.76,-95.37,10,A\n2,29°45'36\"N,95°22'12\"W,11,B\n3,29.76,95.37,12,C\n";
    assert!(s.execute("pointimport", &json!({ "text": ll })).is_err());
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    let r = s.execute("pointimport", &json!({ "text": ll, "labels": false })).unwrap();
    assert_eq!((r["format"].as_str(), r["imported"].as_u64(), r["westAssumed"].as_u64()), (Some("pllezd"), Some(3), Some(1)));
    for p in survey(&s) {
        assert!((p.at.x - 3120040.1766).abs() < 0.01 && (p.at.y - 13841753.5047).abs() < 0.01);
        assert!(!p.number.is_empty(), "labels off still keeps the values");
    }
}

#[test]
fn pointadd_numbers_points_and_export_round_trips() {
    hooks();
    let mut s = Session::new();
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    s.execute("pointimport", &json!({ "text": "7,13841753.5047,3120040.1766,45.2,IRF\n" })).unwrap();
    let r = s.execute("pointadd", &json!({ "at": [3120100.0, 13841800.0], "elevation": 44.5, "description": "TBM, NAIL" })).unwrap();
    assert_eq!(r["number"].as_str(), Some("8"), "next free number");
    let r = s.execute("pointadd", &json!({ "lat": 29.76, "lon": -95.37, "number": "A1" })).unwrap();
    assert_eq!(r["number"].as_str(), Some("A1"));
    // Plain POINTs export too, numbered P1...
    s.execute("point", &json!({ "at": [3120000.0, 13841700.0] })).unwrap();

    let ne = s.execute("pointexport", &json!({})).unwrap();
    let text = ne["text"].as_str().unwrap();
    assert_eq!(ne["count"].as_u64(), Some(4));
    assert!(text.starts_with("Point,Northing,Easting,Elevation,Description\r\n7,13841753.5047,3120040.1766,45.20,IRF\r\n"), "{text}");
    assert!(text.contains("8,13841800.0000,3120100.0000,44.50,\"TBM, NAIL\""), "{text}");
    assert!(text.contains("P1,13841700.0000,3120000.0000,,"), "{text}");

    // Export, import again elsewhere: the same points.
    let mut t = Session::new();
    t.execute("pointimport", &json!({ "text": text })).unwrap();
    let (a, b) = (survey(&s), survey(&t));
    assert_eq!(a.len(), b.len());
    for (p, q) in a.iter().zip(&b) {
        assert!((p.at.x - q.at.x).abs() < 1e-3 && (p.at.y - q.at.y).abs() < 1e-3 && p.description == q.description, "{p:?} {q:?}");
    }
    let ll = s.execute("pointexport", &json!({ "format": "pllezd", "header": false })).unwrap();
    assert!(ll["text"].as_str().unwrap().starts_with("7,29.76000000,-95.37000000,45.20,IRF"), "{}", ll["text"]);
    // Only the chosen ones.
    let h = r["handle"].as_str().unwrap();
    assert_eq!(s.execute("pointexport", &json!({ "handles": [h] })).unwrap()["count"].as_u64(), Some(1));
}

#[test]
fn point_labels_follow_their_layers_and_the_point() {
    use cadcraft_engine::render::{Options, build};
    hooks();
    let mut s = Session::new();
    s.execute("pointadd", &json!({ "at": [100.0, 200.0], "number": "1", "elevation": 10, "description": "IRF" })).unwrap();
    let texts = |s: &Session| build(s.doc().unwrap(), &cadcraft_engine::doc::Space::Model, &Options::default()).prims.len();
    let all = texts(&s);
    assert!(all > 0);
    s.execute("layer.set", &json!({ "name": "PNT-DESC", "on": false })).unwrap();
    assert!(texts(&s) < all, "turning PNT-DESC off hides the descriptions");
    // MOVE takes the labels along.
    let h = s.doc().unwrap().model.iter().next().unwrap().handle.hex();
    s.execute("move", &json!({ "handles": [h], "from": [0, 0], "to": [50, 0] })).unwrap();
    let p = survey(&s).pop().unwrap();
    assert_eq!((p.at.x, p.number.as_str()), (150.0, "1"));
    let d = s.doc().unwrap();
    let EntityKind::Insert(i) = &d.model.iter().next().unwrap().kind else { panic!() };
    assert!(i.attribs.iter().all(|a| a.text.insert.x > 150.0), "labels moved with the point");
}

#[test]
fn survey_points_resize_with_the_annotation_scale_about_their_node() {
    use cadcraft_engine::render::{Options, build};
    hooks();
    let mut s = Session::new();
    s.execute("pointadd", &json!({ "at": [1000.0, 2000.0], "number": "1", "elevation": 10, "description": "IRF" })).unwrap();
    let extent = |s: &Session| build(s.doc().unwrap(), &cadcraft_engine::doc::Space::Model, &Options::default()).bounds;
    let small = extent(&s);
    let r = s.execute("pointscale", &json!({ "scale": 40 })).unwrap();
    assert_eq!(r["name"].as_str(), Some("1:40"));
    let big = extent(&s);
    let (ws, wb) = (small.max.x - small.min.x, big.max.x - big.min.x);
    assert!((wb / ws - 40.0).abs() < 0.5, "40 times larger at 1\" = 40': {ws} -> {wb}");
    // About the node: the X is centred on it at both scales.
    assert!(small.min.x < 1000.0 && big.min.x < 1000.0 && (1000.0 - big.min.x) > 1.0 && (1000.0 - big.min.x) < 2.0, "{big:?}");
    // The point itself doesn't move, and export reads the same values.
    let p = survey(&s).pop().unwrap();
    assert_eq!((p.at.x, p.at.y, p.number.as_str()), (1000.0, 2000.0, "1"));
    // A scale not in the list (1" = 60') is added, and the point follows it.
    s.execute("pointscale", &json!({ "scale": 60 })).unwrap();
    let w60 = {
        let b = extent(&s);
        b.max.x - b.min.x
    };
    assert!((w60 / ws - 60.0).abs() < 0.8, "{w60}");
}

#[test]
fn pointlist_and_pointedit_change_block_layer_and_values() {
    hooks();
    let mut s = Session::new();
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    s.execute("pointimport", &json!({ "text": "1,13841753.5047,3120040.1766,45.2,IRF\n2,13841800,3120100,44,TBM\n" })).unwrap();
    let l = s.execute("pointlist", &json!({})).unwrap();
    let pts = l["points"].as_array().unwrap();
    assert_eq!(pts.len(), 2);
    assert!((pts[0]["lat"].as_f64().unwrap() - 29.76).abs() < 1e-7);
    let blocks: Vec<&str> = l["blocks"].as_array().unwrap().iter().filter_map(|b| b.as_str()).collect();
    assert_eq!(&blocks[..4], ["SURVEY_PT", "SURVEY_PT_CIRCLE", "SURVEY_PT_SQUARE", "SURVEY_PT_TRIANGLE"]);
    let h = pts[1]["handle"].as_str().unwrap().to_string();
    s.execute("pointedit", &json!({ "handles": [h], "block": "SURVEY_PT_CIRCLE", "layer": "CONTROL", "description": "TBM NAIL", "elevation": "" }))
        .unwrap();
    let p = survey(&s).pop().unwrap();
    assert_eq!((p.block.as_str(), p.layer.as_str(), p.description.as_str(), p.elevation), ("SURVEY_PT_CIRCLE", "CONTROL", "TBM NAIL", None));
    assert_eq!(survey(&s).len(), 2, "still a survey point with another block");
    // One undo puts it back.
    s.execute("u", &json!({})).unwrap();
    assert_eq!(survey(&s).pop().unwrap().block, "SURVEY_PT");
    assert!(s.execute("pointedit", &json!({ "handles": [h], "block": "NOPE" })).is_err());
}

#[test]
fn kmzexport_points_linework_and_selection() {
    hooks();
    let mut s = Session::new();
    assert!(s.execute("kmzexport", &json!({})).is_err(), "needs a zone");
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    s.execute("pointimport", &json!({ "text": "1,13841753.5047,3120040.1766,45.2,IRF & CAP\n2,13841800,3120100,44,TBM\n" })).unwrap();
    let line =
        s.execute("line", &json!({ "points": [[3120000, 13841700], [3120100, 13841800]] })).unwrap()["handles"][0].as_str().unwrap().to_string();
    s.execute("circle", &json!({ "center": [3120050, 13841750], "radius": 20 })).unwrap();
    s.execute("layer.new", &json!({ "name": "HIDDEN" })).unwrap();
    s.execute("layer.current", &json!({ "name": "HIDDEN" })).unwrap();
    s.execute("line", &json!({ "points": [[0, 0], [1, 1]] })).unwrap();
    s.execute("layer.set", &json!({ "name": "HIDDEN", "on": false })).unwrap();

    let dir = std::env::temp_dir().join(format!("cadcraft-kmz-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("all.kmz");
    let r = s.execute("kmzexport", &json!({ "path": path.to_string_lossy() })).unwrap();
    assert_eq!((r["points"].as_u64(), r["lines"].as_u64()), (Some(2), Some(2)), "points, the line and the circle; the hidden layer left out");
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..4], b"PK\x03\x04");
    let r = s.execute("kmzexport", &json!({ "what": "linework" })).unwrap();
    assert_eq!((r["points"].as_u64(), r["lines"].as_u64()), (Some(0), Some(2)));
    let r = s.execute("kmzexport", &json!({ "what": "points" })).unwrap();
    assert_eq!((r["points"].as_u64(), r["lines"].as_u64()), (Some(2), Some(0)));
    let r = s.execute("kmzexport", &json!({ "what": "linework", "handles": [line] })).unwrap();
    assert_eq!(r["lines"].as_u64(), Some(1), "only the selected line");
    let (kml, _, _) =
        cadcraft_engine::cmd::kmz::kml(s.doc().unwrap(), cadcraft_engine::cmd::geo::zone_of(s.doc().unwrap()).unwrap(), "t", "all", None);
    assert!(kml.contains("<name>1</name>") && kml.contains("-95.37000000,29.76000000,0"), "{kml}");
    assert!(kml.contains("<Data name=\"Description\"><displayName>Description</displayName><value>IRF &amp; CAP</value></Data>"), "{kml}");
    assert!(kml.contains("<Data name=\"Northing\">") && kml.contains("<Data name=\"Easting\">"), "{kml}");
    assert!(
        !kml.contains("<Data name=\"Elevation\">") && !kml.contains("<Data name=\"Layer\">") && !kml.contains("Latitude"),
        "only number, N, E, description"
    );
    assert!(kml.contains("<td><b>Description</b></td><td>IRF &amp; CAP</td>"), "{kml}");
    if std::env::var("CADCRAFT_KML_PRINT").is_ok() {
        println!("{kml}");
    }
    if let Ok(keep) = std::env::var("CADCRAFT_KMZ_OUT") {
        std::fs::copy(&path, keep).unwrap();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn linelabel_labels_lines_arcs_and_segments_and_follows_edits() {
    use cadcraft_engine::doc::{Arc as ArcE, Line, LwPolyline};
    use cadcraft_engine::geom::{PolyVertex, Vec2, Vec3};
    let mut s = Session::new();
    s.execute("new", &json!({})).unwrap();
    let line = s.add_entity(EntityKind::Line(Line { a: Vec3::new(1000.0, 1000.0, 0.0), b: Vec3::new(1100.0, 1100.0, 0.0) })).unwrap();
    let arc = s
        .add_entity(EntityKind::Arc(ArcE { center: Vec3::new(0.0, 0.0, 0.0), radius: 100.0, start: 0.0, end: std::f64::consts::FRAC_PI_2 }))
        .unwrap();
    let b = (std::f64::consts::FRAC_PI_2 / 4.0).tan();
    let pl = s
        .add_entity(EntityKind::LwPolyline(LwPolyline {
            vertices: vec![
                PolyVertex { bulge: 0.0, ..PolyVertex::new(Vec2::new(0.0, 500.0)) },
                PolyVertex { bulge: b, ..PolyVertex::new(Vec2::new(200.0, 500.0)) },
                PolyVertex::new(Vec2::new(300.0, 600.0)),
            ],
            closed: false,
            const_width: 0.0,
            elevation: 0.0,
            plinegen: false,
        }))
        .unwrap();
    assert!(s.execute("linelabel", &json!({ "handles": [] })).is_err(), "nothing to label");
    let r = s.execute("linelabel", &json!({ "handles": [line.hex(), arc.hex(), pl.hex()] })).unwrap();
    assert_eq!((r["labels"].as_u64(), r["objects"].as_u64()), (Some(4), Some(3)), "{r}");
    let labels = |s: &Session| -> Vec<cadcraft_engine::doc::Insert> {
        s.doc()
            .unwrap()
            .model
            .iter()
            .filter_map(|e| match &e.kind {
                EntityKind::Insert(i) if i.block == "SEG_LABEL" => Some(i.clone()),
                _ => None,
            })
            .collect()
    };
    let att = |i: &cadcraft_engine::doc::Insert, tag: &str| i.attribs.iter().find(|a| a.tag == tag).map(|a| a.text.value.clone()).unwrap_or_default();
    let all = labels(&s);
    let l = all.iter().find(|i| att(i, "SRC") == format!("{}:0", line.hex())).unwrap();
    assert_eq!((att(l, "L1").as_str(), att(l, "L2").as_str()), ("N 45°00'00\" E", "141.42'"));
    assert!((l.insert.x - 1050.0).abs() < 1e-9 && (l.rotation - std::f64::consts::FRAC_PI_4).abs() < 1e-9);
    let a = all.iter().find(|i| att(i, "SRC") == format!("{}:0", arc.hex())).unwrap();
    assert_eq!(att(a, "L1"), "R=100.00' L=157.08'");
    let curve = all.iter().find(|i| att(i, "SRC") == format!("{}:1", pl.hex())).unwrap();
    assert_eq!(att(curve, "L1"), "R=100.00' L=157.08'", "the bulged polyline segment");
    // Annotative: drawn at the drawing scale, about the line's middle.
    s.execute("pointscale", &json!({ "scale": 40 })).unwrap();
    let e = s.doc().unwrap().model.iter().find(|e| matches!(&e.kind, EntityKind::Insert(i) if i.block == "SEG_LABEL")).unwrap().clone();
    assert!(cadcraft_engine::doc::is_annotative(&e) && e.common.supports_scale("1:40"));
    // Labelling again replaces, not duplicates.
    s.execute("linelabel", &json!({ "handles": [line.hex()] })).unwrap();
    assert_eq!(labels(&s).len(), 4);
    // Move the line: the update follows it; erase the arc: its label goes.
    s.doc_mut()
        .unwrap()
        .modify_entity(line, |e| {
            if let EntityKind::Line(l) = &mut e.kind {
                l.b = Vec3::new(1000.0, 900.0, 0.0)
            }
        })
        .unwrap();
    s.doc_mut().unwrap().remove_entity(arc);
    let r = s.execute("linelabel.update", &json!({})).unwrap();
    assert_eq!((r["updated"].as_u64(), r["removed"].as_u64()), (Some(1), Some(1)), "{r}");
    let l = labels(&s).into_iter().find(|i| att(i, "SRC") == format!("{}:0", line.hex())).unwrap();
    assert_eq!((att(&l, "L1").as_str(), att(&l, "L2").as_str()), ("S 0°00'00\" E", "100.00'"));
    assert!((l.insert.y - 950.0).abs() < 1e-9, "at the moved line's middle");
}

#[test]
fn linelabel_command_then_pick_labels_each_pick() {
    use cadcraft_engine::Input;
    use cadcraft_engine::geom::Vec2;
    let mut s = Session::new();
    s.execute("setvar", &json!({ "name": "OSMODE", "value": 0 })).unwrap();
    s.execute("line", &json!({ "points": [[0, 0], [100, 0]] })).unwrap();
    let pl = s.execute("pline", &json!({ "points": [[0, 50], [100, 50], [100, 150]] })).unwrap()["handle"].as_str().unwrap().to_string();
    let count = |s: &Session| s.doc().unwrap().model.iter().filter(|e| matches!(&e.kind, EntityKind::Insert(i) if i.block == "SEG_LABEL")).count();
    s.execute("select", &json!({ "handles": [] })).ok();
    s.start("linelabel").unwrap();
    assert!(s.prompt_text().contains("Select line, arc or polyline segment"), "{}", s.prompt_text());
    s.input(Input::Point(Vec2::new(50.0, 0.0))).unwrap();
    assert_eq!(count(&s), 1, "labelled as soon as it was picked");
    // A pick on the polyline's second segment labels just that segment.
    s.input(Input::Point(Vec2::new(100.0, 120.0))).unwrap();
    assert_eq!(count(&s), 2);
    let lbl = s
        .doc()
        .unwrap()
        .model
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Insert(i) if i.block == "SEG_LABEL" => i.attribs.iter().find(|a| a.tag == "SRC").map(|a| a.text.value.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(lbl.contains(&format!("{pl}:1")), "{lbl:?}");
    // Picking it again replaces its label; Whole labels every segment.
    s.input(Input::Point(Vec2::new(100.0, 120.0))).unwrap();
    assert_eq!(count(&s), 2);
    s.input(Input::Keyword("Whole".into())).unwrap();
    s.input(Input::Point(Vec2::new(50.0, 50.0))).unwrap();
    assert_eq!(count(&s), 3, "line + both polyline segments");
    // A miss keeps the command going; Enter ends it with the labels kept.
    s.input(Input::Point(Vec2::new(500.0, 500.0))).unwrap();
    assert!(s.running.is_some());
    s.input(Input::Enter).unwrap();
    assert!(s.running.is_none());
    assert_eq!(count(&s), 3);
}

#[test]
fn labelstyle_changes_font_and_plotted_height_of_labels_and_points() {
    let mut s = Session::new();
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    let line = s.execute("line", &json!({ "points": [[0, 0], [100, 0]] })).unwrap()["handles"][0].as_str().unwrap().to_string();
    s.execute("linelabel", &json!({ "handles": [line] })).unwrap();
    s.execute("pointadd", &json!({ "at": [50, 50], "description": "IRF" })).unwrap();
    let inserts = |s: &Session| -> Vec<(String, String, cadcraft_engine::doc::Insert)> {
        s.doc()
            .unwrap()
            .model
            .iter()
            .filter_map(|e| match &e.kind {
                EntityKind::Insert(i) => Some((e.handle.hex(), i.block.clone(), i.clone())),
                _ => None,
            })
            .collect()
    };
    let hs: Vec<String> = inserts(&s).iter().map(|x| x.0.clone()).collect();
    assert_eq!(hs.len(), 2);
    let pt_before = inserts(&s).into_iter().find(|x| x.1 == "SURVEY_PT").unwrap().2;
    let r = s.execute("labelstyle", &json!({ "handles": hs, "font": "arial.ttf", "height": 0.12 })).unwrap();
    assert_eq!(r["changed"].as_u64(), Some(2), "{r}");
    let style = r["style"].as_str().unwrap().to_string();
    assert!(s.doc().unwrap().text_styles.iter().any(|t| t.name == style && t.font == "arial.ttf"), "{style}");
    for (_, block, i) in inserts(&s) {
        for a in i.attribs.iter().filter(|a| !a.invisible) {
            assert_eq!((a.text.style.as_str(), a.text.height), (style.as_str(), 0.12), "{block} {}", a.tag);
        }
    }
    // A point's labels keep their layout around the node, 1.5 times further out.
    let pt = inserts(&s).into_iter().find(|x| x.1 == "SURVEY_PT").unwrap().2;
    let (a0, a1) = (&pt_before.attribs[0].text.insert, &pt.attribs[0].text.insert);
    assert!(((a1.x - pt.insert.x) - 1.5 * (a0.x - pt_before.insert.x)).abs() < 1e-9);
    // New labels follow the choice; the same font reuses its style.
    let l2 = s.execute("line", &json!({ "points": [[0, 10], [100, 10]] })).unwrap()["handles"][0].as_str().unwrap().to_string();
    s.execute("linelabel", &json!({ "handles": [l2] })).unwrap();
    assert!(inserts(&s).iter().filter(|x| x.1 == "SEG_LABEL").all(|x| x.2.attribs[0].text.style == style && x.2.attribs[0].text.height == 0.12));
    assert_eq!(s.execute("labelstyle", &json!({ "handles": [], "font": "arial.ttf" })).unwrap()["style"].as_str(), Some(style.as_str()));
    // And updating a label keeps its font and size.
    s.execute("linelabel.update", &json!({})).unwrap();
    assert!(inserts(&s).iter().filter(|x| x.1 == "SEG_LABEL").all(|x| x.2.attribs[0].text.style == style && x.2.attribs[0].text.height == 0.12));
    assert!(s.execute("labelstyle", &json!({ "handles": [] })).is_err());
}

#[test]
fn a_label_is_picked_by_clicking_its_text() {
    let mut s = Session::new();
    s.execute("setvar", &json!({ "name": "OSMODE", "value": 0 })).unwrap();
    let line = s.execute("line", &json!({ "points": [[0, 0], [100, 0]] })).unwrap()["handles"][0].as_str().unwrap().to_string();
    s.execute("pointscale", &json!({ "scale": 40 })).unwrap();
    s.execute("linelabel", &json!({ "handles": [line] })).unwrap();
    s.execute("zoom", &json!({ "mode": "center", "center": [50, 0], "height": 200 })).unwrap();
    // The bearing sits above the line's middle: text 0.08" × 40 = 3.2 ft tall, 1.2 ft up. Its middle
    // is 2.8 ft above the line, away from the line and from the edges of the text's box.
    let r = s.execute("select", &json!({ "at": [50.0, 2.8] })).unwrap();
    let picked = r["handles"].as_array().cloned().unwrap_or_default();
    assert_eq!(picked.len(), 1, "{r}");
    let h = cadcraft_engine::doc::Handle::parse_hex(picked[0].as_str().unwrap()).unwrap();
    assert!(matches!(&s.doc().unwrap().entity(h).unwrap().kind, EntityKind::Insert(i) if i.block == "SEG_LABEL"));
}

#[test]
fn line_labels_follow_their_lines_through_commands() {
    let mut s = Session::new();
    s.execute("setvar", &json!({ "name": "OSMODE", "value": 0 })).unwrap();
    let mut line = |p: Value| {
        s.execute("line", &json!({ "points": p })).unwrap();
        s.doc().unwrap().model.last().unwrap().handle.hex()
    };
    let a = line(json!([[0, 0], [100, 0]]));
    let b = line(json!([[0, 50], [100, 50]]));
    s.execute("linelabel", &json!({ "handles": [a, b], "decimals": 3 })).unwrap();
    let labels = |s: &Session| -> Vec<(String, String, f64)> {
        s.doc()
            .unwrap()
            .model
            .iter()
            .filter_map(|e| match &e.kind {
                EntityKind::Insert(i) if i.block == "SEG_LABEL" => {
                    let att = |t: &str| i.attribs.iter().find(|x| x.tag == t).map(|x| x.text.value.clone()).unwrap_or_default();
                    Some((att("SRC"), att("L2"), i.insert.y))
                }
                _ => None,
            })
            .collect()
    };
    assert_eq!(labels(&s).len(), 2);
    // Erasing a line takes its label with it; undo brings both back.
    s.execute("erase", &json!({ "handles": [a] })).unwrap();
    let left = labels(&s);
    assert_eq!(left.len(), 1, "{left:?}");
    assert!(left[0].0.starts_with(&b));
    s.execute("u", &json!({})).unwrap();
    assert_eq!(labels(&s).len(), 2, "undo restores the label too");
    // Moving or stretching a line re-places and rewrites its label (keeping its decimals).
    s.execute("move", &json!({ "handles": [b], "delta": [0, 25] })).unwrap();
    let lb = labels(&s).into_iter().find(|l| l.0.starts_with(&b)).unwrap();
    assert!(lb.2 > 74.0, "label moved with the line: {lb:?}");
    s.execute("properties.set", &json!({ "handles": [b], "end": [150, 75] })).unwrap();
    let lb = labels(&s).into_iter().find(|l| l.0.starts_with(&b)).unwrap();
    assert_eq!(lb.1, "150.000'");
}

#[test]
fn textfont_sets_the_font_of_text_and_of_new_text_with_built_in_fonts() {
    // The built-in Liberation fonts are listed and drawn, also where no system font exists (web).
    let fonts = cadcraft_engine::fonts::ttf::installed();
    assert!(fonts.iter().any(|f| f.name == "LiberationSans-Regular.ttf" && f.family.as_deref() == Some("Liberation Sans (Arial)")), "{fonts:?}");
    assert!(cadcraft_engine::fonts::ttf::find("LiberationSerif-Regular.ttf").is_some_and(|f| f.has_glyph('°')));
    assert!(cadcraft_engine::fonts::ttf::find("arial.ttf").is_some(), "Arial is drawn with its built-in twin when missing");
    let mut s = Session::new();
    let t = s.execute("text", &json!({ "at": [0, 0], "text": "N 45°00'00\" E", "height": 2 })).unwrap()["handle"].as_str().unwrap().to_string();
    let m = s.execute("mtext", &json!({ "at": [0, 9], "text": "LOT 1", "height": 2 })).unwrap()["handle"].as_str().unwrap().to_string();
    let r = s.execute("textfont", &json!({ "handles": [t, m], "font": "LiberationSans-Bold.ttf" })).unwrap();
    assert_eq!((r["changed"].as_u64(), r["style"].as_str()), (Some(2), Some("FONT-LiberationSans-Bold")), "{r}");
    let d = s.doc().unwrap();
    assert_eq!(d.text_style("FONT-LiberationSans-Bold").map(|st| st.font.as_str()), Some("LiberationSans-Bold.ttf"));
    let styles: Vec<String> = d
        .model
        .iter()
        .filter_map(|e| match &e.kind {
            EntityKind::Text(x) => Some(x.style.clone()),
            EntityKind::MText(x) => Some(x.style.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(styles, ["FONT-LiberationSans-Bold", "FONT-LiberationSans-Bold"]);
    // The same font again reuses the style; no handles makes it current for new text.
    let r = s.execute("textfont", &json!({ "handles": [], "font": "LiberationSans-Bold.ttf" })).unwrap();
    assert_eq!(r["current"], true);
    assert_eq!(s.doc().unwrap().header.str("TEXTSTYLE", ""), "FONT-LiberationSans-Bold");
    assert_eq!(s.doc().unwrap().text_styles.iter().filter(|st| st.name.starts_with("FONT-")).count(), 1);
    let n = s.execute("text", &json!({ "at": [0, 20], "text": "NEW", "height": 2 })).unwrap()["handle"].as_str().unwrap().to_string();
    let h = cadcraft_engine::doc::Handle::parse_hex(&n).unwrap();
    assert!(matches!(&s.doc().unwrap().entity(h).unwrap().kind, EntityKind::Text(x) if x.style == "FONT-LiberationSans-Bold"));
}

#[test]
fn textformat_makes_text_bold_italic_and_underlined() {
    let mut s = Session::new();
    let t = s.execute("text", &json!({ "at": [0, 0], "text": "LOT 1", "height": 2 })).unwrap()["handle"].as_str().unwrap().to_string();
    let m = s.execute("mtext", &json!({ "at": [0, 9], "text": "BLOCK A", "height": 2 })).unwrap()["handle"].as_str().unwrap().to_string();
    s.execute("textfont", &json!({ "handles": [t, m], "font": "LiberationSerif-Regular.ttf" })).unwrap();
    s.execute("textformat", &json!({ "handles": [t, m], "bold": true, "underline": true })).unwrap();
    let get = |s: &Session, h: &str| {
        let d = s.doc().unwrap();
        let e = d.entity(cadcraft_engine::doc::Handle::parse_hex(h).unwrap()).unwrap().clone();
        match &e.kind {
            EntityKind::Text(x) => (d.text_style(&x.style).unwrap().font.clone(), x.value.clone()),
            EntityKind::MText(x) => (d.text_style(&x.style).unwrap().font.clone(), x.contents.clone()),
            _ => unreachable!(),
        }
    };
    assert_eq!(get(&s, &t), ("LiberationSerif-Bold.ttf".to_string(), "%%uLOT 1".to_string()));
    assert_eq!(get(&s, &m), ("LiberationSerif-Bold.ttf".to_string(), "\\LBLOCK A\\l".to_string()));
    // Liberation Serif has no bold italic built in: italic goes to Liberation Sans's face.
    s.execute("textformat", &json!({ "handles": [t], "italic": true, "underline": false })).unwrap();
    assert_eq!(get(&s, &t).1, "LOT 1");
    let (b, i) = cadcraft_engine::fonts::bundled::font_style(&get(&s, &t).0);
    assert!(b && i, "{:?}", get(&s, &t));
    // Off again: back to the regular face.
    s.execute("textformat", &json!({ "handles": [m], "bold": false })).unwrap();
    assert_eq!(get(&s, &m).0, "LiberationSerif-Regular.ttf");
    // The stroke font has no bold: bold text changes to Liberation Sans Bold.
    let st = s.execute("text", &json!({ "at": [0, 20], "text": "N", "height": 2 })).unwrap()["handle"].as_str().unwrap().to_string();
    s.execute("textformat", &json!({ "handles": [st], "bold": true })).unwrap();
    assert_eq!(get(&s, &st).0, "LiberationSans-Bold.ttf");
}

#[test]
fn imported_mtext_with_inline_codes_takes_bold_italic_font_and_height() {
    // Civil 3D style: the font and height are inline codes that override the style.
    let mut s = Session::new();
    let m = s.execute("mtext", &json!({ "at": [0, 0], "text": "{\\fArial|b0|i0|c0|p34;\\H0.12;LOT 1}", "height": 0.1 })).unwrap()["handle"]
        .as_str()
        .unwrap()
        .to_string();
    let contents = |s: &Session| {
        let h = cadcraft_engine::doc::Handle::parse_hex(&m).unwrap();
        match &s.doc().unwrap().entity(h).unwrap().kind {
            EntityKind::MText(t) => (t.contents.clone(), t.height),
            _ => unreachable!(),
        }
    };
    s.execute("textformat", &json!({ "handles": [m], "bold": true, "italic": true })).unwrap();
    assert_eq!(contents(&s).0, "{\\fArial|b1|i1|c0|p34;\\H0.12;LOT 1}");
    s.execute("properties.set", &json!({ "handles": [m], "height": 0.2 })).unwrap();
    assert_eq!(contents(&s), ("{\\fArial|b1|i1|c0|p34;LOT 1}".to_string(), 0.2));
    s.execute("textfont", &json!({ "handles": [m], "font": "Carlito-Regular.ttf" })).unwrap();
    assert_eq!(contents(&s).0, "{LOT 1}");
}

#[test]
fn legalplot_draws_arcs_groups_labels_and_selects() {
    hooks();
    let mut s = Session::new();
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    s.execute("pointscale", &json!({ "scale": 40 })).unwrap();
    let (x, y) = (3120000.0, 13841700.0);
    let tract = json!({ "label": "Tract 1", "area_acres": 1.234,
        "parcel": [[x, y, 0], [x + 300.0, y, 0.2], [x + 300.0, y + 200.0, 0], [x, y + 200.0, 0]],
        "ties": [[x - 100.0, y - 50.0, 0], [x, y, 0]],
        "monuments": [[x, y, "5/8\" iron rod found"]] });
    let r = s.execute("legalplot", &json!({ "tracts": [tract.clone()] })).unwrap();
    assert_eq!(r["groups"].as_array().map(Vec::len), Some(1));
    assert_eq!(r["first"], json!([x - 100.0, y - 50.0]), "the commencing courses start the description");
    let hs = r["handles"].as_array().unwrap().len();
    assert!(hs >= 8, "boundary, tie, area text x2, monument circle+text, labels: {hs}");
    assert_eq!(s.selection().len(), hs, "the plot is left selected");
    let d = s.doc().unwrap();
    let bdy = s.selection().into_iter().filter_map(|h| d.entity(h)).find(|e| e.common.layer == "LEGAL-BDY").unwrap();
    match &bdy.kind {
        EntityKind::LwPolyline(p) => assert!(p.closed && (p.vertices[1].bulge - 0.2).abs() < 1e-12, "arcs stay arcs"),
        k => panic!("{k:?}"),
    }
    assert!(s.selection().iter().filter_map(|h| d.entity(*h)).any(|e| e.common.layer == "LINE-LABEL"), "bearings and distances labelled");
    // Placed elsewhere: the first point moves to `at`.
    let r = s.execute("legalplot", &json!({ "tracts": [tract], "at": [100, 200], "labels": false })).unwrap();
    assert_eq!(r["first"], json!([100.0, 200.0]));
    assert!(s.execute("legalplot", &json!({ "tracts": [] })).is_err());
}

#[test]
fn kmzimport_reads_back_our_own_export() {
    hooks();
    let mut s = Session::new();
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    s.execute("pline", &json!({ "points": [[3120000, 13841700], [3120100, 13841700], [3120100, 13841800]], "closed": true })).unwrap();
    s.execute("pointimport", &json!({ "text": "1,13841753.5047,3120040.1766,45.2,IRF\n" })).unwrap();
    let dir = std::env::temp_dir().join(format!("cadcraft-kmzin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("site.kmz");
    s.execute("kmzexport", &json!({ "path": path.to_string_lossy() })).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    let mut t = Session::new();
    assert!(t.execute("kmzimport", &json!({ "data": base64_encode(&bytes) })).is_err(), "needs a zone");
    t.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    let r = t.execute("kmzimport", &json!({ "data": base64_encode(&bytes), "name": "site.kmz" })).unwrap();
    assert_eq!(r["layer"], "KML-site");
    assert_eq!(r["points"].as_u64(), Some(1));
    assert_eq!(r["paths"].as_u64().unwrap() + r["polygons"].as_u64().unwrap(), 1);
    let b: Vec<f64> = r["bounds"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert!((b[0] - 3120000.0).abs() < 0.01 && (b[3] - 13841800.0).abs() < 0.01, "{b:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
