//! Import Points window (Insert ▸ Import Points…): survey points from a text file as
//! `Point, Northing, Easting, Elevation, Description` or `Point, Latitude, Longitude, Elevation,
//! Description`, through the engine's POINTIMPORT. The file is chosen with the browser's picker
//! on the web (read in the background) or the open dialog on the desktop, or pasted.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::CadApp;

/// Largest file read (bytes).
const MAX_FILE: u64 = 32 << 20;

type FileSlot = Arc<Mutex<Option<Result<(String, String), String>>>>;

pub struct PointsState {
    /// 0 auto, 1 PNEZD, 2 point/lat/long/elevation/description.
    pub format: usize,
    pub height: f64,
    pub labels: bool,
    pub at_elevation: bool,
    pub text: String,
    pub file: String,
    pub status: String,
    slot: Option<FileSlot>,
    /// Which tab: 0 import, 1 add, 2 export.
    pub tab: usize,
    /// Add tab: number (empty = next free), coordinates as typed, by lat/long or northing/easting.
    pub add_number: String,
    pub add_latlong: bool,
    pub add_a: String,
    pub add_b: String,
    pub add_elev: String,
    pub add_desc: String,
    /// Export tab: lat/long instead of northing/easting, only the selection, a header row.
    pub exp_latlong: bool,
    pub exp_selected: bool,
    pub exp_header: bool,
    /// A drawing scale chosen in the window (1" = N'), applied after it draws.
    scale_pick: Option<f64>,
}

/// Engineering scales offered (1" = N').
const SCALES: [f64; 8] = [10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 100.0, 200.0];

/// `1:40` as `1" = 40'`; other names as they are.
fn scale_label(name: &str) -> String {
    match name.strip_prefix("1:").and_then(|n| n.parse::<f64>().ok()) {
        Some(n) if n > 1.0 => format!("1\" = {n}'"),
        _ => name.to_string(),
    }
}

/// The drawing scale and the paper text height, shared by the Import and Add tabs. Survey
/// points are annotative: they're drawn this many inches tall on paper at whichever scale.
fn scale_rows(ui: &mut egui::Ui, p: &mut PointsState, current: &(String, f64)) {
    ui.horizontal(|ui| {
        ui.label(crate::tl!("Drawing scale"));
        craft_ui::ComboBox::from_id_salt("pts_scale").selected_text(scale_label(&current.0)).width(110.0).show_ui(ui, |ui| {
            for n in SCALES {
                let name = format!("1:{n}");
                if ui.selectable_label(current.0 == name, scale_label(&name)).clicked() {
                    p.scale_pick = Some(n);
                }
            }
        });
        ui.label(crate::tl!("Text height on paper"));
        ui.add(egui::DragValue::new(&mut p.height).speed(0.005).range(0.02..=1.0).suffix(" in"));
        ui.label(egui::RichText::new(format!("= {:.2} ft in the drawing", p.height * current.1)).small().weak());
    });
    ui.label(
        egui::RichText::new(crate::tl!(
            "Points are annotative: their X and labels resize with the drawing scale (status bar or here); the point stays put."
        ))
        .small()
        .weak(),
    );
}

impl Default for PointsState {
    fn default() -> Self {
        PointsState {
            format: 0,
            height: cadcraft_engine::cmd::points::PAPER_HEIGHT,
            scale_pick: None,
            labels: true,
            at_elevation: false,
            text: String::new(),
            file: String::new(),
            status: String::new(),
            slot: None,
            tab: 0,
            add_number: String::new(),
            add_latlong: false,
            add_a: String::new(),
            add_b: String::new(),
            add_elev: String::new(),
            add_desc: String::new(),
            exp_latlong: false,
            exp_selected: false,
            exp_header: true,
        }
    }
}

const FORMATS: [(&str, &str); 3] = [
    ("auto", "Detect from the file"),
    ("pnezd", "Point, Northing, Easting, Elevation, Description"),
    ("pllezd", "Point, Latitude, Longitude, Elevation, Description"),
];

