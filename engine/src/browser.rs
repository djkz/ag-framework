//! Review is local. Only a current confirmation can hand off to delivery.
mod replica;
use crate::*;
use leptos::prelude::*;
use replica::{Replica, Status};

// Only the mounted page can supply commands. Custom layouts receive finished controls.
fn bind<M: Screen>(
    app: Replica<M>,
    model: &Resident<M>,
    page: crate::Page<crate::Form<At<M::Command>>>,
) -> crate::Page<AnyView> {
    let render = |form: crate::Form<At<M::Command>>| {
        form.0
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
                    app.review.set(Some(Intent{id:Uuid::new_v4(),command:command.clone()}));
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
                            <div>
                                {row.intro.map(|text| view! { <small>{text}</small> })}
                                <strong>{row.title}</strong>{details}
                            </div>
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
    use wasm_bindgen::JsCast;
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
        let listener = window_event_listener_untyped("hashchange",move |_|{
            app.review.set(None);
            route.set(window.location().hash().unwrap_or_default());
        });
        on_cleanup(move||listener.remove());
        app.follow();
        let page = move || app.model.with(|m| m.as_ref().map(|model| workspace(app, model, &route.get(), &render)));
        view!{
            <div role="status" aria-live="polite">{move||match app.status.get(){
                Status::Forbidden=>"No access".to_owned(),
                Status::Loading=>"Opening…".to_owned(),
                Status::Incomplete=>"Incomplete data · waiting for an update".to_owned(),
                Status::Offline=>"Offline · reconnecting".to_owned(),
                Status::Retry=>"Waiting for confirmation".to_owned(),
                Status::Sending|Status::Ready=>app.message.get(),
            }}</div>
            <button hidden=move||app.status.get()!=Status::Retry on:click=move |_|app.retry()>"Retry same request"</button>
            {page}
        }
    }).forget()
}
