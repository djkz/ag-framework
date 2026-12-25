//! Only static names and finite states cross to the host. A failed recorder
//! must never change a command, interrupt recovery or mask the original trap.
use crate::{
    delivery::{Delivery, Sender},
    fsm::Finite,
};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(catch, js_namespace=window, js_name=kitRecord)]
    fn record(event: &str, name: &str, from: &str, signal: &str, to: &str) -> Result<(), JsValue>;
    #[wasm_bindgen(catch, js_namespace=window, js_name=kitPanic)]
    fn panic_at(site: &str) -> Result<(), JsValue>;
}

pub(super) fn install() {
    std::panic::set_hook(Box::new(|info| {
        let Some(site) = info.location() else { return };
        let file = site.file().rsplit(['/', '\\']).next().unwrap_or("unknown");
        let _ = panic_at(&format!("{file}:{}:{}", site.line(), site.column()));
    }));
}

/// Supply a static route variant, never an address or a display label.
pub fn page(name: &'static str) {
    #[cfg(feature = "check-mounts")]
    web_sys::console::debug_1(&format!("c1:page {name}").into());
    let _ = record("Page", name, "", "", "");
}

pub(super) fn delivery(name: &'static str, from: Sender, signal: Delivery, to: Sender) {
    let _ = record("Delivery", name, from.name(), signal.name(), to.name());
}

pub(super) fn event(kind: &'static str) {
    let _ = record(kind, "", "", "", "");
}