/// Take a file read in the background.
fn poll(app: &mut CadApp) {
    let Some(slot) = &app.points.slot else { return };
    let Some(r) = slot.lock().ok().and_then(|mut g| g.take()) else { return };
    app.points.slot = None;
    match r {
        Ok((name, text)) => {
            let lines = text.lines().filter(|l| !l.trim().is_empty()).count();
            app.points.status = format!("{name}: {lines} lines read. Check the format and press Import.");
            app.points.file = name;
            app.points.text = text;
        }
        Err(e) => app.points.status = e,
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn choose_file(app: &mut CadApp) {
    let Some(pick) = &app.services.pick_open else {
        app.points.status = "No file dialog here: paste the points into the box.".into();
        return;
    };
    let Some(path) = pick() else { return };
    let name = std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().to_string());
    let read = std::fs::metadata(&path)
        .map_err(|e| e.to_string())
        .and_then(|m| if m.len() > MAX_FILE { Err("the file is too large".into()) } else { Ok(()) })
        .and_then(|()| std::fs::read(&path).map_err(|e| e.to_string()))
        .map(|b| String::from_utf8_lossy(&b).into_owned());
    let slot: FileSlot = Arc::new(Mutex::new(Some(read.map(|t| (name, t)).map_err(|e| format!("{path}: {e}")))));
    app.points.slot = Some(slot);
}

#[cfg(target_arch = "wasm32")]
fn choose_file(app: &mut CadApp) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    let slot: FileSlot = Arc::new(Mutex::new(None));
    app.points.slot = Some(slot.clone());
    let put = move |r: Result<(String, String), String>| {
        if let Ok(mut g) = slot.lock() {
            *g = Some(r);
        }
    };
    let Some(document) = web_sys::window().and_then(|w| w.document()) else { return put(Err("no browser document".into())) };
    let Ok(input) = document.create_element("input").map(|e| e.unchecked_into::<web_sys::HtmlInputElement>()) else {
        return put(Err("the browser's file picker is not available".into()));
    };
    input.set_type("file");
    input.set_accept(".csv,.txt,.pnt,.prn,.xyz,.asc");
    let picked = input.clone();
    let on_change = Closure::once(move || {
        let Some(file) = picked.files().and_then(|f| f.get(0)) else { return };
        if file.size() > MAX_FILE as f64 {
            return put(Err(format!("{}: the file is too large", file.name())));
        }
        let name = file.name();
        wasm_bindgen_futures::spawn_local(async move {
            let r = wasm_bindgen_futures::JsFuture::from(file.text())
                .await
                .map_err(|e| format!("{name}: {e:?}"))
                .map(|v| (name.clone(), v.as_string().unwrap_or_default()));
            put(r);
        });
    });
    input.set_onchange(Some(on_change.as_ref().unchecked_ref()));
    on_change.forget();
    input.click();
}

