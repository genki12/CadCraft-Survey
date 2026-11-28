//! Export KMZ window (Insert ▸ Export KMZ…): points, linework or both, everything or the
//! selection, to a Google Earth KMZ through the engine's KMZEXPORT.

use serde_json::{Value, json};

use crate::CadApp;

#[derive(Default)]
pub struct KmzState {
    /// 0 all, 1 points only, 2 linework only.
    pub what: usize,
    pub selected: bool,
    pub status: String,
}

const WHAT: [(&str, &str); 3] = [("all", "Points and linework"), ("points", "Points only"), ("linework", "Linework only (no points)")];

/// Export `what` ("all", "points", "linework") of `handles` (or everything): the desktop asks
/// where to save, the web downloads it. Returns the outcome to show.
pub fn export(app: &mut CadApp, what: &str, handles: Option<Vec<String>>) -> String {
    let name = format!(
        "{}-{what}.kmz",
        app.session
            .state()
            .ok()
            .and_then(|s| s.path.clone())
            .and_then(|p| std::path::Path::new(&p).file_stem().map(|f| f.to_string_lossy().to_string()))
            .unwrap_or_else(|| "drawing".into())
    );
    let mut params = json!({ "what": what, "name": name });
    if let Some(hs) = handles {
        params["handles"] = json!(hs);
    }
    if !app.services.no_file_system {
        match app.services.pick_save.as_ref().and_then(|pick| pick(&name)) {
            Some(path) => params["path"] = json!(path),
            None => return String::new(),
        }
    }
    match app.run("kmzexport", params) {
        Ok(v) => format!(
            "KMZ written: {} point(s), {} line(s) ({}).",
            v.get("points").and_then(Value::as_u64).unwrap_or(0),
            v.get("lines").and_then(Value::as_u64).unwrap_or(0),
            v.get("name").and_then(Value::as_str).unwrap_or("")
        ),
        Err(e) => e,
    }
}

pub fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let zone = app.session.doc().ok().and_then(cadcraft_engine::cmd::geo::zone_of).map(|z| z.label());
    let nsel = app.session.selection().len();
    let mut go = false;
    egui::Window::new(crate::tl!("Export KMZ")).id(egui::Id::unique("kmz_dialog")).open(open).resizable(false).collapsible(false).show(ctx, |ui| {
        let st = &mut app.kmz;
        ui.label(crate::tl!("Export"));
        for (i, (_, label)) in WHAT.iter().enumerate() {
            ui.radio_value(&mut st.what, i, crate::i18n::t(label));
        }
        ui.separator();
        ui.radio_value(&mut st.selected, false, crate::tl!("Everything (layers that are on)"));
        ui.add_enabled_ui(nsel > 0, |ui| ui.radio_value(&mut st.selected, true, format!("{} ({nsel})", crate::tl!("Selected objects only"))));
        if nsel == 0 {
            st.selected = false;
        }
        ui.separator();
        match &zone {
            Some(z) => {
                ui.label(egui::RichText::new(format!("Coordinates from {z}.")).small().weak());
                go = ui.button(crate::tl!("Export KMZ…")).clicked();
            }
            None => {
                ui.label(crate::tl!("Set the drawing's Texas State Plane zone first (globe button)."));
            }
        }
        ui.label(
            egui::RichText::new(crate::tl!("Linework: lines, polylines, arcs, circles, ellipses, splines, in their colours, a folder per layer."))
                .small()
                .weak(),
        );
        if !st.status.is_empty() {
            ui.separator();
            ui.label(egui::RichText::new(&st.status).small());
        }
    });
    if go {
        let what = WHAT.get(app.kmz.what).map_or("all", |w| w.0);
        let hs = app.kmz.selected.then(|| app.session.selection().iter().map(|h| h.hex()).collect());
        let msg = export(app, what, hs);
        if !msg.is_empty() {
            app.kmz.status = msg;
        }
    }
}
