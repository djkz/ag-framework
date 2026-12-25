# AG Framework

**Keep an authorized working set in the browser. Run the same Rust decision when the user clicks and again inside the Postgres transaction.**

An app crate builds twice. In WebAssembly, Leptos renders a typed model and asks it what the user can do. On the server, Axum runs the same policy and transition against current data inside a Postgres transaction. An MCP client can submit the same command.

[Start a project](docs/START.md) · [How it works](docs/ARCHITECTURE.md) · [Expose MCP tools](docs/START.md#expose-commands-over-mcp) · [MIT](LICENSE)

## What happens on a click?

Imagine two people looking at the last available item. Both browsers can offer **Reserve**. One person confirms while the other is still reading.

```text
Browser · Rust / Wasm                             Server · Rust / Axum
┌─────────────────────────┐                       ┌──────────────────────────┐
│ Authorized model        │   confirm intent      │ Authenticate and lock    │
│   → policy + transition │ ────────────────────▶ │   → policy + transition  │ ◀── MCP
│   → controls and views  │ ◀──── receipt ─────── │   → persist in Postgres  │
└─────────────────────────┘                       └──────────────────────────┘
             ▲                                                 │
             └──────── scoped snapshot or delta over SSE ───────┘
```

The first commit changes availability. The second browser receives the update and recalculates its controls. If the second person confirms before seeing the update, the server still checks availability under the lock. If the winning reply went missing, retrying the same intent recovers its receipt.

## What stays local?

A search over loaded rows, a different sort order and a detail view can all use the same in-memory model. Switching between them needs no HTTP request. The browser uses Rust collections and the DOM, with no embedded database or separate JavaScript UI framework.

The tradeoff is the initial transfer and the memory needed to hold the authorized set. A small network delta can still require a substantial database read. [Follow a change through the engine](docs/ARCHITECTURE.md) for the current boundaries and the design for larger working sets.

## What do I write?

Define a [resource](starter/src/lib.rs) with typed commands, policies and transitions. Bind commands to the page. Declare the [read and persistence adapter](starter/src/store.rs), its [migrations](starter/migrations/0001_starter.sql) and [SQL views](starter/views.sql). The framework handles confirmation, retries, row-level locking and reconciliation.

```rust
// In Screen::page, the model selects the next command.
c1::Page::new(&self.title)
    .form(c1::Form::single(cmd))
```

A custom Leptos layout receives controls with their decisions already bound.

```rust
view! { <article><h1>{page.title}</h1>{page.form}</article> }
```

[Oracle](docs/START.md#inspect-a-resource) inspects the compiled application. `./kit db-check` verifies migrations, generated Rust table bindings, [ONTOLOGY.md](starter/ONTOLOGY.md) and live Postgres catalog coverage. `./kit console <app> <actor>` opens an interactive REPL or stdio MCP session against the same host. `./kit uses` and `./kit graph --db` trace fields and locks across the codebase.

## Start clean

```sh
./kit new ../my-app
cd ../my-app
```

Follow the generated README for the toolchain and database setup. The export includes the engine, starter, checks and [optional date and USD inputs](docs/START.md#optional-inputs). The included host runs on loopback with public demo credentials. Use synthetic data.

The server shares a [Postgres connection pool](docs/START.md#postgres-connections) across requests and keeps one dedicated listener for live updates. Remote databases use verified TLS. To check the pool and listener against a disposable database in this repository, run `./kit build drill` and `./checks/pg-tls` with Docker, OpenSSL and psql installed.

## Examples

Start with the smallest example that has your command’s inputs.

| What does the action need? | Where to start |
| --- | --- |
| The next step on one task | [Starter](starter/src/lib.rs) chooses Complete or Reopen in `Task::next`. |
| A row ID | [The Last Unit](examples/drill/README.md#change-a-reservation-rule) binds Reserve to inventory and Cancel to a reservation. |
| A particular version of a record | [Kanban for agents](examples/board/README.md#change-a-review-decision) binds decisions to the card under review. |
| A replaceable external read | [Weather](examples/weather/README.md) switches between Rust and TypeScript providers under one WebGL sky. No database required. |
