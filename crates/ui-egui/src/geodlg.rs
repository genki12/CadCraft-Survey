//! Texas State Plane window (Insert ▸ Texas State Plane…) and the aerial image download behind
//! Insert ▸ Aerial Map. The window sets the drawing's zone (GEOGRAPHICLOCATION), jumps the view
//! to a latitude/longitude and adds an aerial image of the current view (GEOMAP).
//!
//! The image is downloaded off the UI thread: a browser `fetch()` on the web, a `ureq` request on
//! a worker thread on the desktop. The result lands in a shared slot that [`tick`] checks every
//! frame; the bytes then go to the engine's `geomap` command, so undo, layers and draw order are
//! the engine's.

use std::collections::HashMap;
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
    /// Grid northing and easting typed to go to (US survey feet in the zone).
    pub north: String,
    pub east: String,
    /// Last outcome, shown in the window and the command line.
    pub status: String,
    pending: Option<Pending>,
    /// Live aerial background under a geolocated drawing's model view (on by default).
    pub live: bool,
    /// Live background tiles by source, level and position.
    tiles: HashMap<TileKey, Tile>,
    /// Frames painted, to let go of the tiles unused longest.
    frame: u64,
    /// The live background's last problem, shown in the window.
    pub live_status: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TileKey {
    source: usize,
    z: u8,
    x: u32,
    y: u32,
}

enum Tile {
    Loading(Slot),
    /// The texture and the frame it was last drawn in.
    Ready(egui::TextureHandle, u64),
    Failed,
}

