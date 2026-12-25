# A resident model with a server commit

A browser can know whether an action makes sense given what it has seen. Only the server can decide whether it still makes sense when the write arrives. AG Framework shares the code for that decision and keeps the two moments explicit.

## Where the code runs

| Code | Browser | Host |
| --- | --- | --- |
| Rust resource | Compute an offer from the current snapshot | Decide against freshly authorized data |
| Page definition | Bind actions to controls | Let Oracle inspect the same bindings |
| Leptos view | Render HTML into the DOM and handle local interaction | Excluded from the native build |
| Store | Excluded from the Wasm build | Compile scoped reads, persist changes and record receipts |
| Optional MCP tools | No server code in the bundle | Decode typed arguments and call the same commit function |

The Wasm bundle is public. Keep credentials and privileged fields in the native adapter. A hidden control is a presentation choice. A field the user may never see must be excluded from their projection.

## One decision, two moments

The [resource contract](../engine/src/lib.rs) gives a command a policy and a transition. The [decision function](../engine/src/policy.rs) checks the policy against the model's permissions before calling the transition. Policies can require a workspace grant, two grants together or a grant plus ownership.

A browser offer is enabled, disabled with a reason, or hidden. The view chooses where to place a bound form. It has no second test for ownership or availability. If a live update hides the command or removes its binding, the browser retires its open review. A later grant cannot reopen that review by itself.

The host authenticates the caller, takes only the row locks and named advisory holds derived from the command's declared statements, and resolves current grants including timed ones. It checks for an existing receipt and otherwise runs the decision and saves the accepted change and receipt via positional binary Postgres queries in one [transaction](../engine/src/pg.rs). Unrelated rows in the same workspace do not contend.

An [MCP tool](../engine/src/pg/mcp.rs) is an opt-in command with a generated input schema. Discovery tells a client which operations the application publishes. The same actor can be allowed to run one of those operations in one workspace and refused in another. Every call passes through the corresponding read or write check.

## Interaction without a round trip

A [keyed collection](../engine/src/rows.rs) shares indexed blocks through `Arc`. Several views can borrow the same authorized records. Grouping them differently does not require copying the whole set into another store. A local filter can still scan every row.

For a view spanning workspaces, each action retains its source. Two rows can sit next to each other without combining their grants. The [collection tests](../checks/resident.mjs) switch between views without fetching and compare each bound command with its source.

Local interaction and a confirmed write have different lifetimes. Before submitting, the [browser replica](../engine/src/browser/replica.rs) records the intent in that tab's session storage. An uncertain delivery keeps its UUID. A retry with the same actor, target, request, command and permissions can recover the original receipt. Reusing the ID for a different command conflicts. The browser obtains confirmed domain state from the live stream. A receipt answers whether a command committed, even when a subsequent command has already changed the row again.

## How a database change reaches a tab

1. The host subscribes before reading. The first authorized snapshot establishes a revision for the connection.
2. [Postgres triggers](../engine/watch.sql) use validated foreign keys to identify workspace scope where possible. A shared listener receives notifications. A notification is a reason to reread data and carries no authority.
3. The [host](../engine/src/pg/live.rs) filters wakeups and rechecks access. For combined reads it can reuse unchanged workspaces. Shared changes or gaps can require a broader refresh. Deadlines also cover expiring permissions and recovery.
4. The host sends compatible keyed edits together over server-sent events. A changed scope or incompatible shape can require a fresh snapshot. The browser rejects a delta with the wrong base revision.
5. On `Refresh::Revoked`, the tab clears its resident model and pending review and enters `Forbidden`. Delivery takes time. The server independently checks access on every write.

**Measure the read and the payload separately.** In the [scoped-read check](RESIDENT.md), one update reevaluates three stock rows in the affected workspace and zero in the other. The [delta implementation](../engine/src/delta.rs) still converts changed projections to JSON values for comparison. Count rows evaluated in Postgres separately from bytes sent to the browser.

## Designing for 100,000 records

Suppose a user can search 100,000 records. First choose the smallest authorized projection that answers their common questions. Measure cold transfer, resident memory and time per interaction separately. When the set is too large, narrow the projection before optimizing the renderer.

A separate prototype explored the following extensions. They are design references for the public engine. The checkout currently starts with a complete authorized snapshot.

| Experiment | What the design protects |
| --- | --- |
| A 40-row preview followed by a complete model | Separate `Preview` and `Ready` types make full-set calculations require a complete input. The preview uses the same scope and ordering. |
| A local editor and navigation keyed by identity | Live refreshes can preserve unfinished typing. Returning to a list can restore focus and scroll even with motion disabled. |
| Keyed writes and indexed refreshes | A row-local operation can use a narrower lock and typed row comparison when its dependencies permit it. Membership, order or scope changes need a broader read. |
| Separate receipt and model notifications | Recording delivery can avoid waking readers when the visible projection cannot change. |

The record count is a sizing example. Performance depends on row shape, device, network and query plan.

## What Oracle can establish

| Question | Evidence |
| --- | --- |
| What does this resource load and expose? | `./kit plan starter` prints the compiled SQL, relations and actions, plus schemas for enabled MCP tools. |
| Can a source change reach the subscriber? | `./kit oracle starter --db` checks live catalog dependencies and trigger coverage. Startup refuses uncovered declared reads or counts. |
| Why did this action disappear? | `./kit oracle starter` inspects a supplied snapshot or a snapshot and command. Bounded probes vary fields and report observed changes to controls and offers. |
| Would an agent get the same decision? | With MCP enabled, `--tool` decodes a proposed tool call through the live command decoder and explains the same offer offline. |
| Did a stream preserve the expected state? | `--replay` applies recorded events through the [replica update path](../engine/src/oracle/replay.rs) and compares the result with expected projections and indexes. |

A probe identifies a dependency it exercised. Absence of a counterexample is inconclusive. Catalog coverage does not establish the correctness of application SQL. [Browser and database checks](CHECKS.md) supply independent evidence for races, lost replies and actual persistence.

## Related designs

The [Rust web framework comparison](https://github.com/flosse/rust-web-framework-comparison) is a useful starting point for choosing an HTTP stack. For this architecture the more revealing questions are where the working set lives and who decides a write.

| Design | Shared idea | Choice here |
| --- | --- | --- |
| [Leptos server functions](https://book.leptos.dev/server/25_server_functions.html) | Rust code on both sides of a network boundary | Leptos renders the local projection. A view over resident data needs no server call. |
| [Zero](https://zero.rocicorp.dev/docs/queries) and [Electric](https://electric-sql.com/docs/guides/shapes) | Synchronize selected Postgres data with local consumers | The app reads typed Rust collections directly. The browser needs no embedded SQL database. |
| [SpacetimeDB subscriptions](https://spacetimedb.com/docs/clients/subscriptions/semantics/) | A connected client maintains a subset of a changing shared state | Postgres remains the durable store. The Rust host mediates subscriptions and transactions. |
| [Ash policies](https://ash.hexdocs.pm/3.24.7/authorize-access-to-resources.html) and [Phoenix LiveView](https://hexdocs.pm/phoenix_live_view/welcome.html) | Explicit resource authorization and live interaction | A local Wasm model can evaluate the same policy that guards a server command. |

The approach fits bounded data that people revisit frequently. For an occasional lookup over a large, rapidly changing result set, a paged server query can cost less.
