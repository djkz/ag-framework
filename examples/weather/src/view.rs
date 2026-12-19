use crate::{City, Provider, Query, Sky, Weather, sky};
use c1_connect::{Phase, Read};
use gloo_net::http::Request;
use leptos::{prelude::*, task::spawn_local};

async fn fetch(key: Query) -> Option<Weather> {
    let url = format!(
        "/conditions?city={}&provider={}",
        key.city.name(),
        key.provider.name().to_lowercase()
    );
    let response = Request::get(&url)
        .cache(web_sys::RequestCache::NoStore)
        .send()
        .await
        .ok()?;
    if !response.ok() {
        return None;
    }
    response.json().await.ok()
}

fn icon(path: &'static str) -> impl IntoView {
    view! {<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d=path/></svg>}
}
fn metric(
    label: &'static str,
    path: &'static str,
    value: impl Fn() -> String + Send + Sync + 'static,
) -> impl IntoView {
    view! {<div><dt>{icon(path)}{label}</dt><dd>{value}</dd></div>}
}
const SUN: &str = "M2 18h20M5 21h14M6 15a6 6 0 1 1 12 0M12 2v3M3 6l2 2M21 6l-2 2M1 14h2M21 14h2";
const REFRESH: &str = "M20 11a8 8 0 1 0-2 6M20 4v7h-7";
const TEMP: &str = "M9 13V5a3 3 0 0 1 6 0v8a5 5 0 1 1-6 0M12 10v7M12 17h.01M18 5h3M18 9h2";
const WIND: &str = "M3 8h9a3 3 0 1 0-3-3M2 12h17a3 3 0 1 0-2-5M5 16h9a3 3 0 1 1-3 3";
const DROP: &str = "M12 2C9 7 5 11 5 15a7 7 0 0 0 14 0c0-4-4-8-7-13ZM9 15q0 2 2 3";

#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() {
    leptos::mount::mount_to_body(app);
}
fn app() -> impl IntoView {
    let query = RwSignal::new(Query {
        city: City::Seattle,
        provider: Provider::Rust,
    });
    let sample = RwSignal::new(None::<Sky>);
    let read = RwSignal::new(Read::<Query, Weather>::default());
    let refresh = Trigger::new();
    Effect::new(move |_| {
        refresh.track();
        if sample.get().is_some() {
            read.update(Read::clear);
            return;
        }
        let key = query.get();
        let ticket = read.try_update(|r| r.begin(key)).unwrap();
        spawn_local(async move {
            let result = fetch(key).await;
            read.try_update(|r| r.finish(ticket, result));
        });
    });
    let phase = move || read.with(|r| r.phase());
    let weather = Memo::new(move |_| {
        sample
            .get()
            .map(Sky::sample)
            .or_else(|| read.with(|r| r.value().copied()))
    });
    let canvas = NodeRef::<leptos::html::Canvas>::new();
    canvas.on_load(move |node| sky::mount(node, weather));
    let message = move || {
        if sample.get().is_some() {
            "Sample conditions"
        } else {
            match phase() {
                Phase::Idle | Phase::Loading => "Checking weather…",
                Phase::Current => "Live conditions",
                Phase::Refreshing => "Refreshing…",
                Phase::Stale => "Refresh failed · Last reading",
                Phase::Unavailable => "Unavailable · Retry or try a sample",
            }
        }
    };
    view! {
        <canvas node_ref=canvas aria-hidden="true"></canvas>
        <main>
            <header>
                <div class="brand">{icon(SUN)}"Weather"</div>
                <div class="switch" role="group" aria-label="Weather provider">
                    {[Provider::Rust,Provider::TypeScript].map(|p|view!{
                        <button aria-pressed=move||(query.get().provider==p).to_string()
                            on:click=move|_|{query.update(|q|q.provider=p);sample.set(None)}>
                            {p.name()}
                        </button>
                    })}
                </div>
            </header>
            <section aria-label="Conditions" class="conditions">
                <h1>
                    <label>
                        {move||query.get().city.name()}{icon("M6 9l6 6 6-6")}
                        <select aria-label="City" on:change=move |ev|{
                            if let Some(city)=City::ALL.into_iter().find(|c|c.name()==event_target_value(&ev)){
                                query.update(|q|q.city=city);sample.set(None);
                            }
                        }>
                            {City::ALL.map(|city|view!{<option>{city.name()}</option>})}
                        </select>
                    </label>
                </h1>
                <div aria-live="polite" aria-atomic="true">
                    <div class="temperature" aria-label=move||weather.get().map(|w|format!("{} degrees Celsius",w.temp))>
                        {move||weather.get().map_or("–".into(),|w|w.temp.to_string())}<span>"°"</span>
                    </div>
                    <div class="summary">{move||weather.get().map_or("—",|w|w.sky.label())}</div>
                    <div class="status">
                        <span>{message}</span>
                        <button class="refresh" aria-label="Refresh live weather" hidden=move||sample.get().is_some()
                            on:click=move|_|refresh.notify()>{icon(REFRESH)}</button>
                    </div>
                </div>
            </section>
            <footer>
                <dl>
                    {metric("Feels like",TEMP,move||weather.get().map_or("—".into(),|w|format!("{}°C",w.feels)))}
                    {metric("Wind",WIND,move||weather.get().map_or("—".into(),|w|format!("{} km/h",w.wind)))}
                    {metric("Humidity",DROP,move||weather.get().map_or("—".into(),|w|format!("{}%",w.humidity)))}
                </dl>
                <div class="samples" role="group" aria-label="Preview skies">
                    <button aria-pressed=move||sample.get().is_none().to_string() on:click=move|_|sample.set(None)><i/>"Live"</button>
                    {Sky::ALL.map(|s|view!{
                        <button aria-pressed=move||(sample.get()==Some(s)).to_string()
                            on:click=move|_|sample.set(Some(s))>{s.label()}</button>
                    })}
                </div>
                <a href="https://open-meteo.com/" target="_blank" rel="noreferrer">"Weather data by Open-Meteo ↗"</a>
            </footer>
        </main>
    }
}