impl Default for GeoState {
    fn default() -> Self {
        GeoState {
            source: 0,
            pixels: 2048,
            lat: String::new(),
            lon: String::new(),
            north: String::new(),
            east: String::new(),
            status: String::new(),
            pending: None,
            live: true,
            tiles: HashMap::new(),
            frame: 0,
            live_status: String::new(),
        }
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

/// Move and rewrite every line label after the linework changed.
pub fn update_line_labels(app: &mut CadApp) -> Value {
    let text = match app.run("linelabel.update", json!({})) {
        Ok(v) => format!(
            "Line labels: {} updated, {} removed (their object was gone).",
            v.get("updated").and_then(Value::as_u64).unwrap_or(0),
            v.get("removed").and_then(Value::as_u64).unwrap_or(0)
        ),
        Err(e) => e,
    };
    report(app, text);
    Value::Null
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
    let mut goto_ne = false;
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
            ui.heading(crate::tl!("Go to coordinates"));
            ui.add_enabled_ui(current.is_some(), |ui| {
                // Fixed widths so the two rows line up and the numbers stay readable.
                let label = |ui: &mut egui::Ui, t: &str| ui.add_sized([58.0, 20.0], egui::Label::new(crate::i18n::t(t)));
                let field =
                    |ui: &mut egui::Ui, v: &mut String, hint: &str| ui.add_sized([118.0, 20.0], egui::TextEdit::singleline(v).hint_text(hint));
                ui.horizontal(|ui| {
                    label(ui, "Northing");
                    field(ui, &mut app.geo.north, "13841700.00");
                    label(ui, "Easting");
                    field(ui, &mut app.geo.east, "3120000.00");
                    goto_ne = ui
                        .button(crate::tl!("Go"))
                        .on_hover_text(crate::tl!("Centre the view on this northing and easting (US survey feet in the zone)"))
                        .clicked();
                });
                ui.horizontal(|ui| {
                    label(ui, "Lat");
                    field(ui, &mut app.geo.lat, "29.7604");
                    label(ui, "Long");
                    field(ui, &mut app.geo.lon, "-95.3698");
                    goto = ui.button(crate::tl!("Go")).on_hover_text(crate::tl!("Centre the view on this latitude and longitude")).clicked();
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
                aerial = ui
                    .add_enabled(!busy, egui::Button::new(crate::tl!("Place aerial image in drawing (for plotting)")))
                    .on_hover_text(crate::tl!("Adds a picture of the current view as an image object on layer AERIAL."))
                    .clicked();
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
                    if let Some([e, n]) = pt.as_array().map(|a| [a.first().and_then(Value::as_f64), a.get(1).and_then(Value::as_f64)]) {
                        app.geo.north = n.map(|n| format!("{n:.2}")).unwrap_or_default();
                        app.geo.east = e.map(|e| format!("{e:.2}")).unwrap_or_default();
                    }
                    go_to(app, pt, format!("View centred on {lat}, {lon}."));
                }
                Err(e) => app.geo.status = e.to_string(),
            },
            _ => app.geo.status = crate::tl!("Type latitude and longitude as decimal degrees (west is negative).").to_string(),
        }
    }
    if goto_ne {
        match (grid_number(&app.geo.north), grid_number(&app.geo.east)) {
            (Some(n), Some(e)) => {
                if let Ok(v) = app.run("geopoint", json!({ "point": [e, n] })) {
                    app.geo.lat = v.get("lat").and_then(Value::as_f64).map(|x| format!("{x:.8}")).unwrap_or_default();
                    app.geo.lon = v.get("lon").and_then(Value::as_f64).map(|x| format!("{x:.8}")).unwrap_or_default();
                }
                go_to(app, json!([e, n]), format!("View centred on N {n:.2}, E {e:.2}."));
            }
            _ => app.geo.status = crate::tl!("Type the northing and easting in US survey feet, e.g. 13841700.00 and 3120000.00.").to_string(),
        }
    }
    if aerial {
        start_fetch(app);
    }
}

/// A grid coordinate as typed: digits with optional thousands commas, spaces or a trailing ' or ft.
fn grid_number(t: &str) -> Option<f64> {
    let t: String = t.trim().trim_end_matches("ft").trim_end_matches('\'').chars().filter(|c| !matches!(c, ',' | ' ')).collect();
    t.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Centre the view on drawing point `pt` with about 1,000 ft on screen (a city block or two).
fn go_to(app: &mut CadApp, pt: Value, done: String) {
    app.geo.status = match app.run("zoom", json!({ "mode": "center", "center": pt, "height": 1000.0 })) {
        Ok(_) => done,
        Err(e) => e.to_string(),
    };
}

/// Toggle the live aerial background (Insert ▸ Live Aerial Background, the toolbar's aerial button).
pub fn toggle_live(app: &mut CadApp) -> Value {
    app.geo.live = !app.geo.live;
    let has_zone = app.session.doc().ok().and_then(zone_of).is_some();
    let text = match (app.geo.live, has_zone) {
        (true, true) => "Live aerial background on.",
        (true, false) => "Live aerial background on: choose a Texas State Plane zone to see it.",
        (false, _) => "Live aerial background off.",
    };
    if app.geo.live && !has_zone {
        app.ui.dialog = Some("geo".into());
    }
    report(app, text.into());
    json!({ "live": app.geo.live })
}

/// Most tiles kept (textures); the ones unused longest go first.
const MAX_TILES: usize = 500;
/// Most tile downloads at once.
const MAX_LOADING: usize = 12;
/// Most tiles drawn for one view (the level is lowered until the view needs no more).
const MAX_VIEW_TILES: usize = 160;
/// Sub-squares per tile side when warping a tile from Web Mercator into the zone.
const WARP: usize = 4;
/// Ground metres per pixel of a level-0 Web Mercator tile at the equator.
const MERC_M_PER_PX: f64 = 156_543.033_928;

/// Web Mercator tile coordinates (fractional) of a latitude/longitude at level `z`.
fn merc(lat: f64, lon: f64, z: u8) -> (f64, f64) {
    let n = f64::from(1u32 << z);
    let phi = lat.to_radians();
    ((lon + 180.0) / 360.0 * n, (1.0 - (phi.tan() + 1.0 / phi.cos()).ln() / std::f64::consts::PI) / 2.0 * n)
}

/// Latitude/longitude of Web Mercator tile coordinates at level `z`.
fn unmerc(x: f64, y: f64, z: u8) -> (f64, f64) {
    let n = f64::from(1u32 << z);
    let lat = (std::f64::consts::PI * (1.0 - 2.0 * y / n)).sinh().atan().to_degrees();
    (lat, x / n * 360.0 - 180.0)
}

/// Draw tile texture `tex` over tile (`z`, `x`, `y`), using its `uv` part, warped into the zone.
fn draw_tile(p: &egui::Painter, xf: &crate::canvas::Xf, zone: &cadcraft_geom::spcs::Zone, tex: egui::TextureId, k: TileKey, uv: egui::Rect) {
    let mut mesh = egui::Mesh::with_texture(tex);
    for j in 0..=WARP {
        for i in 0..=WARP {
            let (fx, fy) = (i as f64 / WARP as f64, j as f64 / WARP as f64);
            let (lat, lon) = unmerc(f64::from(k.x) + fx, f64::from(k.y) + fy, k.z);
            let Some((e, n)) = zone.forward(lat, lon) else { return };
            let pos = xf.to_screen(cadcraft_geom::Vec2::new(e, n));
            let uvp = egui::pos2(uv.min.x + uv.width() * fx as f32, uv.min.y + uv.height() * fy as f32);
            mesh.vertices.push(egui::epaint::Vertex { pos, uv: uvp, color: egui::Color32::WHITE });
        }
    }
    let row = (WARP + 1) as u32;
    for j in 0..WARP as u32 {
        for i in 0..WARP as u32 {
            let a = j * row + i;
            mesh.indices.extend_from_slice(&[a, a + 1, a + row, a + 1, a + row + 1, a + row]);
        }
    }
    p.add(egui::Shape::mesh(mesh));
}

/// Paint the live aerial background under the model view `xf`: Web Mercator tiles from the chosen
/// source, fetched as the view needs them and warped into the drawing's zone. A tile still
/// loading shows a part of a coarser tile already here.
pub fn paint_live(app: &mut CadApp, painter: &egui::Painter, xf: &crate::canvas::Xf, ctx: &egui::Context) {
    if !app.geo.live {
        return;
    }
    let Some(zone) = app.session.doc().ok().and_then(zone_of) else { return };
    if zone.datum != cadcraft_geom::spcs::Datum::Nad83 {
        app.geo.live_status = "Live aerial needs a NAD83 zone (map tiles are on WGS 84); use Place aerial image for NAD27.".into();
        return;
    }
    let source = app.geo.source.min(SOURCES.len() - 1);
    let src = &SOURCES[source];
    app.geo.frame += 1;
    let frame = app.geo.frame;
    poll_tiles(app, ctx);
    // The view's extent in latitude/longitude (corners and edge midpoints).
    let vb = xf.world_bounds();
    let (mut lat0, mut lat1, mut lon0, mut lon1) = (90.0_f64, -90.0_f64, 180.0_f64, -180.0_f64);
    for (fx, fy) in [(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (0.0, 0.5), (1.0, 0.5), (0.0, 1.0), (0.5, 1.0), (1.0, 1.0)] {
        let (e, n) = (vb.min.x + (vb.max.x - vb.min.x) * fx, vb.min.y + (vb.max.y - vb.min.y) * fy);
        let Some((lat, lon)) = zone.inverse(e, n) else { return };
        (lat0, lat1, lon0, lon1) = (lat0.min(lat), lat1.max(lat), lon0.min(lon), lon1.max(lon));
    }
    // Far outside Texas (the origin of an empty drawing, a huge zoom-out): nothing to fetch.
    if !(lat0 > 20.0 && lat1 < 42.0 && lon0 > -112.0 && lon1 < -88.0) {
        return;
    }
    // Level: a tile pixel per screen pixel, no deeper than the source has.
    let want_m = cadcraft_geom::spcs::US_FOOT / (xf.scale * f64::from(ctx.pixels_per_point()));
    let lat_mid = ((lat0 + lat1) / 2.0).to_radians();
    let ideal = (MERC_M_PER_PX * lat_mid.cos() / want_m.max(1e-9)).log2().ceil();
    let mut z = if ideal.is_finite() { ideal.clamp(3.0, f64::from(src.tile_max_z)) as u8 } else { 3 };
    let range = |z: u8| {
        let (x0, y0) = merc(lat1, lon0, z);
        let (x1, y1) = merc(lat0, lon1, z);
        let max = (1u32 << z) - 1;
        let c = |v: f64| (v.floor().max(0.0) as u32).min(max);
        (c(x0), c(y0), c(x1), c(y1))
    };
    let (mut x0, mut y0, mut x1, mut y1) = range(z);
    while z > 3 && ((x1 - x0 + 1) as usize) * ((y1 - y0 + 1) as usize) > MAX_VIEW_TILES {
        z -= 1;
        (x0, y0, x1, y1) = range(z);
    }
    let clip = painter.with_clip_rect(xf.rect);
    let full = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    let mut loading = app.geo.tiles.values().filter(|t| matches!(t, Tile::Loading(_))).count();
    for y in y0..=y1 {
        for x in x0..=x1 {
            let k = TileKey { source, z, x, y };
            match app.geo.tiles.get_mut(&k) {
                Some(Tile::Ready(tex, used)) => {
                    *used = frame;
                    draw_tile(&clip, xf, zone, tex.id(), k, full);
                    continue;
                }
                Some(_) => {}
                None if loading < MAX_LOADING => {
                    let slot: Slot = Arc::new(Mutex::new(None));
                    fetch(format!("{}/{z}/{y}/{x}", src.tiles), slot.clone());
                    app.geo.tiles.insert(k, Tile::Loading(slot));
                    loading += 1;
                }
                None => {}
            }
            // Meanwhile, the matching part of the nearest coarser tile we have.
            for up in 1..=6u8 {
                let Some(pz) = z.checked_sub(up) else { break };
                let pk = TileKey { source, z: pz, x: x >> up, y: y >> up };
                if let Some(Tile::Ready(tex, used)) = app.geo.tiles.get_mut(&pk) {
                    *used = frame;
                    let s = 1.0 / f32::from(1u16 << up);
                    let mask = (1u32 << up) - 1;
                    let min = egui::pos2((x & mask) as f32 * s, (y & mask) as f32 * s);
                    draw_tile(&clip, xf, zone, tex.id(), k, egui::Rect::from_min_size(min, egui::vec2(s, s)));
                    break;
                }
            }
        }
    }
    if loading > 0 {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    // Keep texture memory bounded: let go of the tiles unused longest.
    if app.geo.tiles.len() > MAX_TILES {
        let mut old: Vec<(u64, TileKey)> = app
            .geo
            .tiles
            .iter()
            .filter_map(|(k, t)| match t {
                Tile::Ready(_, used) if *used != frame => Some((*used, *k)),
                Tile::Failed => Some((0, *k)),
                _ => None,
            })
            .collect();
        old.sort_unstable_by_key(|(used, _)| *used);
        for (_, k) in old.into_iter().take(app.geo.tiles.len() - MAX_TILES) {
            app.geo.tiles.remove(&k);
        }
    }
}

/// Turn finished tile downloads into textures.
fn poll_tiles(app: &mut CadApp, ctx: &egui::Context) {
    let mut done: Vec<(TileKey, Result<Vec<u8>, String>)> = Vec::new();
    for (k, t) in &app.geo.tiles {
        if let Tile::Loading(slot) = t
            && let Some(r) = slot.lock().ok().and_then(|mut g| g.take())
        {
            done.push((*k, r));
        }
    }
    let frame = app.geo.frame;
    for (k, r) in done {
        let tile = match r.and_then(|b| {
            if is_image(&b) { image::load_from_memory(&b).map(|i| i.to_rgba8()).map_err(|e| e.to_string()) } else { Err("not an image".into()) }
        }) {
            Ok(img) => {
                let size = [img.width() as usize, img.height() as usize];
                let name = format!("aerial-{}-{}-{}-{}", k.source, k.z, k.x, k.y);
                app.geo.live_status.clear();
                Tile::Ready(ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), egui::TextureOptions::LINEAR), frame)
            }
            Err(e) => {
                app.geo.live_status = format!("Live aerial: a tile failed ({e})");
                Tile::Failed
            }
        };
        app.geo.tiles.insert(k, tile);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mercator_round_trip_and_known_tile() {
        // Downtown Houston at level 19 is in tile x 123251, y 216710.
        let (x, y) = merc(29.7604, -95.3698, 19);
        assert_eq!((x.floor() as u32, y.floor() as u32), (123_251, 216_710));
        let (lat, lon) = unmerc(x, y, 19);
        assert!((lat - 29.7604).abs() < 1e-9 && (lon + 95.3698).abs() < 1e-9);
    }
}
