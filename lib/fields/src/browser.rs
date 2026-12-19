use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlInputElement, InputEvent};

/// Cancel an insertion before it moves the caret or enters undo history.
/// Check the final text again on input for IME, autofill and noncancelable edits.
fn guard_insert(event: InputEvent, accepts: impl FnOnce(&str) -> bool) {
    if event.is_composing() || !event.input_type().starts_with("insert") {
        return;
    }
    let input = event_target::<HtmlInputElement>(&event);
    let (Some(data), Ok(Some(start)), Ok(Some(end))) =
        (event.data(), input.selection_start(), input.selection_end())
    else {
        return;
    };
    let mut candidate = input.value();
    // Selection offsets count UTF-16 units. Use the input fallback for non-ASCII drafts.
    if candidate.is_ascii() && end as usize <= candidate.len() {
        candidate.replace_range(start as usize..end as usize, &data);
        if !accepts(&candidate) {
            event.prevent_default();
        }
    }
}

/// A known calendar date. The parent owns the label and the editable text.
#[cfg(feature = "date")]
#[component]
pub fn DateField(#[prop(into)] id: String, draft: RwSignal<String>) -> impl IntoView {
    use crate::date::editor::edit;
    let before = |event| guard_insert(event, |raw| edit(raw).is_some());
    let change = move |event: web_sys::Event| {
        let input = event_target::<HtmlInputElement>(&event);
        let raw = input.value();
        let event = event.dyn_ref::<InputEvent>();
        let action = event.map(InputEvent::input_type).unwrap_or_default();
        let pos = input.selection_start().ok().flatten().unwrap_or_default();
        // Autofill and paste may omit beforeinput data or ignore cancellation.
        let Some(mut display) = edit(&raw) else {
            draft.with_untracked(|old| input.set_value(old));
            return;
        };
        // Deleting a digit inside an existing segment must leave room to replace it.
        // Deleting a separator crosses it in the requested direction.
        if action.starts_with("delete") && raw != display {
            if draft.with_untracked(|old| {
                old == &display
                    && old.len() == raw.len() + 1
                    && old.as_bytes().get(pos as usize) == Some(&b'/')
            }) {
                let dest = pos + u32::from(action == "deleteContentForward");
                input.set_value(&display);
                let _ = input.set_selection_range(dest, dest);
                return;
            }
            display = raw;
        } else if action == "insertText"
            && event
                .and_then(InputEvent::data)
                .is_some_and(|s| s.len() == 1)
            && raw
                .get(pos as usize..)
                .is_some_and(|tail| tail.contains('/'))
        {
            // The slash was already there. Let the user finish replacing the segment.
            display = raw;
        }
        draft.set(display);
    };

    view! {
        <input id=id.clone() name=id type="text" inputmode="numeric" placeholder="MM/DD/YYYY"
            prop:value=move || draft.get() on:beforeinput=before on:input=change/>
    }
}

/// Edit nonnegative US dollars. Supply a currency label in the surrounding form.
#[cfg(feature = "usd")]
#[component]
pub fn UsdField(#[prop(into)] id: String, draft: RwSignal<String>) -> impl IntoView {
    use crate::usd::{
        Usd,
        editor::{Edit, change},
        fits_hundredths,
    };
    let update = move |event: web_sys::Event| {
        let input = event_target::<HtmlInputElement>(&event);
        let raw = input.value();
        let edit = match event.dyn_ref::<InputEvent>() {
            Some(e) if e.is_composing() => return,
            Some(e) => match e.input_type().as_str() {
                "insertText"
                    if matches!(
                        e.data().as_deref().map(str::as_bytes),
                        Some([b'0'..=b'9' | b'.'])
                    ) =>
                {
                    Edit::InsertDigitOrPoint
                }
                "deleteContentBackward" => Edit::Backspace,
                "deleteContentForward" => Edit::Delete,
                _ => Edit::Replace,
            },
            None => Edit::Replace,
        };
        let pos = input
            .selection_start()
            .ok()
            .flatten()
            .map_or_else(|| raw.encode_utf16().count(), |n| n as usize);
        let (display, caret) = change(&draft.get_untracked(), &raw, pos, edit);
        if raw != display {
            input.set_value(&display);
            let _ = input.set_selection_range(caret as u32, caret as u32);
        }

        draft.set(display);
    };
    let finish = move |_| {
        if let Ok(value) = draft.get_untracked().parse::<Usd>() {
            draft.set(value.to_string());
        }
    };
    view! {
        <input id=id.clone() name=id type="text" inputmode="decimal" prop:value=move || draft.get()
            on:beforeinput=move |ev| guard_insert(ev, fits_hundredths)
            on:input=update on:blur=finish/>
    }
}
