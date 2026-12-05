//! Surface window (Survey ▸ Surface): the TIN wireframe and contours from the drawing's survey
//! points, cut/fill volumes against a plane or a second surface, and the surface's elevation at a
//! point — all through the engine's `tin`, `contour`, `surfvol` and `tinelev` commands. The
//! selected polylines can be forced in as breaklines (ridges, curbs, streams).

use serde_json::{Value, json};

use crate::CadApp;

pub struct SurfaceState {
    /// 0 Surface (TIN + contours), 1 Volume.
    pub tab: usize,
    /// Surface tab: draw the wireframe, group the results, use the selected polylines as
    /// breaklines, the contour interval, index cadence, labels, spacing and paper height.
    pub wireframe: bool,
    pub group: bool,
    pub breaklines: bool,
    pub interval: f64,
    pub index: u64,
    pub labels: bool,
    pub spacing: f64,
    pub height: f64,
    /// Volume tab: a reference plane (with its elevation) or a second surface pasted as points,
    /// and the grid cells per side for the second surface.
    pub plane: bool,
    pub plane_z: f64,
    pub to_text: String,
    pub grid: u64,
    /// Elevation query: easting and northing as typed.
    pub query_x: String,
    pub query_y: String,
    pub status: String,
}

impl Default for SurfaceState {
    fn default() -> Self {
        SurfaceState {
            tab: 0,
            wireframe: true,
            group: true,
            breaklines: false,
            interval: 2.0,
            index: 5,
            labels: true,
            spacing: 250.0,
            height: 0.1,
            plane: true,
            plane_z: 0.0,
            to_text: String::new(),
            grid: 100,
            query_x: String::new(),
            query_y: String::new(),
            status: String::new(),
        }
    }
}

/// The selected polylines as breakline polylines: `[[[x, y], ...], ...]`, one list per selected
/// polyline (arcs and splines are skipped — a breakline is a ridge, a curb, a stream: straight
/// runs between survey points).
fn selection_breaklines(app: &CadApp) -> Option<Value> {
    let d = app.session.doc().ok()?;
    let sel = app.session.selection();
    let mut lines: Vec<Value> = Vec::new();
    for e in d.model.iter() {
        if !sel.contains(&e.handle) {
            continue;
        }
        let cadcraft_engine::doc::EntityKind::LwPolyline(p) = &e.kind else { continue };
        let verts: Vec<Value> = p.vertices.iter().map(|v| json!([v.p.x, v.p.y])).collect();
        if verts.len() >= 2 {
            lines.push(json!(verts));
        }
    }
    (!lines.is_empty()).then_some(json!(lines))
}

/// The common surface parameters (breaklines when asked for and selected).
fn surface_params(app: &CadApp, st: &SurfaceState) -> Value {
    let mut p = json!({ "group": st.group });
    if st.breaklines
        && let Some(bl) = selection_breaklines(app)
    {
        p["breaklines"] = bl;
    }
    p
}

/// `v` with thousands separators and `dec` decimals (1234.567 → "1,234.57").
fn num(v: f64, dec: usize) -> String {
    if !v.is_finite() {
        return format!("{v}");
    }
    let s = format!("{v:.dec$}");
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), format!(".{f}")),
        None => (s, String::new()),
    };
    let (neg, digits) = match int.strip_prefix('-') {
        Some(d) => (true, d.to_string()),
        None => (false, int),
    };
    let n = digits.len();
    let mut grouped = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (n - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{}{grouped}{frac}", if neg { "-" } else { "" })
}

/// Zoom to a result's bounds with a margin, like the point import does.
fn zoom_to(app: &mut CadApp, v: &Value) {
    let Some(b) = v.get("bounds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect::<Vec<_>>()) else {
        return;
    };
    if b.len() != 4 {
        return;
    }
    let [x0, y0, x1, y1] = [b[0], b[1], b[2], b[3]];
    if !x0.is_finite() || !y1.is_finite() {
        return;
    }
    let pad = ((x1 - x0).max(y1 - y0) * 0.1).max(1.0);
    let _ = app.run("zoom", json!({ "mode": "window", "p1": [x0 - pad, y0 - pad], "p2": [x1 + pad, y1 + pad] }));
}

fn build_tin(app: &mut CadApp) {
    let st = &app.surface;
    let mut params = surface_params(app, st);
    params["wireframe"] = json!(st.wireframe);
    match app.run("tin", params) {
        Ok(v) => {
            let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
            let f = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            app.surface.status = format!(
                "TIN: {} points, {} triangles, {} sq ft ({} acres), elevations {}–{} ft, {} drawn on TIN.",
                n("points"),
                n("triangles"),
                num(f("area"), 0),
                num(f("areaAcres"), 2),
                num(f("minElev"), 2),
                num(f("maxElev"), 2),
                n("drawn"),
            );
            zoom_to(app, &v);
        }
        Err(e) => app.surface.status = e,
    }
}

