//! Point List window (Insert ▸ Point List…): every survey point in a table — number, northing,
//! easting, elevation, description, layer, block (the marker, chosen from a list) and
//! latitude/longitude — sortable by any column and filtered by text or numeric ranges. The rows
//! selected are the drawing's selection (both ways), so Properties, MOVE and the rest act on
//! them; the selected points can be zoomed to and exported.

use std::cmp::Ordering;

use cadcraft_engine::cmd::points::{MARKERS, SurveyPoint, point_blocks, survey_points};
use cadcraft_engine::doc::Handle;
use egui_extras::{Column, TableBuilder};
use serde_json::{Value, json};

use crate::CadApp;

/// The table's columns.
const COLUMNS: [&str; 9] = ["Point", "Northing", "Easting", "Elevation", "Description", "Layer", "Block", "Latitude", "Longitude"];

#[derive(Default)]
pub struct PointListState {
    /// Sorted column and direction.
    pub sort: usize,
    pub descending: bool,
    pub filter: String,
    /// 0: every column; else `COLUMNS[filter_col - 1]`.
    pub filter_col: usize,
    /// Export latitude/longitude instead of northing/easting.
    pub export_latlong: bool,
    /// The row last clicked (for Shift+click ranges), by handle.
    anchor: Option<Handle>,
    pub status: String,
}

/// One table row: the point and its text in each column.
struct Row {
    p: SurveyPoint,
    lat: Option<f64>,
    lon: Option<f64>,
    cells: [String; 9],
}

fn num(v: Option<f64>, digits: usize) -> String {
    v.map(|x| format!("{x:.digits$}")).unwrap_or_default()
}

fn rows(app: &CadApp) -> Vec<Row> {
    let Ok(d) = app.session.doc() else { return Vec::new() };
    let zone = cadcraft_engine::cmd::geo::zone_of(d);
    survey_points(d, None)
        .into_iter()
        .map(|p| {
            let ll = zone.and_then(|z| z.inverse(p.at.x, p.at.y));
            let (lat, lon) = (ll.map(|l| l.0), ll.map(|l| l.1));
            let cells = [
                p.number.clone(),
                format!("{:.4}", p.at.y),
                format!("{:.4}", p.at.x),
                num(p.elevation, 2),
                p.description.clone(),
                p.layer.clone(),
                p.block.clone(),
                num(lat, 8),
                num(lon, 8),
            ];
            Row { p, lat, lon, cells }
        })
        .collect()
}

/// A column's value as a number, where it is one.
fn value(r: &Row, col: usize) -> Option<f64> {
    match col {
        0 => r.p.number.trim().parse().ok(),
        1 => Some(r.p.at.y),
        2 => Some(r.p.at.x),
        3 => r.p.elevation,
        7 => r.lat,
        8 => r.lon,
        _ => None,
    }
}

/// Point numbers as numbers where they are (2 before 10), then as text.
fn compare(a: &Row, b: &Row, col: usize) -> Ordering {
    match (value(a, col), value(b, col)) {
        (Some(x), Some(y)) => x.partial_cmp(&y).unwrap_or(Ordering::Equal),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cells[col].to_lowercase().cmp(&b.cells[col].to_lowercase()),
    }
}

/// Whether a row passes the filter. On a numeric column: `>40`, `<=100.5`, `40..50` (or
/// `40-50` for point numbers), or a value; elsewhere, and on every column, the text it contains.
fn passes(r: &Row, col: usize, f: &str) -> bool {
    let f = f.trim();
    if f.is_empty() {
        return true;
    }
    let lower = f.to_lowercase();
    if col == 0 {
        return r.cells.iter().any(|c| c.to_lowercase().contains(&lower));
    }
    let c = col - 1;
    if let Some(v) = value(r, c).or_else(|| (c == 0).then_some(f64::NAN)) {
        let parse = |s: &str| s.trim().parse::<f64>().ok();
        let range = f.split_once("..").or_else(|| if c == 0 { f.split_once('-').filter(|(a, _)| !a.is_empty()) } else { None });
        let test = if let Some(rest) = f.strip_prefix(">=") {
            parse(rest).map(|x| v >= x)
        } else if let Some(rest) = f.strip_prefix("<=") {
            parse(rest).map(|x| v <= x)
        } else if let Some(rest) = f.strip_prefix('>') {
            parse(rest).map(|x| v > x)
        } else if let Some(rest) = f.strip_prefix('<') {
            parse(rest).map(|x| v < x)
        } else if let Some((a, b)) = range {
            parse(a).zip(parse(b)).map(|(a, b)| v >= a.min(b) && v <= a.max(b))
        } else {
            None
        };
        if let Some(t) = test {
            return t;
        }
    }
    r.cells[c].to_lowercase().contains(&lower)
}