/// Import what's in the box; then show the points.
fn import(app: &mut CadApp) {
    let fmt = FORMATS.get(app.points.format).map_or("auto", |f| f.0);
    let params = json!({
        "text": app.points.text,
        "format": fmt,
        "height": app.points.height,
        "labels": app.points.labels,
        "atElevation": app.points.at_elevation,
    });
    match app.run("pointimport", params) {
        Ok(v) => {
            let n = v.get("imported").and_then(Value::as_u64).unwrap_or(0);
            let skipped = v.get("skippedCount").and_then(Value::as_u64).unwrap_or(0);
            let west = v.get("westAssumed").and_then(Value::as_u64).unwrap_or(0);
            let kind = if v.get("format").and_then(Value::as_str) == Some("pllezd") { "latitude/longitude" } else { "northing/easting" };
            let mut msg = format!("Imported {n} points ({kind}) on layers PNTS, PNT-NO, PNT-ELEV, PNT-DESC.");
            let header_only = skipped == 1 && v.pointer("/skipped/0/line").and_then(Value::as_u64) == Some(1);
            if header_only {
                msg += " (Header line skipped.)";
            } else if skipped > 0 {
                let lines: Vec<String> = v
                    .get("skipped")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().take(5).map(|s| format!("line {}: {}", s["line"], s["reason"].as_str().unwrap_or(""))).collect())
                    .unwrap_or_default();
                msg += &format!(" Skipped {skipped} line(s): {}", lines.join("; "));
            }
            if west > 0 {
                msg += &format!(" {west} longitude(s) had no minus sign and were read as west.");
            }
            // Show the points, with a margin.
            if let Some(b) = v.get("bounds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<_>>())
                && let [x0, y0, x1, y1] = b[..]
                && x0.is_finite()
                && y1.is_finite()
            {
                let f = app.session.doc().map(|d| d.current_anno_scale().factor()).unwrap_or(1.0);
                let pad = ((x1 - x0).max(y1 - y0) * 0.1).max(app.points.height * f * 20.0);
                let _ = app.run("zoom", json!({ "mode": "window", "p1": [x0 - pad, y0 - pad], "p2": [x1 + pad, y1 + pad] }));
            }
            app.session.log.push(msg.clone());
            app.points.status = msg;
        }
        Err(e) => app.points.status = e,
    }
}

pub fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    poll(app);
    if app.points.slot.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    let mut pick = false;
    let mut go = false;
    let has_zone = app.session.doc().ok().and_then(cadcraft_engine::cmd::geo::zone_of).map(|z| z.label());
    let mut add = false;
    let mut pick_in_drawing = false;
    let mut export = false;
    let next = app.session.doc().map(cadcraft_engine::cmd::points::next_number).unwrap_or_default();
    let current_scale = app
        .session
        .doc()
        .map(|d| {
            let s = d.current_anno_scale();
            (s.name.clone(), s.factor())
        })
        .unwrap_or_else(|_| ("1:1".into(), 1.0));
    let selected = app.session.doc().map(|d| cadcraft_engine::cmd::points::survey_points(d, Some(&app.session.selection())).len()).unwrap_or(0);
    let total = app.session.doc().map(|d| cadcraft_engine::cmd::points::survey_points(d, None).len()).unwrap_or(0);
    egui::Window::new(crate::tl!("Survey Points")).id(egui::Id::unique("points_dialog")).open(open).default_width(560.0).collapsible(false).show(
        ctx,
        |ui| {
            ui.horizontal(|ui| {
                for (i, l) in ["Import", "Add", "Export"].iter().enumerate() {
                    if ui.selectable_label(app.points.tab == i, crate::i18n::t(l)).clicked() {
                        app.points.tab = i;
                    }
                }
            });
            ui.separator();
            if app.points.tab == 1 {
                add_tab(app, ui, &next, has_zone.as_deref(), &current_scale, &mut add, &mut pick_in_drawing);
            } else if app.points.tab == 2 {
                export_tab(app, ui, selected, total, has_zone.as_deref(), &mut export);
            } else {
                ui.label(crate::tl!("Format"));
                for (i, (_, label)) in FORMATS.iter().enumerate() {
                    ui.radio_value(&mut app.points.format, i, crate::i18n::t(label));
                }
                ui.label(
                    egui::RichText::new(match &has_zone {
                        Some(z) => format!("Latitude/longitude are converted to {z}."),
                        None => "Latitude/longitude need a Texas State Plane zone (globe button) first.".into(),
                    })
                    .small()
                    .weak(),
                );
                ui.separator();
                scale_rows(ui, &mut app.points, &current_scale);
                ui.checkbox(&mut app.points.labels, crate::tl!("Labels (number, elevation, description)"));
                ui.checkbox(&mut app.points.at_elevation, crate::tl!("Place points at their elevation (3D); otherwise at Z 0"));
                ui.separator();
                ui.horizontal(|ui| {
                    pick = ui.add_enabled(app.points.slot.is_none(), egui::Button::new(crate::tl!("Choose file…"))).clicked();
                    if !app.points.file.is_empty() {
                        ui.label(&app.points.file);
                    }
                });
                ui.label(
                    egui::RichText::new(crate::tl!("…or paste the points here (comma, tab or space separated; a header line is skipped):")).small(),
                );
                egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut app.points.text)
                            .code_editor()
                            .desired_rows(10)
                            .desired_width(f32::INFINITY)
                            .hint_text("101,13841753.50,3120040.18,45.20,IRF 1/2\n102,29.7604,-95.3698,44.10,FENCE COR"),
                    );
                });
                ui.horizontal(|ui| {
                    go = ui.add_enabled(!app.points.text.trim().is_empty(), egui::Button::new(crate::tl!("Import"))).clicked();
                    if ui.button(crate::tl!("Clear")).clicked() {
                        app.points.text.clear();
                        app.points.file.clear();
                        app.points.status.clear();
                    }
                });
            }
            if !app.points.status.is_empty() {
                ui.separator();
                ui.label(egui::RichText::new(&app.points.status).small());
            }
        },
    );
    if pick {
        choose_file(app);
    }
    if go {
        import(app);
    }
    if add {
        add_point(app);
    }
    if pick_in_drawing {
        app.points.status = "Click points in the drawing (or type easting,northing; L for latitude/longitude); Enter ends.".into();
        app.start("pointadd");
    }
    if export {
        export_points(app);
    }
    if let Some(n) = app.points.scale_pick.take() {
        match app.run("pointscale", json!({ "scale": n })) {
            Ok(v) => app.points.status = format!("Drawing scale {}.", scale_label(v.get("name").and_then(Value::as_str).unwrap_or(""))),
            Err(e) => app.points.status = e,
        }
    }
}

