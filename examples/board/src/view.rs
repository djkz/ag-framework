//! The project owns its layout. Both renderers get the same bound controls.
use super::Board;
use leptos::prelude::*;
use std::collections::BTreeSet;

fn task(row: c1::Row<AnyView>) -> impl IntoView {
    let mut entries = row.details.into_iter();
    let latest = entries.next();
    let history = (entries.len() > 0).then(|| {
        view! {
            <details class="history">
                <summary>{format!("History · {}", entries.len())}</summary>
                {entries.map(|entry| view! { <p>{entry}</p> }).collect_view()}
            </details>
        }
    });
    view! {
        <article>
            {row.intro.map(|name| view! {
                <small class="owner"><span class="sr">"Assigned to "</span>{name}</small>
            })}
            <h3>{row.title}</h3>
            {latest.map(|text| view! { <p>{text}</p> })}
            {history}
            <div class="choices">{row.form}</div>
        </article>
    }
}

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    // Live updates replace the projection. Keep the reader's place across them.
    let folded = StoredValue::new(BTreeSet::<String>::new());
    let offset = StoredValue::new(0);
    c1::browser::screen_with::<Board, _>(move |page| {
        let strip = NodeRef::<leptos::html::Div>::new();
        strip.on_load(move |el| el.set_scroll_left(offset.get_value()));
        let count = page.sections.iter().map(|s| s.rows.len()).sum::<usize>();
        let lanes = page
            .sections
            .into_iter()
            .map(|section| {
                let n = section.rows.len();
                let key = section.title.clone();
                let open = !folded.with_value(|set| set.contains(&key));
                let toggle = move |event| {
                    let el = event_target::<leptos::web_sys::Element>(&event);
                    if el.is_connected() {
                        folded.update_value(|set| {
                            if el.has_attribute("open") {
                                set.remove(&key);
                            } else {
                                set.insert(key.clone());
                            }
                        });
                    }
                };
                view! {
                    <section aria-label=section.title.clone()>
                        <details class="lane" open=open on:toggle=toggle>
                            <summary>
                                <h2><i></i>{section.title.clone()}<small>{n}</small></h2>
                            </summary>
                            {section.rows.into_iter().map(task).collect_view()}
                            {(n == 0).then(|| view! { <div class="vacant">"No tasks"</div> })}
                        </details>
                    </section>
                }
            })
            .collect_view();
        view! {
            <div class="project">
                <div><p class="kicker">"PROJECT BOARD"</p><h1>{page.title}</h1></div>
                <p class="who"><span>{page.intro}</span>{format!(" · {count} {}", if count == 1 { "task" } else { "tasks" })}</p>
            </div>
            <div class="lanes" role="region" tabindex="0" aria-label="Task board"
                node_ref=strip on:scroll=move |_| {
                    if let Some(el) = strip.get_untracked() { offset.set_value(el.scroll_left()) }
                }>
                {lanes}
            </div>
        }
    });
}
