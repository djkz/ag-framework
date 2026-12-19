# AG Framework

Build a Rust web app with one domain model shared by a WebAssembly interface and a native Postgres server. The browser can answer “can I do this?” immediately. The server checks again under a lock when you confirm.

## Kanban for agents

[Run the example](examples/board/README.md) to watch two MCP clients claim tasks, hand work to each other and ask a person to decide. Open **Pocket atlas** as **Lead** with password **Lead**. The board updates while you work. On a phone each lane becomes a collapsible section.

[![Kanban for agents on a wide screen](examples/board/desktop.png)](examples/board/README.md)

## Native MCP

[Expose a typed command](docs/START.md#expose-commands-over-mcp) with `#[tool("Claim a queued task at its current version.")]`. The Rust host serves the tool and its generated schema at `/mcp`. The demo client uses an actor's current workspace grants. Inspect the contract with `./kit plan board` or explain a proposed write with `./kit oracle board --tool`.

## Try the last drill

Sign in as Staff and choose **Customers** to switch [views over one authorized snapshot](docs/RESIDENT.md).

Two people see one drill. Both click Confirm. One loses the response. Can you still tell who owns the reservation?

[Build the pickup desk](docs/LAST-UNIT.md) · [Start your own app](docs/START.md) · [Run the benchmark](docs/CHECKS.md)

Define the permission and transition on the resource. Bind its actions to a row in the view.

```rust
Row::new(&s.name, form_for(s.id))
    .detail(format!("{} available", s.available()))
```

Oracle can explain which actions a user sees and why. The kit handles confirmation, retries and live updates. Your database queries and writes stay on the server.

| Folder | Purpose |
| --- | --- |
| [engine](engine/src/lib.rs) | Rust contracts, Leptos controls, scoped Postgres transactions and an inspector |
| [starter](starter/src/lib.rs) | A small task with an editor and a viewer |
| [drill](drill/src/model.rs) | The Last Unit benchmark, with customers and staff at two pickup desks |
| [examples/board](examples/board/README.md) | One Rust resource shared by a human reviewer and two agents over MCP |
| [checks](checks/drill.mjs) | Browser journeys, interleavings and independent database assertions |

## Play

Follow the [toolchain and database setup](docs/START.md#run-locally). In this checkout, run the following commands.

```sh
(cd examples/mcp && bun install --frozen-lockfile)   # MCP test client
./kit init drill     # once per fresh database
./kit test drill     # builds both targets and tests disposable schemas
./kit run drill
```

Open [Tool desk](http://localhost:5203/) in separate tabs. Log in as `Alice` with password `Alice` in one tab and `Bob` with password `Bob` in another. Choose Downtown in both. Both can review the last drill. Confirm one, then try the other. The winner alone can cancel their own booking. Sign in as `Staff` with password `Staff`. Open **Customers** from the workspace picker to see current reservations and history across all permitted locations. Each booking keeps its own location’s permissions. Review and release the winning reservation there or from the desk queue. The other tab updates automatically after release. North has its own inventory. Use `./kit reminders drill` to run one local inbox delivery pass.

The typed reads require the current [projection views](drill/schema.sql). To keep an older installation intact, use a fresh schema for this version. Run `KIT_SCHEMA=kit_delta ./kit init drill` once, then `KIT_SCHEMA=kit_delta PORT=5206 ./kit run drill`. When upgrading a typed demo to scoped refreshes or changing tables or foreign keys, run `KIT_SCHEMA=kit_delta ./kit watch drill` to refresh [change notifications](engine/watch.sql).

## Inspect a change

[Which calculations can the framework own?](docs/CALCULATIONS.md) follows a shared stock total from a Rust declaration to SQL and a browser consistency check.

[Follow a reservation through the live model](docs/RESIDENT.md#what-belongs-in-the-engine) or [compare Postgres dependencies with actual changes](docs/RESIDENT.md#which-reads-can-postgres-skip).

From a fresh checkout, `./kit plan drill` compiles the current resource and prints its actions and SQL. After initializing Postgres, run `./kit oracle drill --db` to see which tables feed each view and which changes wake the browser. For example, `read_stock` depends on both inventory and reservations. Both should wake a single desk. Equipment names are shared across desks.

The [checks guide](docs/CHECKS.md#inspect-the-decision-that-actually-runs) shows how to explain one decision without a database. Run `./kit change drill` to challenge the compiler, Oracle and the browser with deliberate mistakes in a disposable copy.

## Under the hood

The native host compiles one immutable [read plan](engine/src/pg/reader.rs) per application. Inspect it with `./kit plan drill`. The plan holds action names, relations and SQL. A request supplies a live session, scoped permissions and one transaction. The browser receives the authorized projection. The same [page composition](drill/src/view.rs) drives the browser and the inspector. Oracle can replay an offer for a snapshot without receiving a database connection or write authority.

[Live updates](engine/src/pg/live.rs) use the same resource endpoint as commands. A Postgres notification wakes the host. It rechecks grants, reuses unchanged workspaces during scoped refreshes and sends changed keyed rows together. A new connection starts with a snapshot. The [starter guide](docs/START.md#live-updates) covers expiration, recovery and the limits of this approach.

This boundary assumes trusted application code. The native process and its database adapter can use their ambient system privileges. The kit provides no isolation for untrusted plugins.

## Start clean

```sh
./kit new ../my-project
cd ../my-project
```

The generated directory contains the engine, task example, setup guide and task checks. It excludes Drill, Kanban and their example-specific dependencies. Follow its README. Choose a distinct KIT_SCHEMA if you run multiple copies against one database.

**Local demonstration only.** The loopback server offers synthetic sign-ins. These passwords are public fixtures. Sign out ends the current person's session without signing the other person out. No real account data or messages belong here. The Wasm module is public. All test data is disposable. No deployment or external identity provider is configured.

## License

[MIT](LICENSE). The starter includes a copy of the license.
