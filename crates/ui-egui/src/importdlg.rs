//! Survey ▸ Import Legal Description… and Import KMZ/KML… (one window, two tabs).
//!
//! A legal description (pasted, or a PDF, image, Word or text file) is read by the
//! metes-and-bounds reader web service (the legal app that also serves this web build, or a
//! server set on the desktop), which returns exact courses with arcs; LEGALPLOT draws them in the
//! drawing's zone, labelled and grouped, and leaves them selected so they can be moved or
//! rotated at once. Without coordinates in the description (or typed here) the plot is put at the
//! middle of the view and MOVE starts so it can be placed.
//!
//! A KMZ or KML file is read here and drawn by the engine's KMZIMPORT.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::CadApp;

/// Largest file sent (the reader takes up to 60 MB).
const MAX_FILE: f64 = 60.0 * 1024.0 * 1024.0;
/// Largest reply read.
const MAX_REPLY: u64 = 64 << 20;
/// Seconds between job status checks.
const POLL_S: f64 = 1.5;

type BinSlot = Arc<Mutex<Option<Result<(String, Vec<u8>), String>>>>;
type HttpSlot = Arc<Mutex<Option<Result<(u16, Vec<u8>), String>>>>;

enum Part {
    Text(&'static str, String),
    File(&'static str, String, Vec<u8>),
}

enum Step {
    Submit(HttpSlot),
    Wait { id: String, slot: Option<HttpSlot>, next: f64 },
    Fetch { id: String, slot: HttpSlot },
}

pub struct ImportState {
    /// 0 legal description, 1 KMZ/KML.
    pub tab: usize,
    pub text: String,
    file: Option<(String, Vec<u8>)>,
    file_slot: Option<BinSlot>,
    pub at_x: String,
    pub at_y: String,
    pub labels: bool,
    /// The reader's address (desktop; the web build uses the site it came from).
    pub server: String,
    pub status: String,
    step: Option<Step>,
    kmz_slot: Option<BinSlot>,
    pub kmz_status: String,
}

impl Default for ImportState {
    fn default() -> Self {
        ImportState {
            tab: 0,
            text: String::new(),
            file: None,
            file_slot: None,
            at_x: String::new(),
            at_y: String::new(),
            labels: true,
            server: std::env::var("CADCRAFT_LEGAL_URL").unwrap_or_else(|_| "http://127.0.0.1:8083".into()),
            status: String::new(),
            step: None,
            kmz_slot: None,
            kmz_status: String::new(),
        }
    }
}

/// The reader's zone code for a drawing zone (EPSG).
fn zone_code(epsg: u32) -> Option<String> {
    match epsg {
        2275..=2279 => Some(format!("420{}", epsg - 2274)),
        32037..=32041 => Some(format!("420{}-27", epsg - 32036)),
        _ => None,
    }
}

fn api(app: &CadApp, path: &str) -> String {
    if cfg!(target_arch = "wasm32") { path.to_string() } else { format!("{}{path}", app.import.server.trim_end_matches('/')) }
}

fn take<T>(slot: &Arc<Mutex<Option<T>>>) -> Option<T> {
    slot.lock().ok().and_then(|mut g| g.take())
}

fn json_of(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or(Value::Null)
}

/// The reader's error text from a failed reply.
fn detail(code: u16, bytes: &[u8]) -> String {
    let v = json_of(bytes);
    v.get("detail").and_then(Value::as_str).map_or_else(|| format!("the reader answered HTTP {code}"), str::to_string)
}

// ------------------------------------------------------------------------------------- HTTP

#[cfg(not(target_arch = "wasm32"))]
fn http(url: String, form: Option<Vec<Part>>) -> HttpSlot {
    let slot: HttpSlot = Arc::new(Mutex::new(None));
    let out = slot.clone();
    std::thread::spawn(move || {
        let read = |r: Result<ureq::http::Response<ureq::Body>, ureq::Error>| -> Result<(u16, Vec<u8>), String> {
            let mut resp = r.map_err(|e| e.to_string())?;
            let code = resp.status().as_u16();
            let body = resp.body_mut().with_config().limit(MAX_REPLY).read_to_vec().map_err(|e| e.to_string())?;
            Ok((code, body))
        };
        let r = match form {
            None => read(ureq::get(&url).config().http_status_as_error(false).build().call()),
            Some(parts) => {
                let boundary =
                    format!("----cadcraft{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
                let mut body: Vec<u8> = Vec::new();
                for p in parts {
                    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
                    match p {
                        Part::Text(k, v) => {
                            body.extend_from_slice(format!("Content-Disposition: form-data; name=\"{k}\"\r\n\r\n").as_bytes());
                            body.extend_from_slice(v.as_bytes());
                        }
                        Part::File(k, name, data) => {
                            let name: String = name.chars().filter(|c| *c != '"' && *c != '\r' && *c != '\n').collect();
                            body.extend_from_slice(
                                format!("Content-Disposition: form-data; name=\"{k}\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n")
                                    .as_bytes(),
                            );
                            body.extend_from_slice(&data);
                        }
                    }
                    body.extend_from_slice(b"\r\n");
                }
                body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
                read(
                    ureq::post(&url)
                        .config()
                        .http_status_as_error(false)
                        .build()
                        .header("Content-Type", &format!("multipart/form-data; boundary={boundary}"))
                        .send(&body[..]),
                )
            }
        };
        if let Ok(mut g) = out.lock() {
            *g = Some(r);
        }
    });
    slot
}

#[cfg(target_arch = "wasm32")]
fn http(url: String, form: Option<Vec<Part>>) -> HttpSlot {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let slot: HttpSlot = Arc::new(Mutex::new(None));
    let out = slot.clone();
    wasm_bindgen_futures::spawn_local(async move {
        let r: Result<(u16, Vec<u8>), String> = async {
            let window = web_sys::window().ok_or("no window")?;
            let init = web_sys::RequestInit::new();
            if let Some(parts) = form {
                let fd = web_sys::FormData::new().map_err(|e| format!("{e:?}"))?;
                for p in parts {
                    match p {
                        Part::Text(k, v) => fd.append_with_str(k, &v).map_err(|e| format!("{e:?}"))?,
                        Part::File(k, name, data) => {
                            let arr = js_sys::Array::new();
                            arr.push(&js_sys::Uint8Array::from(&data[..]));
                            let blob = web_sys::Blob::new_with_u8_array_sequence(&arr).map_err(|e| format!("{e:?}"))?;
                            fd.append_with_blob_and_filename(k, &blob, &name).map_err(|e| format!("{e:?}"))?;
                        }
                    }
                }
                init.set_method("POST");
                init.set_body(&fd);
            }
            let resp = JsFuture::from(window.fetch_with_str_and_init(&url, &init)).await.map_err(|e| format!("{e:?}"))?;
            let resp: web_sys::Response = resp.dyn_into().map_err(|_| "not a response".to_string())?;
            let code = resp.status();
            let buf = JsFuture::from(resp.array_buffer().map_err(|e| format!("{e:?}"))?).await.map_err(|e| format!("{e:?}"))?;
            Ok((code, js_sys::Uint8Array::new(&buf).to_vec()))
        }
        .await;
        if let Ok(mut g) = out.lock() {
            *g = Some(r);
        }
    });
    slot
}

// ------------------------------------------------------------------------------- file picking

#[cfg(not(target_arch = "wasm32"))]
fn choose(app: &CadApp, _accept: &str) -> Option<BinSlot> {
    let pick = app.services.pick_open.as_ref()?;
    let path = pick()?;
    let name = std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().to_string());
    let r = std::fs::metadata(&path)
        .map_err(|e| e.to_string())
        .and_then(|m| if m.len() as f64 > MAX_FILE { Err("the file is too large".into()) } else { Ok(()) })
        .and_then(|()| std::fs::read(&path).map_err(|e| e.to_string()))
        .map(|b| (name, b))
        .map_err(|e| format!("{path}: {e}"));
    Some(Arc::new(Mutex::new(Some(r))))
}

#[cfg(target_arch = "wasm32")]
fn choose(_app: &CadApp, accept: &str) -> Option<BinSlot> {
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    let slot: BinSlot = Arc::new(Mutex::new(None));
    let out = slot.clone();
    let put = move |r: Result<(String, Vec<u8>), String>| {
        if let Ok(mut g) = out.lock() {
            *g = Some(r);
        }
    };
    let document = web_sys::window().and_then(|w| w.document())?;
    let input = document.create_element("input").ok()?.unchecked_into::<web_sys::HtmlInputElement>();
    input.set_type("file");
    input.set_accept(accept);
    let picked = input.clone();
    let on_change = Closure::once(move || {
        let Some(file) = picked.files().and_then(|f| f.get(0)) else { return };
        if file.size() > MAX_FILE {
            return put(Err(format!("{}: the file is too large", file.name())));
        }
        let name = file.name();
        wasm_bindgen_futures::spawn_local(async move {
            let r = wasm_bindgen_futures::JsFuture::from(file.array_buffer())
                .await
                .map_err(|e| format!("{name}: {e:?}"))
                .map(|v| (name.clone(), js_sys::Uint8Array::new(&v).to_vec()));
            put(r);
        });
    });
    input.set_onchange(Some(on_change.as_ref().unchecked_ref()));
    on_change.forget();
    input.click();
    Some(slot)
}

// ----------------------------------------------------------------------------- legal description

fn submit(app: &mut CadApp) {
    let Some(epsg) = app.session.doc().ok().and_then(cadcraft_engine::cmd::geo::zone_of).map(|z| z.epsg) else {
        app.import.status = "Set the drawing's Texas State Plane zone first (Survey ▸ State Plane).".into();
        return;
    };
    let Some(zone) = zone_code(epsg) else {
        app.import.status = "The drawing's zone is not a Texas State Plane zone.".into();
        return;
    };
    let st = &app.import;
    let num = |t: &str| t.replace(',', "").trim().parse::<f64>().ok().filter(|v| v.is_finite());
    let (x, y) = (num(&st.at_x), num(&st.at_y));
    if (st.at_x.trim().is_empty() != st.at_y.trim().is_empty()) || (!st.at_x.trim().is_empty() && (x.is_none() || y.is_none())) {
        app.import.status = "Enter both X and Y of the first point (feet), or leave both empty.".into();
        return;
    }
    let mut parts = vec![Part::Text("zone", zone), Part::Text("dxf", "1".into())];
    if let (Some(x), Some(y)) = (x, y) {
        parts.push(Part::Text("easting", format!("{x}")));
        parts.push(Part::Text("northing", format!("{y}")));
    }
    if let Some((name, data)) = &st.file {
        parts.push(Part::File("file", name.clone(), data.clone()));
    } else if !st.text.trim().is_empty() {
        parts.push(Part::Text("text", st.text.clone()));
        parts.push(Part::Text("outname", "legal-description".into()));
    } else {
        app.import.status = "Paste the legal description or choose a file.".into();
        return;
    }
    let url = api(app, "/api/jobs");
    app.import.step = Some(Step::Submit(http(url, Some(parts))));
    app.import.status = "Sending the description to the reader…".into();
}

/// Draw a finished job's geometry.
fn plot(app: &mut CadApp, v: &Value) {
    let Some(tracts) = v.get("tracts").and_then(Value::as_array).filter(|t| !t.is_empty()) else {
        app.import.status = "The reader returned no tracts.".into();
        return;
    };
    let real = tracts.iter().all(|t| t.get("real").and_then(Value::as_bool).unwrap_or(false));
    let mut params = json!({ "tracts": tracts, "labels": app.import.labels, "name": v.get("name").cloned().unwrap_or(Value::Null) });
    if !real && let Ok(view) = app.session.state().map(|d| d.view()) {
        params["at"] = json!([view.center.x, view.center.y]);
    }
    match app.run("legalplot", params) {
        Ok(r) => {
            let b: Vec<f64> = r.get("bounds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            if let [x0, y0, x1, y1] = b[..]
                && x0.is_finite()
                && y1.is_finite()
            {
                let pad = ((x1 - x0).max(y1 - y0) * 0.15).max(20.0);
                let _ = app.run("zoom", json!({ "mode": "window", "p1": [x0 - pad, y0 - pad], "p2": [x1 + pad, y1 + pad] }));
            }
            let n = tracts.len();
            let warn: Vec<String> = v
                .get("warnings")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).take(3).map(str::to_string).collect())
                .unwrap_or_default();
            let mut msg = format!(
                "Plotted {n} tract{} on layers LEGAL-BDY, LEGAL-TIE, LEGAL-MON, LEGAL-TEXT. It is grouped and selected: click any part to pick it all, then MOVE or ROTATE.",
                if n == 1 { "" } else { "s" }
            );
            if !real {
                msg = format!(
                    "No coordinates were in the description, so it was put at the middle of the view. MOVE has started: pick the first point, then where it goes. {msg}"
                );
                let _ = app.session.start("move");
            }
            if !warn.is_empty() {
                msg += &format!(" Reader notes: {}", warn.join(" "));
            }
            app.session.log.push(msg.clone());
            app.import.status = msg;
        }
        Err(e) => app.import.status = e,
    }
}

/// Move the reading along: called every frame, with the window open or not.
pub fn tick(app: &mut CadApp, ctx: &egui::Context) {
    if app.import.file_slot.is_some() || app.import.kmz_slot.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_millis(200)); // a file being read: look again soon
    }
    if let Some(slot) = &app.import.file_slot
        && let Some(r) = take(slot)
    {
        app.import.file_slot = None;
        match r {
            Ok((name, data)) => {
                app.import.status = format!("{name} ({:.1} MB) ready: press Read and plot.", data.len() as f64 / 1_048_576.0);
                app.import.file = Some((name, data));
            }
            Err(e) => app.import.status = e,
        }
    }
    if let Some(slot) = &app.import.kmz_slot
        && let Some(r) = take(slot)
    {
        app.import.kmz_slot = None;
        match r {
            Ok((name, data)) => import_kmz(app, &name, &data),
            Err(e) => app.import.kmz_status = e,
        }
    }
    let Some(step) = app.import.step.take() else { return };
    let now = ctx.input(|i| i.time);
    ctx.request_repaint_after(std::time::Duration::from_millis(300));
    app.import.step = match step {
        Step::Submit(slot) => match take(&slot) {
            None => Some(Step::Submit(slot)),
            Some(Err(e)) => {
                app.import.status = format!("Could not reach the reader: {e}");
                None
            }
            Some(Ok((code, body))) if code != 200 => {
                app.import.status = detail(code, &body);
                None
            }
            Some(Ok((_, body))) => match json_of(&body).get("job_id").and_then(Value::as_str) {
                Some(id) => Some(Step::Wait { id: id.to_string(), slot: None, next: now }),
                None => {
                    app.import.status = "The reader did not start a job.".into();
                    None
                }
            },
        },
        Step::Wait { id, slot: None, next } => {
            if now >= next {
                let url = api(app, &format!("/api/jobs/{id}"));
                Some(Step::Wait { id, slot: Some(http(url, None)), next })
            } else {
                Some(Step::Wait { id, slot: None, next })
            }
        }
        Step::Wait { id, slot: Some(slot), next } => match take(&slot) {
            None => Some(Step::Wait { id, slot: Some(slot), next }),
            Some(Err(e)) => {
                app.import.status = format!("Lost the reader: {e}");
                None
            }
            Some(Ok((code, body))) if code != 200 => {
                app.import.status = detail(code, &body);
                None
            }
            Some(Ok((_, body))) => {
                let v = json_of(&body);
                match v.get("status").and_then(Value::as_str) {
                    Some("done") => {
                        let url = api(app, &format!("/api/jobs/{id}/cad"));
                        app.import.status = "Read. Drawing it…".into();
                        Some(Step::Fetch { id, slot: http(url, None) })
                    }
                    Some("error") => {
                        app.import.status = v.get("error").and_then(Value::as_str).unwrap_or("The reader could not read it.").to_string();
                        None
                    }
                    _ => {
                        let stage = v.get("stage").and_then(Value::as_str).unwrap_or("Working");
                        let pct = v.get("progress").and_then(Value::as_f64).unwrap_or(0.0) * 100.0;
                        let secs = v.get("elapsed_s").and_then(Value::as_f64).unwrap_or(0.0);
                        app.import.status = format!("{stage}… {pct:.0}% ({secs:.0} s). Reading a long deed can take a few minutes.");
                        Some(Step::Wait { id, slot: None, next: now + POLL_S })
                    }
                }
            }
        },
        Step::Fetch { id, slot } => match take(&slot) {
            None => Some(Step::Fetch { id, slot }),
            Some(Err(e)) => {
                app.import.status = format!("Could not fetch the result: {e}");
                None
            }
            Some(Ok((code, body))) if code != 200 => {
                app.import.status = detail(code, &body);
                None
            }
            Some(Ok((_, body))) => {
                plot(app, &json_of(&body));
                None
            }
        },
    };
}

