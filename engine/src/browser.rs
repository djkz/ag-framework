//! Review is local. Only a current confirmation can hand off to delivery.
mod editor;
mod replica;
mod trace;
mod value;
pub use crate::outbox::SubmissionState;
use crate::*;
pub use editor::{CommandForm, Controls, DirectSubmit, Editor, FieldsEditor, guard_insert};
use leptos::prelude::*;
use replica::{Replica, Status};
pub use trace::page as trace_page;
pub use value::ValueEditor;

#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    /// Address before the push, if known. Resolve against current data before use.
    #[wasm_bindgen(js_namespace=window, js_name=kitOrigin)]
    pub fn origin() -> Option<String>;
    /// Change the current entry without losing its origin or bypassing leave guards.
    #[wasm_bindgen(js_namespace=window, js_name=kitReplace)]
    pub fn replace(hash: &str);
}

// Only the mounted page can supply commands. Custom layouts receive finished controls.
fn bind<M: Screen>(
    app: Replica<M>,
    model: &Resident<M>,
    page: crate::Page<crate::Form<At<M::Command>>>,
) -> crate::Page<AnyView> {
    let render = |form: crate::Form<At<M::Command>>| {
        form.commands
            .into_iter()
            .filter_map(|command| button(app, model.resolve(&command)?, command))
            .collect_view()
            .into_any()
    };
    page.map_forms(render)
}

fn button<M: Screen>(
    app: Replica<M>,
    model: &M,
    command: At<M::Command>,
) -> Option<impl IntoView + use<M>> {
    let offer = offer(model, &command.command);
    if offer.presentation == Presentation::Hidden {
        return None;
    }
    let label = offer.label;
    let reason = offer.refusal.as_ref().map(M::refusal);
    Some(view! {
        <button disabled=move ||reason.is_some()||app.status.get()!=Status::Ready
            on:click=move |_|{
                if app.status.get_untracked()==Status::Ready && app.review.with_untracked(Option::is_none) {
                    app.message.set(String::new());
                    app.review.set(Some(Intent{id:RequestId::fresh(),command:command.clone()}));
                }
            }>{label}</button>
        {reason.map(|text|view!{<small>{text}</small>})}
    })
}
fn review<M: Screen>(
    app: Replica<M>,
    model: &M,
    proposal: Intent<At<M::Command>>,
) -> impl IntoView + use<M> {
    let Intent { id, command } = proposal;
    let offer = offer(model, &command.command);
    let title = offer.label;
    let reason = offer.refusal.as_ref().map(M::refusal);
    view! {
        <form class="review" aria-labelledby="review-title" on:submit=move |event|{
            event.prevent_default();
            if reason.is_none() && app.retire(id) {app.act(command.clone())}
        }>
            <p>{model.context(&command.command)}</p><h1 id="review-title">{title}</h1>
            {reason.map(|text|view!{<p>{text}</p>})}
            <div class="actions">
                <button type="submit" disabled=move||reason.is_some()||app.status.get()!=Status::Ready>"Confirm"</button>
                <button type="button" class="secondary" disabled=move||app.status.get()!=Status::Ready
                 on:click=move |_|{app.retire(id);}>"Cancel"</button>
            </div>
        </form>
    }
}

pub fn screen<M: Screen>() {
    screen_with::<M, _>(|page| {
        let sections = page
            .sections
            .into_iter()
            .map(|section| {
                let empty = section.empty.filter(|_| section.rows.is_empty());
                let rows = section
                    .rows
                    .into_iter()
                    .map(|row| {
                        let details = row
                            .details
                            .into_iter()
                            .map(|detail| view! {<small>{detail}</small>})
                            .collect_view();
                        view! {<div class="row" class:record=row.record>
                            <div><strong>{row.title}</strong>{details}</div>
                            <div>{row.form}</div>
                        </div>}
                    })
                    .collect_view();
                view! {<section><header><h2>{section.title}</h2>{section.summary.map(|text|view!{<small>{text}</small>})}</header>{empty}{rows}</section>}
            })
            .collect_view();
        view! {
            {page.intro.map(|intro|view!{<p>{intro}</p>})}
            <h1>{page.title}</h1>
            {page.form}
            {sections}
        }
    })
}

fn selection<M: Screen>(model: &Resident<M>, route: &str) -> usize {
    route
        .strip_prefix("#view-")
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|n| n.checked_sub(1))
        .filter(|i| *i < model.titles().count())
        .unwrap_or(0)
}

