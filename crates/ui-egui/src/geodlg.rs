//! Texas State Plane window (Insert ▸ Texas State Plane…) and the aerial image download behind
//! Insert ▸ Aerial Map. The window sets the drawing's zone (GEOGRAPHICLOCATION), jumps the view
//! to a latitude/longitude and adds an aerial image of the current view (GEOMAP).
//!
//! The image is downloaded off the UI thread: a browser `fetch()` on the web, a `ureq` request on
//! a worker thread on the desktop. The result lands in a shared slot that [`tick`] checks every
//! frame; the bytes then go to the engine's `geomap` command, so undo, layers and draw order are
//! the engine's.

use std::sync::{Arc, Mutex};

use cadcraft_engine::cmd::geo::{SOURCES, zone_of};
use cadcraft_geom::spcs::TEXAS_ZONES;
use serde_json::{Value, json};

use crate::CadApp;

/// Largest image accepted from a server (bytes).
const MAX_BYTES: u64 = 64 << 20;

type Slot = Arc<Mutex<Option<Result<Vec<u8>, String>>>>;

struct Pending {
    slot: Slot,
    bounds: [f64; 4],
    source: &'static str,
}

/// What the window remembers between frames.
pub struct GeoState {
    /// Index into [`SOURCES`].
    pub source: usize,
    /// Longest image side requested.
    pub pixels: u32,
    pub lat: String,
    pub lon: String,
    /// Last outcome, shown in the window and the command line.
    pub status: String,
    pending: Option<Pending>,
}

impl Default for GeoState {
    fn default() -> Self {
        GeoState { source: 0, pixels: 2048, lat: String::new(), lon: String::new(), status: String::new(), pending: None }
    }
}

