//! Browser downloads: hand bytes to the user as a file, through web-sys only (a `Blob`, an object
//! URL and a temporary `<a download>` link). This is the web's file route for everything that
//! produces a file: drawing saves today (installed as the engine's
//! [`cadcraft_engine::cmd::file::set_deliver`] hook), plots next.

use wasm_bindgen::JsCast as _;
use web_sys::js_sys;

/// How long the object URL stays valid after the click; browsers read it asynchronously.
const REVOKE_AFTER_MS: i32 = 60_000;

/// Start a browser download of `bytes` as a file called `name` with MIME type `mime`.
///
/// `Ok` once the download was triggered. Where it lands (or whether the user cancels a "save as"
/// prompt of the browser) is up to the browser and can't be observed from the page.
pub fn download(name: &str, mime: &str, bytes: &[u8]) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("a file name is required".into());
    }
    let window = web_sys::window().ok_or("no browser window")?;
    let document = window.document().ok_or("no browser document")?;
    let body = document.body().ok_or("the page has no body")?;
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type(mime);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).map_err(js_error)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js_error)?;
    if let Err(e) = click_link(&document, &body, &url, name) {
        let _ = web_sys::Url::revoke_object_url(&url);
        return Err(e);
    }
    let later = url.clone();
    let revoke = wasm_bindgen::closure::Closure::once_into_js(move || {
        let _ = web_sys::Url::revoke_object_url(&later);
    });
    if window.set_timeout_with_callback_and_timeout_and_arguments_0(revoke.unchecked_ref(), REVOKE_AFTER_MS).is_err() {
        let _ = web_sys::Url::revoke_object_url(&url);
    }
    Ok(())
}

/// Id of the hidden frame the last print used.
const PRINT_FRAME_ID: &str = "cadcraft-print-frame";

/// Print a PDF through the browser's print dialog (which lists the computer's printers): load
/// it into a hidden same-origin frame and call the frame's `print()` once it has loaded. The
/// frame of the previous print is removed first (removing it right away could cancel the
/// dialog). A browser set to download PDFs rather than show them downloads it instead.
pub fn print_pdf(bytes: &[u8]) -> Result<(), String> {
    let window = web_sys::window().ok_or("no browser window")?;
    let document = window.document().ok_or("no browser document")?;
    let body = document.body().ok_or("the page has no body")?;
    if let Some(old) = document.get_element_by_id(PRINT_FRAME_ID) {
        if let Some(src) = old.get_attribute("src") {
            let _ = web_sys::Url::revoke_object_url(&src);
        }
        old.remove();
    }
    let parts = js_sys::Array::of1(&js_sys::Uint8Array::from(bytes));
    let options = web_sys::BlobPropertyBag::new();
    options.set_type("application/pdf");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &options).map_err(js_error)?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(js_error)?;
    let frame = document
        .create_element("iframe")
        .map_err(js_error)?
        .dyn_into::<web_sys::HtmlIFrameElement>()
        .map_err(|_| "could not create a print frame".to_string())?;
    frame.set_id(PRINT_FRAME_ID);
    // Off screen but laid out: some browsers do not load or print a `display:none` frame.
    frame
        .set_attribute("style", "position:fixed;right:0;bottom:0;width:1px;height:1px;border:0;opacity:0;pointer-events:none")
        .map_err(js_error)?;
    let target = frame.clone();
    let onload = wasm_bindgen::closure::Closure::once_into_js(move || {
        // The PDF viewer inside the frame needs a moment after `load` before it can print.
        let Some(w) = web_sys::window() else { return };
        let go = wasm_bindgen::closure::Closure::once_into_js(move || {
            if let Some(cw) = target.content_window() {
                let _ = cw.focus();
                if cw.print().is_err() {
                    log::warn!("the browser refused to print the plot");
                }
            }
        });
        let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(go.unchecked_ref(), 300);
    });
    frame.set_onload(Some(onload.unchecked_ref()));
    frame.set_src(&url);
    body.append_child(&frame).map_err(js_error)?;
    Ok(())
}

fn click_link(document: &web_sys::Document, body: &web_sys::HtmlElement, url: &str, name: &str) -> Result<(), String> {
    let link = document
        .create_element("a")
        .map_err(js_error)?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| "could not create a download link".to_string())?;
    link.set_href(url);
    link.set_download(name);
    link.set_attribute("style", "display:none").map_err(js_error)?;
    body.append_child(&link).map_err(js_error)?;
    link.click();
    link.remove();
    Ok(())
}

fn js_error(e: wasm_bindgen::JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}