fn workspace<M: Screen, V: IntoView + 'static>(
    app: Replica<M>,
    model: &Resident<M>,
    route: &str,
    render: &impl Fn(crate::Page<AnyView>) -> V,
) -> AnyView {
    if let Some(proposal) = app.review.get()
        && let Some(source) = model.resolve(&proposal.command)
    {
        return review(app, source, proposal).into_any();
    }
    let views = model.views();
    let draw = |page| render(bind(app, model, page));
    if views.len() < 2 {
        return draw(model.page(0)).into_any();
    }
    let entries = model
        .titles()
        .enumerate()
        .map(|(index, title)| (title, format!("#view-{}", index + 1)));
    let selected = selection(model, route);
    let links = entries
        .enumerate()
        .map(|(i, (title, href))| {
            view! { <a href=href aria-current=(selected==i).then_some("page")>{title}</a> }
        })
        .collect_view();
    let panels = views
        .iter()
        .enumerate()
        .filter(|(i, _)| selected == views.len() || selected == *i)
        .map(|(index, v)| {
            let body = draw(model.page(index));
            view! { <div class="panel" role="region" aria-label=v.title>{body}</div> }
        })
        .collect_view();
    view! { <nav aria-label="Views" class="views">{links}</nav>{panels} }.into_any()
}

pub fn screen_with<M: Screen, V: IntoView + 'static>(
    render: impl Fn(crate::Page<AnyView>) -> V + Send + 'static,
) {
    mount::<M>(false, move |app, model, route| {
        model.map(|m| workspace(app, m, route, &render))
    })
}

/// Only a ready read may answer whole-book questions. A preview contains
/// ordered rows only, never grants, commands or inferred totals.
#[allow(clippy::large_enum_variant)]
pub enum Read<M: Screen, T: Keyed> {
    Preview(Rows<T>),
    Ready(M, Controls<M>),
}