fn add_tab(app: &mut CadApp, ui: &mut egui::Ui, next: &str, zone: Option<&str>, current_scale: &(String, f64), add: &mut bool, pick: &mut bool) {
    let p = &mut app.points;
    ui.horizontal(|ui| {
        ui.label(crate::tl!("Point number"));
        ui.add(egui::TextEdit::singleline(&mut p.add_number).desired_width(90.0).hint_text(next));
        ui.label(egui::RichText::new(crate::tl!("(blank: next free number)")).small().weak());
    });
    ui.horizontal(|ui| {
        ui.radio_value(&mut p.add_latlong, false, crate::tl!("Northing / Easting"));
        ui.add_enabled_ui(zone.is_some(), |ui| ui.radio_value(&mut p.add_latlong, true, crate::tl!("Latitude / Longitude")));
    });
    let (la, lb) = if p.add_latlong { ("Latitude", "Longitude") } else { ("Northing", "Easting") };
    egui::Grid::new("add_point_grid").num_columns(2).show(ui, |ui| {
        ui.label(crate::i18n::t(la));
        ui.add(egui::TextEdit::singleline(&mut p.add_a).desired_width(180.0));
        ui.end_row();
        ui.label(crate::i18n::t(lb));
        ui.add(egui::TextEdit::singleline(&mut p.add_b).desired_width(180.0));
        ui.end_row();
        ui.label(crate::tl!("Elevation"));
        ui.add(egui::TextEdit::singleline(&mut p.add_elev).desired_width(110.0).hint_text("optional"));
        ui.end_row();
        ui.label(crate::tl!("Description"));
        ui.add(egui::TextEdit::singleline(&mut p.add_desc).desired_width(260.0));
        ui.end_row();
    });
    scale_rows(ui, p, current_scale);
    ui.horizontal(|ui| {
        *add = ui.add_enabled(!p.add_a.trim().is_empty() && !p.add_b.trim().is_empty(), egui::Button::new(crate::tl!("Add point"))).clicked();
        *pick = ui
            .button(crate::tl!("Pick in drawing…"))
            .on_hover_text(crate::tl!("Click locations; the command line asks for elevation and description. Enter ends."))
            .clicked();
    });
}

