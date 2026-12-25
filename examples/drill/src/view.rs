use super::model::Desk;

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    c1::browser::screen::<Desk>()
}