pub fn resident<M, T, V>(render: impl Fn(Read<M, T>, &str) -> V + Send + 'static)
where
    M: Screen,
    T: Keyed + Wire,
    T::Key: Send + Sync,
    V: IntoView + 'static,
{
    assert!(M::COLLECTION.is_none());
    let mut preview = document()
        .get_element_by_id("preview")
        .and_then(|el| el.text_content())
        .and_then(|json| serde_json::from_str::<Rows<T>>(&json).ok());
    mount::<M>(preview.is_some(), move |app, model, route| {
        let read = match model {
            Some(Resident::One(desk)) => {
                preview.take();
                Read::Ready(desk.model.clone(), Controls(app))
            }
            Some(Resident::Collection(_)) => unreachable!("single workspace only"),
            None if app.status.get() == Status::Loading => Read::Preview(preview.clone()?),
            None => {
                preview.take();
                return None;
            }
        };
        Some(render(read, route).into_any())
    })
}
/// The last edit can be taken back, from here or with the usual keys.
fn undo<M: Screen>(app: Replica<M>) -> impl IntoView + use<M> {
    // An open form has its own primary action in the same place.
    let form = app.draft.with(Option::is_some);
    app.undo.get().filter(|_| !form).map(|(id, label, _)| {
        view! {
            <div class="kit-undo" aria-live="polite">
                <span>{label}" changed"</span>
                // Keep the cursor where it is. Leaving a value saves it, and that
                // newer edit would be the one taken back.
                <button type="button" on:mousedown=|e|e.prevent_default()
                    on:click=move |_|app.take_back(Some(id))>"Undo"</button>
            </div>
        }
    })
}
/// The text under the cursor has its own undo.
fn writing() -> bool {
    document().active_element().is_some_and(|el| {
        el.matches("input,textarea,[contenteditable]")
            .unwrap_or(true)
    })
}
/// Follow-ups for edits that already left the screen.
fn notices<M: Screen>(app: Replica<M>) -> impl IntoView + use<M> {
    let unread = (app.unread.get() > 0).then(|| {
        view! {
            <div class="kit-notice" role="alert" data-kind="error">
                <span>"Some unsent edits were made on an older version of this page and could not be read. Check your last changes."</span>
                <button type="button" on:click=move |_|app.unread.set(0)>"Dismiss"</button>
            </div>
        }
    });
    let aside = (app.aside.get() > 0).then(|| {
        let text = match app.aside.get() {
            1 => "1 record can't be shown. Its saved data needs repair.".to_owned(),
            n => format!("{n} records can't be shown. Their saved data needs repair."),
        };
        view! {
            <div class="kit-notice" role="alert" data-kind="warning">
                <span>{text}</span>
                <button type="button" on:click=move |_|app.aside.set(0)>"Dismiss"</button>
            </div>
        }
    });
    let outdated = app.outdated.get().then(|| {
        let unsaved = app.has_unsaved();
        let text = if unsaved {
            "A new version is ready. Finish or save your edits, then reload."
        } else {
            "A new version is ready."
        };
        let action = if unsaved { "Reload anyway" } else { "Reload" };
        view! {
            <div class="kit-notice" role="alert" data-kind="warning">
                <span>{text}</span>
                <button type="button" on:click=move |_| { let _ = window().location().reload(); }>{action}</button>
            </div>
        }
    });
    let lost = app.lost.get().map(|stranded| {
        app.model.track();
        let label = stranded.command.action().label;
        let text = format!("{label} · Not saved. {}", stranded.reason);
        let recoverable = app.refill(&stranded.command).is_some();
        view! {
            <div class="kit-notice" role="alert" data-kind="error">
                <span>{text}</span>
                {recoverable.then(|| view! {
                    <button type="button" on:click=move |_| app.resume_stranded()>"Edit again"</button>
                })}
                <button type="button" on:click=move |_| app.lost.set(None)>"Dismiss"</button>
            </div>
        }
    });
    let refused = app.refused.with(|all| {
        all.iter()
            .map(|refused| {
                let id = refused.id;
                let label = refused.command.action().label;
                let overtaken = refused.overtaken;
                let whole = !refused.command.part().is_empty();
                let text = if overtaken {
                    format!("{label} · Someone else saved first. Showing their value.")
                } else {
                    format!("{label} · Not saved. {}", refused.reason)
                };
                let kind = if overtaken { "warning" } else { "error" };
                view! {
                    <div class="kit-notice" role="alert" data-kind=kind>
                        <span>{text}</span>
                        {app.refill(&refused.command).map(|_| if overtaken {
                            view!{<button type="button" on:click=move |_|app.insist(id)>"Use mine"</button>}.into_any()
                        } else if whole {
                            view!{<button type="button" on:click=move |_|app.insist(id)>"Try again"</button>}.into_any()
                        } else {
                            view!{<button type="button" on:click=move |_|app.edit_again(id)>"Edit again"</button>}.into_any()
                        })}
                        <button type="button" on:click=move |_|{app.dismiss(id);}>"Dismiss"</button>
                    </div>
                }
            })
            .collect_view()
    });
    (outdated, unread, aside, lost, refused)
}
fn mount<M: Screen>(
    has_preview: bool,
    mut draw: impl FnMut(Replica<M>, Option<&Resident<M>>, &str) -> Option<AnyView> + Send + 'static,
) {
    use wasm_bindgen::JsCast;
    trace::install();
    let window = web_sys::window().unwrap();
    let root = window.document().unwrap().get_element_by_id("app").unwrap();
    root.set_text_content(None);
    let path = window.location().pathname().unwrap();
    let target = match path.rsplit('/').next().unwrap() {
        "overview" => None,
        id => Some(id.parse::<Uuid>().unwrap()),
    };
    leptos::mount::mount_to(root.unchecked_into(), move || {
        let app = Replica::<M>::new(target);
        let route=app.route;
        let listener = window_event_listener_untyped("kit:route",move |_|{
            app.review.set(None);
            route.set(window.location().hash().unwrap_or_default());
        });
        let leave=window_event_listener_untyped("kit:leave",move |event|{
            if !app.leave(){event.prevent_default();}
        });
        let unload=window_event_listener_untyped("beforeunload",move |event|{
            if app.has_unsaved(){event.prevent_default();}
        });
        // While typing, the browser's own text undo wins.
        let keys=window_event_listener_untyped("keydown",move |event|{
            use wasm_bindgen::JsCast;
            let Some(key)=event.dyn_ref::<web_sys::KeyboardEvent>() else {return};
            if key.key()=="z" && (key.meta_key()||key.ctrl_key())
                && !writing()
                && app.draft.with_untracked(Option::is_none)
                && app.undo.with_untracked(Option::is_some)
            {
                event.prevent_default();
                app.take_back(None);
            }
        });
        on_cleanup(move||{listener.remove();leave.remove();unload.remove();keys.remove()});
        app.follow();
        let page = move || {
            app.redrawing();
            app.model.with(|m| draw(app, m.as_ref(), &route.get()))
        };
        view!{
            <div role="status" aria-live="polite">{move||match app.status.get(){
                Status::Forbidden=>"No access".to_owned(),
                Status::Loading if has_preview=>String::new(),
                Status::Loading=>"Opening…".to_owned(),
                Status::Incomplete=>"Incomplete data · waiting for an update".to_owned(),
                Status::Offline=>"Offline · reconnecting".to_owned(),
                Status::Retry=>"Waiting for confirmation".to_owned(),
                Status::Sending|Status::Ready=>app.message.get(),
            }}</div>
            <button hidden=move||app.status.get()!=Status::Retry on:click=move |_|app.retry()>"Retry same request"</button>
            {move||notices(app)}
            {move||undo(app)}
            {page}
        }
    }).forget()
}