fn draw_contours(app: &mut CadApp) {
    let st = &app.surface;
    let mut params = surface_params(app, st);
    params["interval"] = json!(st.interval);
    params["index"] = json!(st.index);
    params["labels"] = json!(st.labels);
    params["labelSpacing"] = json!(st.spacing);
    params["labelHeight"] = json!(st.height);
    match app.run("contour", params) {
        Ok(v) => {
            let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
            let f = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            let mut msg = format!(
                "{} contours ({} index), {} labels, {} ft of line at a {} ft interval.",
                n("contours"),
                n("indexContours"),
                n("labels"),
                num(f("length"), 0),
                f("interval"),
            );
            if v.get("truncated").and_then(Value::as_bool).unwrap_or(false) {
                msg = format!("{msg} Stopped at the limit: raise the interval or narrow the range.");
            }
            app.surface.status = msg;
            zoom_to(app, &v);
        }
        Err(e) => app.surface.status = e,
    }
}

/// Pasted points for the second surface: `x y z`, `x,y,z` or tab separated, one point per line.
fn parse_points(text: &str) -> Result<Vec<[f64; 3]>, String> {
    let mut out: Vec<[f64; 3]> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let nums: Vec<f64> = line.replace(',', " ").split_whitespace().filter_map(|s| s.parse().ok()).collect();
        if nums.len() != 3 {
            return Err(format!("line {}: expected x y z (three numbers), found {}.", i + 1, nums.len()));
        }
        out.push([nums[0], nums[1], nums[2]]);
    }
    if out.len() < 3 {
        return Err("paste at least 3 points, one x y z per line.".into());
    }
    if out.len() > 10_000 {
        return Err("at most 10,000 points.".into());
    }
    Ok(out)
}

fn compute_volume(app: &mut CadApp) {
    let st = &app.surface;
    let params = if st.plane {
        json!({ "plane": st.plane_z })
    } else {
        match parse_points(&st.to_text) {
            Ok(pts) => json!({ "to": pts, "grid": st.grid }),
            Err(e) => {
                app.surface.status = e;
                return;
            }
        }
    };
    match app.run("surfvol", params) {
        Ok(v) => {
            let cy = |k: &str| v.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            let ac = v.get("areaAcres").and_then(Value::as_f64).unwrap_or(0.0);
            let avg = |k: &str| match v.get(k).and_then(Value::as_f64) {
                Some(a) if a.is_finite() => format!(", average {} ft", num(a, 2)),
                _ => String::new(),
            };
            let net = cy("netCy");
            app.surface.status = format!(
                "{} over {} acres: cut {} cy{}, fill {} cy{}, net {} cy ({} of fill).",
                if v.get("method").and_then(Value::as_str) == Some("exact") { "Exact volume" } else { "Grid volume" },
                num(ac, 2),
                num(cy("cutCy"), 1),
                avg("avgCut"),
                num(cy("fillCy"), 1),
                avg("avgFill"),
                num(net.abs(), 1),
                if net >= 0.0 { "cut" } else { "fill" },
            );
        }
        Err(e) => app.surface.status = e,
    }
}

fn query_elevation(app: &mut CadApp) {
    let st = &app.surface;
    let (Ok(x), Ok(y)) = (st.query_x.trim().parse::<f64>(), st.query_y.trim().parse::<f64>()) else {
        app.surface.status = "Type the point's easting and northing as numbers.".into();
        return;
    };
    match app.run("tinelev", json!({ "at": [x, y] })) {
        Ok(v) => {
            app.surface.status = format!(
                "Surface elevation at ({}, {}): {} ft.",
                num(x, 2),
                num(y, 2),
                num(v.get("elevation").and_then(Value::as_f64).unwrap_or(0.0), 2)
            );
        }
        Err(e) => app.surface.status = e,
    }
}

pub fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let npts = app.session.doc().map(|d| cadcraft_engine::cmd::points::survey_points(d, None).len()).unwrap_or(0);
    let nsel = app.session.selection().len();
    let mut tin_go = false;
    let mut contour_go = false;
    let mut vol_go = false;
    let mut query_go = false;
    egui::Window::new(crate::tl!("Surface")).id(egui::Id::unique("surface_dialog")).open(open).default_width(470.0).collapsible(false).show(
        ctx,
        |ui| {
            ui.horizontal(|ui| {
                for (i, l) in ["Surface", "Volume"].iter().enumerate() {
                    if ui.selectable_label(app.surface.tab == i, crate::i18n::t(l)).clicked() {
                        app.surface.tab = i;
                    }
                }
            });
            ui.separator();
            if app.surface.tab == 0 {
                surface_tab(app, ui, npts, nsel, &mut tin_go, &mut contour_go, &mut query_go);
            } else {
                volume_tab(app, ui, &mut vol_go);
            }
            if !app.surface.status.is_empty() {
                ui.separator();
                ui.label(egui::RichText::new(&app.surface.status).small());
            }
        },
    );
    if tin_go {
        build_tin(app);
    }
    if contour_go {
        draw_contours(app);
    }
    if vol_go {
        compute_volume(app);
    }
    if query_go {
        query_elevation(app);
    }
}

