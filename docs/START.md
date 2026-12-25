# A Rust app with a shared decision

Build one Rust crate for the browser and the server. The browser keeps an authorized model in memory and evaluates actions locally. The server checks the current grants and model again inside a Postgres transaction. A live stream updates the open views.

Start with a single task. Editor can complete and reopen it. Viewer can read it. The two sessions show how the same resource yields different controls.

## Run locally

Use a Rust toolchain supporting edition 2024, Bun, psql and Docker. Install the browser tools once per checkout.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.130 --locked --root .lab/wasm
env -u NODE_OPTIONS bun install --frozen-lockfile
env -u NODE_OPTIONS bunx playwright install chromium
```

Use an isolated demo database. Skip this command if the local c1 database is already running on 5560. Stopping this disposable container erases the database. To keep an older database on 5560, use a separate container name, publish 5561 instead and set `export KIT_PG_PORT=5561` for all kit commands.

```sh
docker run --rm -d --name c1-native-pg --tmpfs /var/lib/postgresql \
  -e POSTGRES_USER=c1 -e POSTGRES_PASSWORD=lab_only -e POSTGRES_DB=c1 \
  -p 127.0.0.1:5560:5432 postgres:19-alpine
```

### Run the starter

For a different example, continue with its README here.

Once Postgres accepts connections, initialize the schema once. Checks use separate temporary schemas. Open [the task](http://localhost:5203/) after starting the server.

```sh
./kit init starter
./kit db-check starter
./kit test starter
./kit run starter
```

Log in as `Editor` with password `Editor` or `Viewer` with password `Viewer`. Choose **Check the packing list**. Only Editor can confirm a change. Open the root in another tab to compare both accounts, or run `./kit console starter Editor` for a local REPL / MCP session.

After changing code use `./kit build starter` and restart the server. Set `PORT=5204` before the run command to use another port. Set `KIT_SCHEMA=my_task` on init and run to give another copy its own tables. Use lowercase letters and underscores.

## Build a feature

Start in `starter/src/lib.rs`. Follow **Complete task** from `Task::next` to the `Command` enum and its `Operation` / `Effect` implementations. `Policy::Covers(&[Atom::Edit])` checks the Edit atom, the transition rejects an outdated choice, and `Screen::page` binds the form. When adding a command, implement `Operation`, `Effect`, and `Persist`, then run `./kit check starter`.

### Choose the input to the form

| What the model knows | What to pass in `Screen::page` or a row |
| --- | --- |
| One specific command | `c1::Form::single(cmd)` |
| A typed ID shared by all commands for this row | `c1::form_for(item.id)` |
| The record’s state selects the commands or supplies a version | `c1::form_for(item)` where `item` is a reference. Implement `c1::ActionsFor<&Item>` on the command enum. |

`#[derive(c1::Actions)]` groups variants by payload type and wires `Dispatch`, `Operation`, `Effect` and `Persist`. Only commands marked `#[tool("...")]` become HTTP MCP write tools.

For schema changes, add a new SQL file under `starter/migrations/`, register it in `Store::MIGRATIONS`, update `starter/views.sql`, and run `./kit db-check starter --write` to regenerate `starter/src/store/db.rs` and `starter/ONTOLOGY.md`. Every write uses declared `c1::statements!` (`insert`, `update`, `lock`, `lock_many`, `lock_under`, `exists`) compiled to positional binary Postgres queries—no JSONB blobs or raw SQL strings.