/// A block's name as offered: the markers by their shape.
fn block_label(name: &str) -> String {
    match MARKERS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        Some((_, shape)) => format!("{shape} ({name})"),
        None if name.is_empty() => "(POINT)".into(),
        None => name.to_string(),
    }
}

/// Zoom to `pts` with a margin (one plotted inch at the annotation scale at least).
fn zoom_to(app: &mut CadApp, pts: &[&Row]) {
    if pts.is_empty() {
        return;
    }
    let f = app.session.doc().map(|d| d.current_anno_scale().factor()).unwrap_or(1.0).max(1e-9);
    let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for r in pts {
        (x0, y0, x1, y1) = (x0.min(r.p.at.x), y0.min(r.p.at.y), x1.max(r.p.at.x), y1.max(r.p.at.y));
    }
    let pad = ((x1 - x0).max(y1 - y0) * 0.15).max(f * 2.0);
    let _ = app.run("zoom", json!({ "mode": "window", "p1": [x0 - pad, y0 - pad], "p2": [x1 + pad, y1 + pad] }));
}

pub fn dialog(app: &mut CadApp, ctx: &egui::Context, open: &mut bool) {
    let mut all = rows(app);
    let st = &app.point_list;
    let (sort, desc) = (st.sort.min(COLUMNS.len() - 1), st.descending);
    all.sort_by(|a, b| {
        let o = compare(a, b, sort);
        if desc { o.reverse() } else { o }
    });
    let shown: Vec<&Row> = all.iter().filter(|r| passes(r, st.filter_col, &st.filter)).collect();
    let selection: Vec<Handle> = app.session.selection();
    let is_sel = |h: Handle| selection.contains(&h);
    let selected_rows: Vec<&Row> = all.iter().filter(|r| is_sel(r.p.handle)).collect();
    let (blocks, layers) = app
        .session
        .doc()
        .map(|d| (point_blocks(d), d.layers.iter().map(|l| l.name.clone()).filter(|n| !n.eq_ignore_ascii_case("Defpoints")).collect::<Vec<_>>()))
        .unwrap_or_default();

    let mut new_sel: Option<Vec<Handle>> = None;
    let mut edit: Option<(Vec<Handle>, &'static str, String)> = None;
    let mut zoom: Option<Vec<Handle>> = None;
    let mut export = false;
    let mut kmz = false;
    egui::Window::new(crate::tl!("Point List"))
        .id(egui::Id::unique("point_list"))
        .open(open)
        .default_size(egui::vec2(1080.0, 520.0))
        .resizable(true)
        .collapsible(false)
        .show(ctx, |ui| {
            let st = &mut app.point_list;
            ui.horizontal(|ui| {
                ui.label(crate::tl!("Filter"));
                let cur =
                    if st.filter_col == 0 { crate::tl!("All columns").to_string() } else { crate::i18n::t(COLUMNS[st.filter_col - 1]).to_string() };
                craft_ui::ComboBox::from_id_salt("pl_filter_col").selected_text(cur).width(120.0).show_ui(ui, |ui| {
                    ui.selectable_value(&mut st.filter_col, 0, crate::tl!("All columns"));
                    for (i, c) in COLUMNS.iter().enumerate() {
                        ui.selectable_value(&mut st.filter_col, i + 1, crate::i18n::t(c));
                    }
                });
                ui.add(egui::TextEdit::singleline(&mut st.filter).desired_width(200.0).hint_text("text, >40, 100..200"));
                if !st.filter.is_empty() && ui.small_button("✕").on_hover_text(crate::tl!("Clear the filter")).clicked() {
                    st.filter.clear();
                }
                ui.separator();
                ui.label(format!("{} of {} points, {} selected", shown.len(), all.len(), selected_rows.len()));
            });
            ui.horizontal(|ui| {
                if ui.button(crate::tl!("Select shown")).clicked() {
                    new_sel = Some(shown.iter().map(|r| r.p.handle).collect());
                }
                if ui.add_enabled(!selected_rows.is_empty(), egui::Button::new(crate::tl!("Clear selection"))).clicked() {
                    new_sel = Some(Vec::new());
                }
                ui.separator();
                if ui.add_enabled(!selected_rows.is_empty(), egui::Button::new(crate::tl!("Zoom to selected"))).clicked() {
                    zoom = Some(selected_rows.iter().map(|r| r.p.handle).collect());
                }
                ui.separator();
                ui.radio_value(&mut st.export_latlong, false, crate::tl!("N/E"));
                ui.radio_value(&mut st.export_latlong, true, crate::tl!("Lat/Long"));
                let n = if selected_rows.is_empty() { shown.len() } else { selected_rows.len() };
                let what = if selected_rows.is_empty() { crate::tl!("Export shown…") } else { crate::tl!("Export selected…") };
                export = ui.add_enabled(n > 0, egui::Button::new(what)).clicked();
                kmz = ui
                    .add_enabled(n > 0, egui::Button::new(crate::tl!("KMZ…")))
                    .on_hover_text(crate::tl!("Google Earth KMZ of the selected points (or the shown ones)"))
                    .clicked();
            });
            ui.label(
                egui::RichText::new(crate::tl!(
                    "Click a row to select it (Ctrl: add, Shift: range); double-click to zoom. Block and Layer apply to every selected row."
                ))
                .small()
                .weak(),
            );
            ui.separator();
            let h = ui.text_style_height(&egui::TextStyle::Body) + 8.0;
            let mut table = TableBuilder::new(ui)
                .id_salt("point_list_table")
                .striped(true)
                .resizable(true)
                .sense(egui::Sense::click())
                .auto_shrink([false, false])
                .min_scrolled_height(120.0)
                .max_scroll_height(f32::INFINITY);
            for w in [70.0, 120.0, 120.0, 80.0, 200.0, 110.0, 170.0, 110.0, 120.0] {
                table = table.column(Column::initial(w).at_least(40.0).clip(true));
            }
            table
                .header(h, |mut header| {
                    for (i, c) in COLUMNS.iter().enumerate() {
                        header.col(|ui| {
                            let arrow = if st.sort == i { if st.descending { " ▼" } else { " ▲" } } else { "" };
                            if ui.add(egui::Button::new(egui::RichText::new(format!("{}{arrow}", crate::i18n::t(c))).strong()).frame(false)).clicked()
                            {
                                if st.sort == i {
                                    st.descending = !st.descending;
                                } else {
                                    st.sort = i;
                                    st.descending = false;
                                }
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(h, shown.len(), |mut row| {
                        let Some(r) = shown.get(row.index()) else { return };
                        let handle = r.p.handle;
                        row.set_selected(is_sel(handle));
                        // Block/Layer changes go to every selected row when this one is selected.
                        let targets = || if is_sel(handle) { selection.clone() } else { vec![handle] };
                        let mut clicked: Option<egui::Response> = None;
                        let mut note = |resp: egui::Response| {
                            if resp.clicked() || resp.double_clicked() {
                                clicked = Some(resp);
                            }
                        };
                        for c in 0..COLUMNS.len() {
                            let (_, resp) = row.col(|ui| match c {
                                5 if !r.p.block.is_empty() => {
                                    craft_ui::ComboBox::from_id_salt(("pl_layer", handle.0))
                                        .selected_text(&r.p.layer)
                                        .width(ui.available_width())
                                        .show_ui(ui, |ui| {
                                            for l in &layers {
                                                if ui.selectable_label(*l == r.p.layer, l).clicked() {
                                                    edit = Some((targets(), "layer", l.clone()));
                                                }
                                            }
                                        });
                                }
                                6 if !r.p.block.is_empty() => {
                                    craft_ui::ComboBox::from_id_salt(("pl_block", handle.0))
                                        .selected_text(block_label(&r.p.block))
                                        .width(ui.available_width())
                                        .show_ui(ui, |ui| {
                                            for b in &blocks {
                                                if ui.selectable_label(b.eq_ignore_ascii_case(&r.p.block), block_label(b)).clicked() {
                                                    edit = Some((targets(), "block", b.clone()));
                                                }
                                            }
                                        });
                                }
                                1 | 2 | 3 | 7 | 8 => {
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(&r.cells[c]));
                                }
                                _ => {
                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.label(&r.cells[c]));
                                }
                            });
                            note(resp);
                        }
                        if let Some(resp) = clicked {
                            let (ctrl, shift) = ui_mods(&resp);
                            if resp.double_clicked() {
                                zoom = Some(vec![handle]);
                                new_sel = Some(vec![handle]);
                            } else if shift && let Some(a) = st.anchor.and_then(|a| shown.iter().position(|x| x.p.handle == a)) {
                                let i = row.index();
                                let (lo, hi) = (a.min(i), a.max(i));
                                new_sel = Some(shown[lo..=hi].iter().map(|x| x.p.handle).collect());
                            } else if ctrl {
                                let mut s = selection.clone();
                                if let Some(pos) = s.iter().position(|x| *x == handle) {
                                    s.remove(pos);
                                } else {
                                    s.push(handle);
                                }
                                new_sel = Some(s);
                                st.anchor = Some(handle);
                            } else {
                                new_sel = Some(vec![handle]);
                                st.anchor = Some(handle);
                            }
                        }
                    });
                });
            if !st.status.is_empty() {
                ui.label(egui::RichText::new(&st.status).small());
            }
        });

    if let Some(sel) = new_sel {
        app.session.set_selection(sel);
    }
    if let Some((hs, what, v)) = edit {
        let params = json!({ "handles": hs.iter().map(|h| h.hex()).collect::<Vec<_>>(), what: v });
        match app.run("pointedit", params) {
            Ok(r) => app.point_list.status = format!("{} point(s) changed.", r.get("changed").and_then(Value::as_u64).unwrap_or(0)),
            Err(e) => app.point_list.status = e,
        }
    }
    if let Some(hs) = zoom {
        let pts: Vec<&Row> = all.iter().filter(|r| hs.contains(&r.p.handle)).collect();
        zoom_to(app, &pts);
    }
    if kmz {
        let hs: Vec<String> = if selected_rows.is_empty() {
            shown.iter().map(|r| r.p.handle.hex()).collect()
        } else {
            selected_rows.iter().map(|r| r.p.handle.hex()).collect()
        };
        let msg = crate::kmzdlg::export(app, "points", Some(hs));
        if !msg.is_empty() {
            app.point_list.status = msg;
        }
    }
    if export {
        let hs: Vec<String> = if selected_rows.is_empty() {
            shown.iter().map(|r| r.p.handle.hex()).collect()
        } else {
            selected_rows.iter().map(|r| r.p.handle.hex()).collect()
        };
        let latlong = app.point_list.export_latlong;
        let name = if latlong { "points-latlong.csv" } else { "points-pnezd.csv" };
        let mut params = json!({ "format": if latlong { "pllezd" } else { "pnezd" }, "handles": hs, "name": name });
        let mut go = true;
        if !app.services.no_file_system {
            match app.services.pick_save.as_ref().and_then(|pick| pick(name)) {
                Some(path) => params["path"] = json!(path),
                None => go = false,
            }
        }
        if go {
            match app.run("pointexport", params) {
                Ok(r) => app.point_list.status = format!("Exported {} points.", r.get("count").and_then(Value::as_u64).unwrap_or(0)),
                Err(e) => app.point_list.status = e,
            }
        }
    }
}

/// Ctrl (Cmd on macOS) and Shift held for a click.
fn ui_mods(resp: &egui::Response) -> (bool, bool) {
    resp.ctx.input(|i| (i.modifiers.command || i.modifiers.ctrl, i.modifiers.shift))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(number: &str, elev: Option<f64>, desc: &str) -> Row {
        let p = SurveyPoint {
            handle: Handle(1),
            number: number.into(),
            at: cadcraft_engine::geom::Vec3::new(3_120_000.0, 13_841_700.0, 0.0),
            elevation: elev,
            description: desc.into(),
            layer: "PNTS".into(),
            block: "SURVEY_PT".into(),
            attributes: Vec::new(),
        };
        let cells = [
            p.number.clone(),
            String::new(),
            String::new(),
            num(elev, 2),
            desc.into(),
            "PNTS".into(),
            "SURVEY_PT".into(),
            String::new(),
            String::new(),
        ];
        Row { p, lat: None, lon: None, cells }
    }

    #[test]
    fn filters_text_and_numeric_ranges() {
        let r = row("105", Some(46.5), "IRF 1/2");
        assert!(passes(&r, 0, "irf"));
        assert!(!passes(&r, 0, "tbm"));
        assert!(passes(&r, 4, ">46") && !passes(&r, 4, ">47") && passes(&r, 4, "<=46.5") && passes(&r, 4, "40..50"));
        assert!(passes(&r, 1, "100-110") && !passes(&r, 1, "110-120"), "point number ranges");
        assert!(passes(&r, 5, "1/2"), "description contains");
        assert!(!passes(&row("7", None, ""), 4, ">0"), "no elevation never passes a comparison");
    }

    #[test]
    fn sorts_point_numbers_as_numbers_then_text() {
        let (a, b, c) = (row("2", None, ""), row("10", None, ""), row("A1", None, ""));
        assert_eq!(compare(&a, &b, 0), Ordering::Less);
        assert_eq!(compare(&b, &c, 0), Ordering::Less);
    }
}
