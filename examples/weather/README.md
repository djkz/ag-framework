# One weather view, two providers

Pick a city. Switch from **Rust** to **TypeScript** while a reading is loading. The same WebAssembly app stays mounted. Only the server's way of fetching the reading changes.

<p>
  <img src="previews/Clear.jpg" width="30%" alt="Clear sample with a low sun above the valley">
  <img src="previews/Rain.jpg" width="30%" alt="Rain sample with streaks across the mountains">
  <img src="previews/Snow.jpg" width="30%" alt="Snow sample with layers of falling flakes">
</p>

## Try it

Use the [Rust, Wasm and Bun setup](../../docs/START.md#run-locally). Skip Postgres. Run these commands from the repository root.

```sh
./kit build weather
./kit run weather
```

Open [localhost:5212](http://127.0.0.1:5212/). Choose **Live** to fetch current conditions or **Clear**, **Cloudy**, **Rain** or **Snow** for a local sample. Changing the city or provider returns to Live. The sample values are illustrative. The scene shows a stylized valley for every city.

Live data comes from [Open-Meteo](https://open-meteo.com/en/docs). This demo uses its [non-commercial free service](https://open-meteo.com/en/terms). Check the terms before deploying your own app.

## What changes when I switch?

[The server](src/provider.rs) takes a city and provider from a closed set. It looks up the coordinates and builds the request. The native branch runs a blocking Rust HTTP client on a worker. The TypeScript branch runs [this script](src/provider.ts) under Bun.

```rust
let response: Response = match query.provider {
    Provider::Rust => tokio::task::spawn_blocking(move || native(request))
        .await
        .ok()??,
    Provider::TypeScript => c1_connect::bun(include_str!("provider.ts"), request, LIMIT)
        .await
        .ok()?,
};
```

Both implementations ship in the server binary. The TypeScript branch needs Bun on the host's PATH. The browser receives only a validated weather reading. Rust checks the coordinates and units' ranges and maps the weather code to a sky once for both providers.

The [script runner](../../lib/connect/src/script.rs) starts a fresh process for each call. It passes JSON on stdin, caps stdout at 64 KiB and applies the caller's deadline. Use trusted scripts only. They can access the host filesystem. A per-call process is a simple fit for infrequent reads. Measure startup cost before using this for frequent updates.

## What stays the same?

[The view](src/view.rs) owns a single `Read<Query, Weather>`. Each request gets a ticket. A city or provider change hides the old value immediately. A refresh for the same key keeps the last reading visible and labels it stale on failure. An older ticket can never replace a newer result, even when you switch Seattle → London → Seattle.

[The renderer](src/sky.rs) maps weather to uniforms for a [WebGL2 fragment shader](src/sky.frag). A frame needs no network calls or DOM diff. Reduced motion freezes the scene. If WebGL2 is unavailable, a CSS background keeps the readings usable.

## Verify it

```sh
./kit oracle weather
./kit test weather
```

The [Oracle](../../engine/src/fsm/verify.rs) explores the same finite phases used by [the read lifecycle](../../lib/connect/src/lib.rs). It checks that a key change enters Loading, a late event preserves the phase and clearing returns to Idle. The Rust test checks actual ticket identity and values. The [browser test](../../checks/weather.mjs) uses a local upstream to compare requests, inject a bad response, delay Seattle until London is visible and inspect the rendered skies. No live service is needed for those checks.

Use this pattern for replaceable reads. Writes need their own authorization and receipt handling. A dropped reply to a write can still mean the provider committed it.