fn surface_tab(app: &mut CadApp, ui: &mut egui::Ui, npts: usize, nsel: usize, tin_go: &mut bool, contour_go: &mut bool, query_go: &mut bool) {
    let st = &mut app.surface;
    let intro: String = if npts == 0 {
        crate::tl!("No survey points in the drawing yet: import them first (Survey ▸ Survey Data ▸ Import Points...).").to_string()
    } else {
        crate::tf!("The surface is built from the drawing's {n} survey points. Edit a point and run it again for the new surface.", n = npts)
    };
    ui.label(egui::RichText::new(intro).small().weak());
    ui.checkbox(&mut st.wireframe, crate::tl!("Draw the TIN wireframe (triangles on layer TIN)"));
    ui.checkbox(&mut st.group, crate::tl!("Put the results in a group"));
    ui.add_enabled_ui(nsel > 0, |ui| {
        ui.checkbox(&mut st.breaklines, crate::tf!("Use the selected polylines as breaklines ({n} selected)", n = nsel));
    });
    ui.separator();
    ui.strong(crate::tl!("Contours"));
    ui.horizontal(|ui| {
        ui.label(crate::tl!("Interval"));
        ui.add(egui::DragValue::new(&mut st.interval).speed(0.5).range(0.01..=10_000.0).suffix(" ft"));
    });
    ui.horizontal(|ui| {
        ui.label(crate::tl!("Index contour every"));
        ui.add(egui::DragValue::new(&mut st.index).range(0..=100).suffix(crate::tl!(" intervals (0 = off)")));
        let label = ui.label(crate::tl!("heavier line on CONTOUR-INDEX"));
        label.on_hover_text(crate::tl!("Index contours get a heavier lineweight and their own layer."));
    });
    ui.checkbox(&mut st.labels, crate::tl!("Elevation labels along the contours"));
    ui.add_enabled_ui(st.labels, |ui| {
        ui.horizontal(|ui| {
            ui.label(crate::tl!("Label spacing"));
            ui.add(egui::DragValue::new(&mut st.spacing).speed(10.0).range(1.0..=100_000.0).suffix(" ft"));
            ui.label(crate::tl!("Height on paper"));
            ui.add(egui::DragValue::new(&mut st.height).speed(0.005).range(0.02..=2.0).suffix(" in"));
        });
    });
    ui.separator();
    ui.horizontal(|ui| {
        *tin_go =
            ui.button(crate::tl!("Build TIN")).on_hover_text(crate::tl!("Triangulate the points and draw the wireframe (command TIN)")).clicked();
        *contour_go = ui
            .add_enabled(npts >= 3, egui::Button::new(crate::tl!("Draw Contours")))
            .on_hover_text(crate::tl!("Contour the surface at the interval above (command CONTOUR)"))
            .clicked();
    });
    ui.separator();
    ui.horizontal(|ui| {
        ui.strong(crate::tl!("Elevation at"));
        ui.add(egui::TextEdit::singleline(&mut st.query_x).desired_width(110.0).hint_text("easting"));
        ui.add(egui::TextEdit::singleline(&mut st.query_y).desired_width(110.0).hint_text("northing"));
        *query_go =
            ui.button(crate::tl!("Query")).on_hover_text(crate::tl!("The surface's interpolated elevation there (command TINELEV)")).clicked();
    });
}

fn volume_tab(app: &mut CadApp, ui: &mut egui::Ui, vol_go: &mut bool) {
    let st = &mut app.surface;
    ui.label(
        egui::RichText::new(crate::tl!(
            "Cut and fill between the surface (the drawing's survey points) and a reference: a plane at an elevation, or a second surface you paste in."
        ))
        .small()
        .weak(),
    );
    ui.radio_value(&mut st.plane, true, crate::tl!("Reference plane at an elevation"));
    ui.add_enabled_ui(st.plane, |ui| {
        ui.horizontal(|ui| {
            ui.label(crate::tl!("Elevation"));
            ui.add(egui::DragValue::new(&mut st.plane_z).speed(0.5).range(-100_000.0..=100_000.0).suffix(" ft"));
        });
    });
    ui.radio_value(&mut st.plane, false, crate::tl!("Second surface (pasted points)"));
    ui.add_enabled_ui(!st.plane, |ui| {
        ui.label(egui::RichText::new(crate::tl!("One point per line: x y z (easting northing elevation); # lines are ignored.")).small().weak());
        egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut st.to_text)
                    .code_editor()
                    .desired_rows(7)
                    .desired_width(f32::INFINITY)
                    .hint_text("3120040.18 13841753.50 45.20\n3120100.00 13841800.00 44.10"),
            );
        });
        ui.horizontal(|ui| {
            ui.label(crate::tl!("Grid cells per side"));
            ui.add(egui::DragValue::new(&mut st.grid).range(16..=400));
            ui.label(egui::RichText::new(crate::tl!("(more cells: finer, slower)")).small().weak());
        });
    });
    ui.separator();
    *vol_go = ui.button(crate::tl!("Compute Volume")).on_hover_text(crate::tl!("Cut and fill in cubic and cubic yards (command SURFVOL)")).clicked();
}
