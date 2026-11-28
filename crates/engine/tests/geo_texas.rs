//! Texas State Plane coordinate system (GEOGRAPHICLOCATION, GEOPOINT) and aerial underlays
//! (GEOMAP): the zone is kept with the drawing through a DXF save, points convert to latitude
//! and longitude, and an aerial image lands on layer AERIAL behind everything.

use cadcraft_engine::Session;
use cadcraft_engine::cmd::file::{IoHooks, base64_encode, set_image_decoder, set_io};
use cadcraft_engine::doc::{EntityKind, Raster};
use serde_json::json;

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

#[test]
fn pointimport_reads_both_formats() {
    hooks();
    let mut s = Session::new();
    let ne = "PNT,NORTHING,EASTING,ELEV,DESC\n101,13841753.5047,3120040.1766,45.20,IRF\n102,13841800,3120100,,FENCE COR\n";
    let r = s.execute("pointimport", &json!({ "text": ne })).unwrap();
    assert_eq!((r["imported"].as_u64(), r["format"].as_str(), r["skippedCount"].as_u64()), (Some(2), Some("pnezd"), Some(1)));
    let d = s.doc().unwrap();
    let pts: Vec<_> = d.model.iter().filter(|e| matches!(e.kind, EntityKind::Point(_))).collect();
    assert_eq!(pts.len(), 2);
    assert_eq!(pts[0].common.layer, "PNTS");
    let EntityKind::Point(p) = &pts[0].kind else { unreachable!() };
    assert_eq!((p.p.x, p.p.y), (3120040.1766, 13841753.5047), "easting is X, northing is Y");
    let texts: Vec<String> = d
        .model
        .iter()
        .filter_map(|e| if let EntityKind::Text(t) = &e.kind { Some(format!("{}:{}", e.common.layer, t.value)) } else { None })
        .collect();
    assert_eq!(texts, ["PNT-NO:101", "PNT-NO:102", "PNT-ELEV:45.20", "PNT-DESC:IRF", "PNT-DESC:FENCE COR"]);
    assert_eq!(d.header.i64("PDMODE", 0), 3);
    assert_eq!(d.header.str("CLAYER", "?"), "0");
    // One undo takes the whole import away.
    s.execute("u", &json!({})).unwrap();
    assert_eq!(s.doc().unwrap().model.iter().count(), 0);

    // Latitude/longitude needs the zone; a longitude without its minus sign is read as west.
    let ll = "1,29.76,-95.37,10,A\n2,29°45'36\"N,95°22'12\"W,11,B\n3,29.76,95.37,12,C\n";
    assert!(s.execute("pointimport", &json!({ "text": ll })).is_err());
    s.execute("geographiclocation", &json!({ "epsg": 2278 })).unwrap();
    let r = s.execute("pointimport", &json!({ "text": ll, "labels": false })).unwrap();
    assert_eq!((r["format"].as_str(), r["imported"].as_u64(), r["westAssumed"].as_u64()), (Some("pllezd"), Some(3), Some(1)));
    for e in s.doc().unwrap().model.iter() {
        let EntityKind::Point(p) = &e.kind else { panic!("labels were off") };
        assert!((p.p.x - 3120040.1766).abs() < 0.01 && (p.p.y - 13841753.5047).abs() < 0.01);
    }
}
