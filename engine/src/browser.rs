//! Review is local. Only a current confirmation can hand off to delivery.
mod replica;
use crate::*;
use leptos::prelude::*;
use replica::{Replica, Status};

// Only the mounted page can supply commands. Custom layouts receive finished controls.
fn bind<M: Screen>(
    app: Replica<M>,
    model: &M,
    page: crate::Page<crate::Form<M::Command>>,
) -> crate::Page<AnyView> {
    let render = |form: crate::Form<M::Command>| {
        form.0
            .into_iter()
            .filter_map(|command| button(app, model, command))
            .collect_view()
            .into_any()
    };
    let sections = page
        .sections
        .into_iter()
        .map(|s| Section {
            title: s.title,
            empty: s.empty,
            summary: s.summary,
            rows: s
                .rows
                .into_iter()
                .map(|r| Row {
                    record: r.record,
                    title: r.title,
                    details: r.details,
                    form: render(r.form),
                })
                .collect(),
        })
        .collect();
    crate::Page {
        title: page.title,
        intro: page.intro,
        form: render(page.form),
        sections,
    }
}

fn button<M: Screen>(
    app: Replica<M>,
    model: &M,
    command: M::Command,
) -> Option<impl IntoView + use<M>> {
    let offer = offer(model, &command);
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
                    app.review.set(Some(Intent{id:Uuid::new_v4(),command:command.clone()}));
                }
            }>{label}</button>
        {reason.map(|text|view!{<small>{text}</small>})}
    })
}
fn review<M: Screen>(
    app: Replica<M>,
    model: &M,
    proposal: Intent<M::Command>,
) -> impl IntoView + use<M> {
    let Intent { id, command } = proposal;
    let offer = offer(model, &command);
    let title = offer.label;
    let reason = offer.refusal.as_ref().map(M::refusal);
    view! {
        <form class="review" aria-labelledby="review-title" on:submit=move |event|{
            event.prevent_default();
            if reason.is_none() && app.retire(id) {app.act(command.clone())}
        }>
            <p>{model.context()}</p><h1 id="review-title">{title}</h1>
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

fn views<M: Screen>(model: &M, hash: &str) -> (usize, Vec<Destination<M::Command>>) {
    let pages: Vec<_> = std::iter::once(("", model.page()))
        .chain(model.related())
        .collect();
    let active = pages
        .iter()
        .position(|(path, _)| *path == hash.trim_start_matches('#'))
        .unwrap_or(0);
    (active, pages)
}

fn workspace<M: Screen, V: IntoView + 'static>(
    app: Replica<M>,
    model: &M,
    render: &impl Fn(crate::Page<AnyView>) -> V,
) -> AnyView {
    if let Some(proposal) = app.review.get() {
        return review(app, model, proposal).into_any();
    }
    let (active, mut pages) = views(model, &app.route.get());
    let tabs = (pages.len() > 1).then(|| {
        let links = pages.iter().enumerate().map(|(index, (path, page))| {
            view! {<a href=format!("#{path}") aria-current=(active == index).then_some("page")>{page.title.clone()}</a>}
        }).collect_view();
        view! {<nav class="views" aria-label="Workspace views">{links}</nav>}
    });
    let body = render(bind(app, model, pages.swap_remove(active).1));
    view! { {tabs}{body} }.into_any()
}

pub fn screen_with<M: Screen, V: IntoView + 'static>(
    render: impl Fn(crate::Page<AnyView>) -> V + Send + 'static,
) {
    use wasm_bindgen::JsCast;
    let window = web_sys::window().unwrap();
    let root = window.document().unwrap().get_element_by_id("app").unwrap();
    root.set_text_content(None);
    let path = window.location().pathname().unwrap();
    let target = path.rsplit('/').next().unwrap().parse::<Uuid>().unwrap();
    leptos::mount::mount_to(root.unchecked_into(), move || {
        let app = Replica::<M>::new(target);
        let listener = window_event_listener_untyped("hashchange", move |_| {
            app.review.set(None);
            app.route.set(window.location().hash().unwrap_or_default());
        });
        on_cleanup(move || listener.remove());
        app.follow();
        let page = move || app.model.with(|m| m.as_ref().map(|model| workspace(app, model, &render)));
        view!{
            <div role="status" aria-live="polite">{move||match app.status.get(){
                Status::Forbidden=>"No access".to_owned(),
                Status::Loading=>"Opening…".to_owned(),
                Status::Offline=>"Offline · reconnecting".to_owned(),
                Status::Retry=>"Waiting for confirmation".to_owned(),
                Status::Sending|Status::Ready=>app.message.get(),
            }}</div>
            <button hidden=move||app.status.get()!=Status::Retry on:click=move |_|app.retry()>"Retry same request"</button>
            {page}
        }
    }).forget()
}