// ------------------------------------------------------------------------------------ KMZ/KML

fn import_kmz(app: &mut CadApp, name: &str, data: &[u8]) {
    let params = json!({ "data": cadcraft_engine::cmd::file::base64_encode(data), "name": name });
    app.import.kmz_status = match app.run("kmzimport", params) {
        Ok(r) => {
            let b: Vec<f64> = r.get("bounds").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
            if let [x0, y0, x1, y1] = b[..]
                && x0.is_finite()
                && y1.is_finite()
            {
                let pad = ((x1 - x0).max(y1 - y0) * 0.1).max(50.0);
                let _ = app.run("zoom", json!({ "mode": "window", "p1": [x0 - pad, y0 - pad], "p2": [x1 + pad, y1 + pad] }));
            }
            let n = |k: &str| r.get(k).and_then(Value::as_u64).unwrap_or(0);
            let mut msg = format!(
                "{name}: {} polygon(s), {} path(s), {} point(s) on layer {}. Grouped and selected: click it to pick it all.",
                n("polygons"),
                n("paths"),
                n("points"),
                r.get("layer").and_then(Value::as_str).unwrap_or("")
            );
            if n("skipped") > 0 {
                msg += &format!(" {} outside the zone were skipped.", n("skipped"));
            }
            app.session.log.push(msg.clone());
            msg
        }
        Err(e) => e,
    };
}