Use `./kit plan starter`, `./kit uses starter TaskRow.done`, and `./kit graph starter --db` to inspect reads, field reach and lock graphs. [Inspect the decision](#inspect-a-resource) on a sample model. Give `checks/starter.mjs` an independent expectation about who can act and what gets saved. Run `./kit test starter`.

The package name, the Resource NAME and the folder agree. Keep one resource per application in this kit. Each command holds only the row locks and named advisory holds derived from its declared statements—never a coarse workspace lock. Other database writers must respect the same schema and triggers. The engine assumes a record belongs to one target.

Keep small models in one file. When splitting one, declare each shared module with Rust `mod`. The kit compares `src/model.rs`, `src/model/*.rs` and `src/model/*/mod.rs` with Cargo's compiled inputs. `./kit oracle starter` checks the native build. `./kit build starter` checks both targets. Put platform-specific helpers below a shared module or outside these roots. Files never grant access.

## Optional inputs

The starter has no dependency on `lib/fields`. From the project root, choose `date`, `usd` or both.

```sh
cargo add -p starter --path lib/fields --features date,usd
```

Use the controls in a Leptos view. Keep the draft signals outside a live redraw if edits should survive it.

```rust
use c1_fields::{CalendarDay, DateField, Usd, UsdField};
use leptos::prelude::*;

let day = RwSignal::new(String::new());
let price = RwSignal::new(String::new());
view! {
    <label for="day">"Date"</label>
    <DateField id="day" draft=day/>
    <label for="price">"Price (USD)"</label>
    <UsdField id="price" draft=price/>
    <output>{move || day.get().parse::<CalendarDay>().ok()
        .map(|v| v.date().to_string())}</output>
    <output>{move || price.get().parse::<Usd>().ok().map(|v| v.cents())}</output>
}
```

| Feature | Browser | Shared Rust value |
| --- | --- | --- |
| `date` | `DateField` groups digits as `MM/DD/YYYY` | `CalendarDay` parses a real calendar day without a time zone |
| `usd` | `UsdField` groups thousands and fills cents on blur | `Usd` parses nonnegative amounts into exact `i64` cents |

Both fields refuse extra digits in a full segment and reject an oversized paste as a whole. An impossible date or ambiguous amount like `1,23` stays editable. Parse the draft again when admitting a command. The app owns its labels, validation messages and business rules. The controls never submit a command.

## Scope

The login form runs only in local demo mode. Passwords here are public fixtures. The host checks the Argon2id hash and issues an eight-hour session. Each login has a separate private cookie and a public session ID for matching replies. Signing out ends the current session.

An `access` row grants a person membership in one target with a `read_reach` (`'own'` or `'whole'`). Additional per-atom rights live in normalized `access_atoms(actor, target, atom, reach)` rows, constrained by a foreign key against `c1_known_atoms` (verified at startup against `Resource::ATOMS`). A missing atom denies the action. Add a row to `timed_grants` for a temporary permission on an existing target. The interval includes its start and excludes its end. The transaction resolves permission and holds row/advisory locks before running the transition. A receipt requires the same effective permissions.

Every projection view supplies `target_id`, `sort_key` and `id` (and optionally `owner_id` for own-scoped rows or `only_for` for viewer-private rows). If a table or any FK ancestor has `owner_id`, the engine requires its read view to expose `owner_id` and its Rust row to declare `mine: bool`. Keep private fields out of the view. Joins and aggregate definitions are trusted application code.

For a list with stable keys, derive `c1::Keyed` on a row with an `id` field and use `c1::Rows<Item>` in the model. The key type must implement `Copy + Ord`. Use `items.get(id)` for lookups and `items.iter()` for query order. Deserialization rejects duplicate IDs. Use distinct ID types for different entities. A relationship needed by a selector must appear explicitly in the authorized SQL projection. The reader removes internal scope columns.

Derive `c1::Replicated` on the root model. The derive binds direct fields spelled `Rows<T>` to their field names. Keep the wire name and the Rust field name identical. Other fields use snapshot replacement. Mount a collection of the same name in `Store::READ` for each replicated field. A detail read supplies scalar fields. Row deltas require unique string IDs that deserialize to the key type.

For a repeated count by key, use `Rows<Item, Group>` and implement `c1::Membership<Item>` on a small ordered, copyable key. Return `Some(key)` when that row contributes and `None` otherwise. Read `items.count(key)`. The runtime builds counts on load and replaces contributions when rows change. Use only facts from that row. A clock, a policy lookup or another collection can change without a row edit.

To compare a stream against fresh reads, pipe JSON into `./kit oracle starter --replay`. Supply `initial` (the snapshot event) and `steps` (each with the delta `event` and the independently fetched `expected` model for that revision). Start a new trace after a snapshot. Keep the same user and pause concurrent writes between each event and read.

## Choose where a calculation runs

For a keyed row, place `#[calculation(remaining = capacity.saturating_sub(used))]` or `#[calculation(ready = enabled && approved)]` after its derive. Call `row.remaining()` or `row.ready()`. The first accepts two `u32` fields, the second two booleans. The derive checks the operands and generates Rust methods. The plan reports named inputs and SQL expressions over a complete authorized JSON row aliased as `r`. Normal reads use the Rust method. Keep other calculations in ordinary Rust.

For a total visible to **every reader of the parent at one target**, declare `#[target_count(rooms.used = bookings.room_id if active, scope = site)]` after the root's `c1::Replicated` derive.

- Mount `rooms` as a list. Give its Rust row a `used: u32` field. Leave that field out of `read_rooms`.
- Mount `bookings` as a list or owned relation. Its physical table must have that name. Its Rust and SQL rows must agree on the parent key `room_id` and boolean `active`. The table's `site` column must carry the target ID. The visibility of this count is a product decision. It can reveal activity hidden by ownership.
- The server counts directly from that table at the parent's target. Personal snapshots use the supplied count. For a collection, the widening atom on an owned child must match the collection grant. The browser and native inspector then check each total from the complete set of children. This contract excludes pagination and partially loaded histories.

Run `./kit plan starter` for the generated SQL and `./kit oracle starter --db` after initialization for database coverage. Replace `starter` with the application name.

## Render the page

Call `c1::browser::screen::<Task>()` for the standard layout. For a custom layout, `screen_with` passes a page with the controls already bound. Place `page.form` or each `row.form` directly. Keep command selection in the model.

```rust
c1::browser::screen_with::<Task, _>(|page| view! {
    <article>
        <h1>{page.title}</h1>
        <p>{page.intro}</p>
        {page.form}
    </article>
})
```

Set `Screen::CSS` to `include_str!("style.css")` to append app styles to the host stylesheet. Use `row.intro` for a short caption above a record. In `Screen::context(&self, command: &Self::Command)`, use the selected command to identify what the user is confirming.

The public Wasm bundle contains the rules. Keep private fields and secrets on the server. This kit includes no production identity provider. Reload recovery uses session storage in the original tab.

### Combine workspaces

Keep the default `Screen::page` for a single workspace. When several views share one authorized set of workspaces, set `Screen::COLLECTION` to `Some(Collection { requires, validate, views, together })`. The picker links to the first view for a user with the required atom on at least one workspace. Reserve the field name `workspaces` for the combined snapshot.

- `validate` receives `&Records<Self>` for each new snapshot or changed batch. Check the consistency conditions that must hold before a view can use it. Return an error to clear invalid data and retire the review.
- Each `View` supplies a unique title and a function that takes the records and an empty `BoundPage<Command>` carrying that title. Add sections and return the page. Set `together` to `None` or supply a label to display all views together.
- Use `workspace.page()` to reuse bound sections. For regrouped records, carry `workspace.origin()` with each row and call `row.at(origin)`. Each command goes to its source workspace. Keep selectors narrow by passing only the facts they read.
- Pass the snapshot model to Oracle to inspect controls for each view. An invalid collection fails inspection.

This experiment supports one combined scope per resource. Switching views uses the same records. The server keeps the previous projection per subscription. A scoped change refreshes affected workspaces. Access is rechecked for every workspace before reuse. Use it for bounded sets.

## Expose commands over MCP

The [Rust MCP SDK](https://github.com/modelcontextprotocol/rust-sdk) runs in the app host. Opt in per command. The browser keeps its regular controls. A generated tool constructs the same command and submits it to the same transaction.

In the app manifest enable the `mcp` feature on the existing engine dependency. No schema dependency is needed for a command with no input.

```toml
c1 = { path = "../engine", features = ["mcp"] }
```

For example, to let agents mark the starter task complete, add one attribute to the existing command enum.

```rust
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, c1::Actions)]
pub enum Action {
    #[tool("Mark the task complete.")]
    Complete,
    Reopen,
}
```

`complete` accepts a workspace UUID called `target` and a fresh operation UUID called `request`. `Reopen` stays outside the tool catalog. If a command has a payload, such as `Claim(Ticket)`, the tool also takes `input` with the payload's Serde shape. Derive `#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]` on custom payload types and add `schemars = { version = "1", features = ["uuid1"] }` under the native dependency table. Use `#[serde(deny_unknown_fields)]` on input structs. Run `cargo check -p starter` to refresh the lockfile, then rebuild with `./kit build starter` and restart the app.

Run `./kit plan starter` to see the generated tool schemas. Each opted-in resource also exposes `workspaces` and `read`. The first returns the caller's visible workspaces. The second takes `target` and returns the same scoped model a browser gets for that workspace. Review what this projection contains before opting in.

### Try the local transport

Run `PORT=5203 ./kit run starter`. In another terminal, sign in using a local demo identity and pass the resulting session token to your MCP client. This shell example uses curl and jq.

```sh
export KIT_AGENT_TOKEN="$(curl -fsS http://127.0.0.1:5203/mcp/login \
  -H 'Content-Type: application/json' \
  -d '{"username":"Editor","password":"Editor"}' | jq -er .token)"
```

For a [Codex MCP client](https://developers.openai.com/codex/mcp), start the client with that environment and use this configuration.

```toml
[mcp_servers.tasks]
url = "http://127.0.0.1:5203/mcp"
bearer_token_env_var = "KIT_AGENT_TOKEN"
```

The local kit uses [Streamable HTTP](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports). The kit mounts these routes only in demo mode with at least one exposed command. The token lasts up to eight hours. Request a fresh one after expiry. A session belongs to one actor. To give an agent different rights, use a separate actor with its own grants. Fixture passwords are public. Keep the demo on loopback.

### Under the hood

The server checks the bearer session on each request. `tools/list` describes the app's published commands. A listed command may still be refused. The server checks current grants after acquiring the workspace lock, evaluates policy and transition, and saves the change with a receipt. Reuse the same request UUID for an identical retry. The actor and grants come from the database for the requested workspace. Tool arguments cannot override the actor.

To inspect a proposed write offline, pipe `[snapshot, {"name":"complete","arguments":{"target":"…","request":"…"}}]` with real UUIDs to `./kit oracle starter --tool`. Use the model returned by `read` for the snapshot. Oracle decodes the same tool call and explains the offer for that snapshot. Only a live commit checks current access and writes a receipt.

## Postgres connections

A server shares a query pool across browser and MCP requests. Set `C1_PG_POOL_SIZE` to the number of queries you want to allow concurrently per process (default 20). Budget one more connection for LISTEN. A live tab holds no pool slot between requests. Checkout waits up to five seconds, including connection setup.

The kit commands use a loopback database. To connect a built binary to an existing database, provide its URL in `C1_DATABASE` with the schema search path. Remote TCP connections verify the certificate and hostname using the system roots. For a private CA set `C1_PG_CA_FILE` to the path of its PEM bundle.

After building Starter, check the connection against an initialized demo schema. This example uses a private CA. The kit commands set their own local URL, so run the binary directly.

```sh
export C1_DATABASE="${DATABASE_URL}?sslmode=verify-full&options=-csearch_path%3Dkit_starter"
export C1_PG_CA_FILE=/path/to/ca.pem
target/debug/starter --oracle-db
```

This example assumes `DATABASE_URL` has no query string. If it already has options, append the new ones with `&`. To open the loopback demo with the same settings, run `C1_DEMO=1 target/debug/starter` against synthetic data only.

Use transaction-local settings for per-request context because a connection can serve different sessions.

## Live updates

Open the task as Editor and Viewer. Complete it as Editor. The viewer should see **Reopen task** without reloading, with the control still disabled.

`./kit init starter` installs triggers on ordinary tables in the kit’s dedicated schema. For an older installation or after adding tables or changing foreign keys, run `./kit watch starter` with the same `KIT_SCHEMA`. Use only a dedicated kit schema. The installer creates or replaces kit triggers throughout it.

The installer creates the internal `c1_stamps` table. A scoped change updates a stamp in the same transaction. A move touches the source and destination. Shared changes update a common stamp. Stamps support equality checks only. They carry no rows or authority.

The host listens once per process. The installer follows foreign keys to `targets.id`, including matching positions in composite keys. A table with one identifiable workspace column can wake just that workspace. Session and grant edits wake the actor’s open workspaces. Changes to shared tables, ambiguous keys and truncations wake all subscribers in the schema. This assumes workspace-local reads on scoped tables. Cross-workspace joins, external writers outside the schema and arbitrary time-dependent views require separate review.

| Event | Framework behavior |
| --- | --- |
| Open or reconnect | Subscribe before reading. Send a fresh authorized snapshot over server-sent events. |
| Committed change | Recheck grants, read changed workspaces and send changed keyed rows together. A new scope, changed scalar or unsupported edit requires a snapshot. Loss of all access clears the view. |
| Waiting | Release the database connection. Read again at the nearest timed grant boundary, session expiry or 30 seconds. |
| Confirm | Keep the stream open. The browser requests a minimal POST receipt. A lost reply retains the original request ID for retry. |
| Listener error | Refresh subscribers and retry the database listener every four seconds. |

The browser keeps the last model for local decisions. Every server read, command and receipt replay checks authority again. A disconnected client can retain data already received. Reconnection replaces it. The demo uses one event stream per open workspace tab. Test connection limits before deploying on HTTP/1.1.

Each delta names its base and next revision. A gap discards the invalid state and reconnects for a snapshot. Revisions last for one connection. The browser can receive a receipt before or after the data update. A receipt acknowledges a write and never replaces local records.

## Inspect a resource

Pipe a synthetic model and command to the native inspector. The inspection commands rebuild the native binary when the Rust source changes.

```sh
echo '[{"title":"Check the packing list","tasks":[{"id":"00000000-0000-4000-8000-000000000001","done":false,"version":1}],"access":{"read":true,"edit":true}},{"Complete":"00000000-0000-4000-8000-000000000001"}]' | ./kit oracle starter
```

Pass only the model object to inspect all candidate controls. An editor sees an enabled action. A viewer sees the same action disabled. Use `Screen::hide` to omit a control for a particular refusal. Changing either completion or edit authority changes the refusal. This uses the same offer as the browser. The `rows` array names the rows that actually bind this command. For an open task, try `"Reopen"`. The decision still explains a hypothetical request, but `rows` is empty. An observed change identifies a dependency. Sampling can miss others.

After `./kit init starter`, run `./kit oracle starter --db`. Look for `read_task` → `tasks` → `id`. This read-only check follows Postgres view dependencies, checks enabled change and truncate triggers and prepares the compiled projection. A `wake` of `*` means every workspace in the schema. A `gap` identifies missing coverage and exits with status 1. Inspect the named table and rerun `./kit watch starter` after schema changes. Connection or query errors exit with status 2.

`./kit test starter` checks the catalog in a disposable schema. It also compares the visible controls’ accessible names and availability against the mounted page. Keep independent expectations about who may act and what gets saved. A missing business rule can fool both the page and the inspector.

## Optional external reads

Add `c1-connect = { path = "../lib/connect" }` to the starter's dependencies. Run `cargo check -p starter` to refresh the lockfile. You can remove the unused library directory in projects without external reads.

Use one `Read` per independent display. Include every input that changes whose answer belongs there in the key. Clear the read when its owner leaves.

```rust
use c1_connect::{Phase, Read};

let mut read = Read::default();
let first = read.begin("Seattle");
let second = read.begin("London");
read.finish(second, Some(12));
read.finish(first, Some(22));
assert_eq!((read.phase(), read.value()), (Phase::Current, Some(&12)));
```

A same-key refresh retains the previous value. Finish with `None` on failure to mark it stale. A new key starts empty. Use `c1_connect::oracle()` in a native check to verify the phase laws. On the server, `c1_connect::bun` can call a trusted TypeScript script with a JSON input, typed result and deadline. It requires Bun at runtime. Keep state-changing operations on the command and receipt path.
