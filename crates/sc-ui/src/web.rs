//! The page of the browser: the workstation over a static snapshot (`webfiles`, `webnet`).
//!
//! `start` is the whole shell. It reads the design from the address (`?design=NAME`, the folder of
//! the snapshot next to the page), fetches its index, metadata and status, and starts the same
//! `Workstation` the desktop runs on the canvas of the page, with `Session::open_snapshot` as its
//! design. Every later file is fetched by the transport of the store when a request needs it.
//! The page draws with WebGL2; `?webgpu` lets wgpu use WebGPU where the browser has it.

use wasm_bindgen::JsCast as _;
use wasm_bindgen_futures::{JsFuture, spawn_local};

use crate::Workstation;
use crate::webfiles::{INDEX_FILE, Index};
use crate::webnet::{Fetch, Store};

const CANVAS_ID: &str = "sc_canvas";
const STATUS_ID: &str = "sc_status";

/// The design folder used when the address names none.
const DEFAULT_DESIGN: &str = "ibex";

/// Starts the page.
pub fn start() {
    spawn_local(async {
        match run().await {
            Ok(()) => say(""),
            Err(e) => {
                web_sys::console::error_1(&e.as_str().into());
                say(&e);
            }
        }
    });
}

/// Puts `text` in the status line of the page (it is hidden when empty).
fn say(text: &str) {
    if let Some(el) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(STATUS_ID))
    {
        el.set_text_content(Some(text));
        if let Some(style) = el
            .dyn_ref::<web_sys::HtmlElement>()
            .map(web_sys::HtmlElement::style)
        {
            let _ = style.set_property("display", if text.is_empty() { "none" } else { "block" });
        }
    }
}

fn js_err(e: wasm_bindgen::JsValue) -> String {
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

/// The value of the parameter `key` of the address, if it is there.
fn query_param(key: &str) -> Option<String> {
    let search = web_sys::window()?.location().search().ok()?;
    search
        .trim_start_matches('?')
        .split('&')
        .find_map(|kv| match kv.split_once('=') {
            Some((k, v)) if k == key => Some(v.to_owned()),
            None if kv == key => Some(String::new()),
            _ => None,
        })
}

/// The design the address names: letters, digits, `-` and `_` only, so it is a folder name.
fn design() -> Result<String, String> {
    let d = query_param("design").unwrap_or_else(|| DEFAULT_DESIGN.to_owned());
    if d.is_empty()
        || !d
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("the design in the address is not a name".to_owned());
    }
    Ok(d)
}

/// The bytes of the file at `url`.
async fn get(url: &str) -> Result<Vec<u8>, String> {
    let window = web_sys::window().ok_or("no window")?;
    let response = JsFuture::from(window.fetch_with_str(url))
        .await
        .map_err(js_err)?;
    let response: web_sys::Response = response
        .dyn_into()
        .map_err(|_| "the reply is not a response".to_owned())?;
    if !response.ok() {
        return Err(format!("{url}: status {}", response.status()));
    }
    let buffer = JsFuture::from(response.array_buffer().map_err(js_err)?)
        .await
        .map_err(js_err)?;
    Ok(js_sys::Uint8Array::new(&buffer).to_vec())
}

/// The fetch of a snapshot in the folder `base`.
fn fetcher(base: String) -> Fetch {
    Box::new(move |name, done| {
        let url = format!("{base}/{name}");
        spawn_local(async move { done(get(&url).await) });
    })
}

fn web_options() -> eframe::WebOptions {
    let mut options = eframe::WebOptions::default();
    if query_param("webgpu").is_none()
        && let eframe::egui_wgpu::WgpuSetup::CreateNew(create) =
            &mut options.wgpu_options.wgpu_setup
    {
        create.instance_descriptor.backends = eframe::wgpu::Backends::GL;
    }
    options
}

async fn run() -> Result<(), String> {
    let base = design()?;
    say(&format!("Loading {base}..."));
    let index = Index::parse(&get(&format!("{base}/{INDEX_FILE}")).await?)?;
    let store = Store::new(index, fetcher(base.clone()));
    // The first view needs the metadata and the status before the window opens.
    for name in ["a/meta.json", "a/status.json"] {
        let bytes = get(&format!("{base}/{name}")).await?;
        store.land(name, Ok(bytes));
        store.pin(name);
    }
    let canvas = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id(CANVAS_ID))
        .and_then(|e| e.dyn_into::<web_sys::HtmlCanvasElement>().ok())
        .ok_or("the page has no canvas")?;
    eframe::WebRunner::new()
        .start(
            canvas,
            web_options(),
            Box::new(move |cc| {
                let mut app = Workstation::new(cc);
                app.open_snapshot(store)?;
                Ok(Box::new(app))
            }),
        )
        .await
        .map_err(js_err)
}