fn add_point(app: &mut CadApp) {
    let p = &app.points;
    let (a, b) = (cadcraft_engine::cmd::points::coordinate(&p.add_a), cadcraft_engine::cmd::points::coordinate(&p.add_b));
    let (Some((a, _)), Some((b, _))) = (a, b) else {
        app.points.status = "Type both coordinates as numbers (lat/long may be degrees-minutes-seconds).".into();
        return;
    };
    let mut params = if p.add_latlong { json!({ "lat": a, "lon": b }) } else { json!({ "at": [b, a] }) };
    params["height"] = json!(p.height);
    params["description"] = json!(p.add_desc.trim());
    if !p.add_number.trim().is_empty() {
        params["number"] = json!(p.add_number.trim());
    }
    if let Ok(z) = p.add_elev.trim().parse::<f64>() {
        params["elevation"] = json!(z);
    }
    match app.run("pointadd", params) {
        Ok(v) => {
            app.points.status = format!("Point {} added.", v.get("number").and_then(Value::as_str).unwrap_or(""));
            // Ready for the next one: a fresh number, the same elevation and description.
            app.points.add_number.clear();
            app.points.add_a.clear();
            app.points.add_b.clear();
        }
        Err(e) => app.points.status = e,
    }
}

fn export_tab(app: &mut CadApp, ui: &mut egui::Ui, selected: usize, total: usize, zone: Option<&str>, export: &mut bool) {
    let p = &mut app.points;
    ui.label(crate::tl!("Columns"));
    ui.radio_value(&mut p.exp_latlong, false, crate::tl!("Point, Northing, Easting, Elevation, Description"));
    ui.add_enabled_ui(zone.is_some(), |ui| {
        ui.radio_value(&mut p.exp_latlong, true, crate::tl!("Point, Latitude, Longitude, Elevation, Description"))
    });
    ui.separator();
    ui.radio_value(&mut p.exp_selected, false, format!("{} ({total})", crate::tl!("All survey points")));
    ui.add_enabled_ui(selected > 0, |ui| ui.radio_value(&mut p.exp_selected, true, format!("{} ({selected})", crate::tl!("Selected points only"))));
    ui.checkbox(&mut p.exp_header, crate::tl!("Header row"));
    let n = if p.exp_selected { selected } else { total };
    *export = ui.add_enabled(n > 0, egui::Button::new(crate::tl!("Export CSV…"))).clicked();
    ui.label(egui::RichText::new(crate::tl!("Plain POINT objects export too, numbered P1, P2…")).small().weak());
}

fn export_points(app: &mut CadApp) {
    let p = &app.points;
    let name = if p.exp_latlong { "points-latlong.csv" } else { "points-pnezd.csv" };
    let mut params = json!({ "format": if p.exp_latlong { "pllezd" } else { "pnezd" }, "header": p.exp_header, "name": name });
    if p.exp_selected {
        params["handles"] = json!(app.session.selection().iter().map(|h| h.hex()).collect::<Vec<_>>());
    }
    // The desktop asks where to save; the web downloads the file.
    if !app.services.no_file_system {
        let Some(path) = app.services.pick_save.as_ref().and_then(|pick| pick(name)) else { return };
        params["path"] = json!(path);
    }
    match app.run("pointexport", params) {
        Ok(v) => {
            app.points.status = format!(
                "Exported {} points to {}.",
                v.get("count").and_then(Value::as_u64).unwrap_or(0),
                v.get("name").and_then(Value::as_str).unwrap_or("CSV")
            )
        }
        Err(e) => app.points.status = e,
    }
}