impl GeoState {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

fn report(app: &mut CadApp, text: String) {
    app.session.log.push(text.clone());
    app.geo.status = text;
}

/// Start downloading an aerial image of the current model view. Returns the request, or the
/// reason nothing was requested.
pub fn start_fetch(app: &mut CadApp) -> Value {
    if app.geo.busy() {
        return json!({ "status": "an aerial image is already downloading" });
    }
    let has_zone = app.session.doc().ok().and_then(zone_of).is_some();
    if !has_zone {
        app.ui.dialog = Some("geo".into());
        report(app, "Aerial map: choose a Texas State Plane zone first.".into());
        return json!({ "status": "no coordinate system" });
    }
    if app.session.layout_space() != cadcraft_doc::Space::Model {
        // Layouts show paper; the aerial goes under the model.
        report(app, "Aerial map: switch to the Model tab first.".into());
        return json!({ "status": "not in model space" });
    }
    let Some(xf) = app.canvas.xf else {
        report(app, "Aerial map: the drawing area is not shown yet.".into());
        return json!({ "status": "no view" });
    };
    let b = xf.world_bounds();
    let bounds = [b.min.x, b.min.y, b.max.x, b.max.y];
    let src = SOURCES.get(app.geo.source).unwrap_or(&SOURCES[0]);
    let req = app.run("geomap.url", json!({ "source": src.id, "bounds": bounds, "pixels": app.geo.pixels }));
    let req = match req {
        Ok(v) => v,
        Err(e) => {
            report(app, format!("Aerial map: {e}"));
            return json!({ "status": e.to_string() });
        }
    };
    let Some(url) = req.get("url").and_then(Value::as_str).map(str::to_string) else { return json!({ "status": "no url" }) };
    let slot: Slot = Arc::new(Mutex::new(None));
    fetch(url, slot.clone());
    app.geo.pending = Some(Pending { slot, bounds, source: src.id });
    report(app, format!("Aerial map: downloading from {}…", src.label));
    req
}

/// Attach a finished download. Runs every frame.
pub fn tick(app: &mut CadApp, ctx: &egui::Context) {
    let Some(p) = &app.geo.pending else { return };
    let done = p.slot.lock().ok().and_then(|mut g| g.take());
    let Some(result) = done else {
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        return;
    };
    let Some(p) = app.geo.pending.take() else { return };
    let text = match result {
        Ok(bytes) if is_image(&bytes) => {
            let data = cadcraft_engine::cmd::file::base64_encode(&bytes);
            match app.run("geomap", json!({ "data": data, "bounds": p.bounds, "source": p.source })) {
                Ok(v) => format!("Aerial map added on layer AERIAL. {}", v.get("credit").and_then(Value::as_str).unwrap_or_default()),
                Err(e) => format!("Aerial map: {e}"),
            }
        }
        // ArcGIS answers some errors with a JSON body and status 200.
        Ok(bytes) => format!("Aerial map: the server sent no image ({})", String::from_utf8_lossy(&bytes[..bytes.len().min(160)])),
        Err(e) => format!("Aerial map: download failed: {e}"),
    };
    report(app, text);
    ctx.request_repaint();
}

fn is_image(b: &[u8]) -> bool {
    b.starts_with(&[0xFF, 0xD8, 0xFF]) || b.starts_with(&[0x89, b'P', b'N', b'G'])
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch(url: String, slot: Slot) {
    std::thread::spawn(move || {
        let r = ureq::get(&url)
            .call()
            .map_err(|e| e.to_string())
            .and_then(|mut resp| resp.body_mut().with_config().limit(MAX_BYTES).read_to_vec().map_err(|e| e.to_string()));
        if let Ok(mut g) = slot.lock() {
            *g = Some(r);
        }
    });
}

#[cfg(target_arch = "wasm32")]
fn fetch(url: String, slot: Slot) {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    wasm_bindgen_futures::spawn_local(async move {
        let r: Result<Vec<u8>, String> = async {
            let window = web_sys::window().ok_or("no window")?;
            let resp = JsFuture::from(window.fetch_with_str(&url)).await.map_err(|e| format!("{e:?}"))?;
            let resp: web_sys::Response = resp.dyn_into().map_err(|_| "not a response".to_string())?;
            if !resp.ok() {
                return Err(format!("HTTP {}", resp.status()));
            }
            let buf = JsFuture::from(resp.array_buffer().map_err(|e| format!("{e:?}"))?).await.map_err(|e| format!("{e:?}"))?;
            let bytes = js_sys::Uint8Array::new(&buf);
            if u64::from(bytes.length()) > MAX_BYTES {
                return Err("image too large".into());
            }
            Ok(bytes.to_vec())
        }
        .await;
        if let Ok(mut g) = slot.lock() {
            *g = Some(r);
        }
    });
}

/// The Texas State Plane window.
pub fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let current = app.session.doc().ok().and_then(zone_of);
    let mut action: Option<(&'static str, Value)> = None;
    let mut goto = false;
    let mut aerial = false;
    egui::Window::new(crate::tl!("Texas State Plane")).id(egui::Id::unique("geo_dialog")).open(open).resizable(false).collapsible(false).show(
        ctx,
        |ui| {
            ui.heading(crate::tl!("Coordinate system"));
            let shown = current.map_or_else(|| crate::tl!("None").to_string(), |z| z.label());
            craft_ui::ComboBox::from_id_salt("geo_zone").width(330.0).selected_text(shown).show_ui(ui, |ui| {
                if ui.selectable_label(current.is_none(), crate::tl!("None")).clicked() {
                    action = Some(("geographiclocation", json!({ "clear": true })));
                }
                for z in &TEXAS_ZONES {
                    if ui.selectable_label(current.is_some_and(|c| c.epsg == z.epsg), z.label()).clicked() {
                        action = Some(("geographiclocation", json!({ "epsg": z.epsg })));
                    }
                }
            });
            ui.label(
                egui::RichText::new(crate::tl!(
                    "Drawing units are US survey feet: X is the zone's easting and Y its northing. Properties shows latitude and longitude."
                ))
                .small(),
            );
            ui.separator();
            ui.heading(crate::tl!("Go to latitude/longitude"));
            ui.add_enabled_ui(current.is_some(), |ui| {
                ui.horizontal(|ui| {
                    ui.label(crate::tl!("Lat"));
                    ui.add(egui::TextEdit::singleline(&mut app.geo.lat).desired_width(110.0).hint_text("29.7604"));
                    ui.label(crate::tl!("Long"));
                    ui.add(egui::TextEdit::singleline(&mut app.geo.lon).desired_width(110.0).hint_text("-95.3698"));
                    goto = ui.button(crate::tl!("Go")).clicked();
                });
            });
            ui.separator();
            ui.heading(crate::tl!("Aerial map"));
            ui.add_enabled_ui(current.is_some(), |ui| {
                for (i, s) in SOURCES.iter().enumerate() {
                    ui.radio_value(&mut app.geo.source, i, s.label);
                }
                ui.horizontal(|ui| {
                    ui.label(crate::tl!("Image size"));
                    for px in [1024_u32, 2048, 4000] {
                        ui.radio_value(&mut app.geo.pixels, px, format!("{px} px"));
                    }
                });
                let busy = app.geo.busy();
                aerial = ui.add_enabled(!busy, egui::Button::new(crate::tl!("Add aerial for current view"))).clicked();
                if busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(crate::tl!("Downloading…"));
                    });
                }
                if let Some(s) = SOURCES.get(app.geo.source) {
                    ui.label(egui::RichText::new(s.credit).small().weak());
                }
            });
            if !app.geo.status.is_empty() {
                ui.separator();
                ui.label(egui::RichText::new(&app.geo.status).small());
            }
        },
    );
    if let Some((c, p)) = action
        && let Err(e) = app.run(c, p)
    {
        app.geo.status = e.to_string();
    }
    if goto {
        let (lat, lon) = (app.geo.lat.trim().parse::<f64>(), app.geo.lon.trim().parse::<f64>());
        match (lat, lon) {
            (Ok(lat), Ok(lon)) => match app.run("geopoint", json!({ "lat": lat, "lon": lon })) {
                Ok(v) => {
                    let pt = v.get("point").cloned().unwrap_or(Value::Null);
                    // About 1,000 ft of drawing on screen: a city block or two.
                    match app.run("zoom", json!({ "mode": "center", "center": pt, "height": 1000.0 })) {
                        Ok(_) => app.geo.status = format!("View centred on {lat}, {lon}."),
                        Err(e) => app.geo.status = e.to_string(),
                    }
                }
                Err(e) => app.geo.status = e.to_string(),
            },
            _ => app.geo.status = crate::tl!("Type latitude and longitude as decimal degrees (west is negative).").to_string(),
        }
    }
    if aerial {
        start_fetch(app);
    }
}