// -------------------------------------------------------------------------------------- window

pub fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let zone = app.session.doc().ok().and_then(cadcraft_engine::cmd::geo::zone_of).map(|z| z.label());
    let busy = app.import.step.is_some();
    let (mut go, mut pick, mut pick_kmz, mut cancel) = (false, false, false, false);
    egui::Window::new(crate::tl!("Import Survey Data")).id(egui::Id::unique("import_dialog")).open(open).default_width(520.0).show(ctx, |ui| {
        let st = &mut app.import;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut st.tab, 0, crate::tl!("Legal description"));
            ui.selectable_value(&mut st.tab, 1, crate::tl!("KMZ / KML"));
        });
        ui.separator();
        match &zone {
            Some(z) => ui.label(egui::RichText::new(format!("Drawing zone: {z}.")).small().weak()),
            None => ui.label(crate::tl!("Set the drawing's Texas State Plane zone first (Survey ▸ State Plane).")),
        };
        if st.tab == 0 {
            ui.label(crate::tl!("Paste the legal description (metes and bounds):"));
            egui::ScrollArea::vertical().max_height(220.0).show(ui, |ui| {
                ui.add_enabled(st.file.is_none(), egui::TextEdit::multiline(&mut st.text).desired_rows(8).desired_width(f32::INFINITY));
            });
            ui.horizontal(|ui| {
                pick = ui.button(crate::tl!("Choose a file…")).on_hover_text("PDF, image (scan or photo), Word (.docx) or text").clicked();
                if let Some((name, _)) = &st.file {
                    ui.label(name.as_str());
                    if ui.small_button("✕").on_hover_text("Use the pasted text instead").clicked() {
                        st.file = None;
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(crate::tl!("First point X"));
                ui.add(egui::TextEdit::singleline(&mut st.at_x).desired_width(110.0));
                ui.label("Y");
                ui.add(egui::TextEdit::singleline(&mut st.at_y).desired_width(110.0));
            });
            ui.label(
                egui::RichText::new(crate::tl!(
                    "Optional: coordinates written in the description are used first. With none, the plot lands in the middle of the view and MOVE starts."
                ))
                .small()
                .weak(),
            );
            ui.checkbox(&mut st.labels, crate::tl!("Label bearings and distances"));
            if !cfg!(target_arch = "wasm32") {
                ui.horizontal(|ui| {
                    ui.label(crate::tl!("Reader address"));
                    ui.add(egui::TextEdit::singleline(&mut st.server).desired_width(240.0));
                });
            }
            ui.horizontal(|ui| {
                go = ui.add_enabled(zone.is_some() && !busy, egui::Button::new(crate::tl!("Read and plot"))).clicked();
                if busy {
                    ui.spinner();
                    cancel = ui.button(crate::tl!("Stop waiting")).clicked();
                }
            });
            if !st.status.is_empty() {
                ui.separator();
                ui.label(egui::RichText::new(&st.status).small());
            }
            ui.label(
                egui::RichText::new(crate::tl!("The description is read by the metes-and-bounds reader. Check every course against the deed.")).small().weak(),
            );
        } else {
            ui.label(crate::tl!("Polygons and paths become polylines, placemarks become points with their names, on a layer named after the file."));
            pick_kmz = ui.add_enabled(zone.is_some(), egui::Button::new(crate::tl!("Choose a KMZ or KML file…"))).clicked();
            if !st.kmz_status.is_empty() {
                ui.separator();
                ui.label(egui::RichText::new(&st.kmz_status).small());
            }
        }
    });
    if pick {
        app.import.file_slot = choose(app, ".pdf,.png,.jpg,.jpeg,.tif,.tiff,.heic,.webp,.bmp,.gif,.docx,.txt");
    }
    if pick_kmz {
        app.import.kmz_slot = choose(app, ".kmz,.kml");
    }
    if go {
        submit(app);
    }
    if cancel {
        app.import.step = None;
        app.import.status = "Stopped waiting (the reader may still finish on its own).".into();
    }
}
