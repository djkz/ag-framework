# Test the last unit

The [starter guide](START.md) covers prerequisites. Install the MCP test client with `(cd examples/mcp && bun install --frozen-lockfile)`. Use `./kit test drill` for the benchmark. It builds the server and Wasm, runs the Rust checks and starts a separate local server for Chromium. The [harness](../checks/lab.mjs) creates a randomly named Postgres schema, recreates the fixture for each schedule, and removes the schema afterward. It expects a disposable loopback database at port 5560 or 5561 (`KIT_PG_PORT`). Interactive data lives in a separate schema.

Run `./kit test starter` for the shared transport. The viewer observes the editor’s change without a reload. In `grantClock`, a scheduled grant starts and ends without another database write. The open confirmation loses permission, a direct request saves nothing, and session expiry clears the page.

## What has to hold

| Schedule in [drill.mjs](../checks/drill.mjs) | Independent expectation |
| --- | --- |
| loginAndScope | Start with a login form. A wrong password creates no session. Omit a denied desk from the list and refuse both its HTML and data. Sign Alice out and go Back. Bob keeps access until expiry. |
| independentGrants | Give Bob queue visibility at Downtown only. Check the projected rows, Oracle's observed permission dependencies, the absent release control and the refused command. |
| ownerCancellation | Verify the resting controls for owner, queue reader and staff. Only the owner can cancel. An open staff review retires and its stale command cannot release the cancelled reservation. Replay returns the original receipt and no reminder is sent. |
| [agentGrants](../checks/agent.mjs) | Retry an agent reservation in the browser. Check ownership and staff permissions while granting and revoking access on an open connection. |
| customers | Show Alice’s reservations at both desks in one section. Allow release at Downtown only. Compare the source target and command with the queue, then lose the reply and retry after reload. Withdraw North during review. Restore it temporarily and check automatic expiry. Check personal access to both page and data, then withdraw the last queue grant. |
| [resident](../checks/resident.mjs) | Switch views without fetching. Compare each Release target with Oracle, then exercise it from each view. Break the queue read while a review is open, restore the data and withdraw access to one location. |
| historyWitness | Compare desk membership, booking IDs and selected properties with base SQL. Omit a desk, drop a closed booking, change its holder or duplicate its ID. Also break the view itself. |
| calculationParity | Evaluate generated SQL against authorized JSON rows. Compare with the real controls for two customers and staff through reservation, reminder and cancellation. |
| replay | Compare five browser deltas to fresh authorized reads, including counts rebuilt from scratch. Reject a repeated revision and a wrong active flag at the affected step. |
| releaseDelta | Release one of 2,003 bookings. Only its reservation and stock travel. Remove North access and verify eviction. |
| scopedReads | Compare Oracle’s mounted scopes with the actual collection. Count stock projections on a scoped write, change two locations together, rename shared equipment and withdraw one grant. |
| droppedDelta | Lose a cancellation during review. The next update must cause a new snapshot and retire the old confirmation. |
| temporaryCoverage | Give Bob temporary queue and release rights at Downtown. Check North stays unchanged. End coverage while a write waits. Reject both the fresh command and the earlier receipt, retire review and hide the queue. |
| dataDrivenCatalog | Add an unseen item to one desk using SQL. The native offer, button, live review after a rename, pending command, stored inventory ID, release and recovered receipt must agree. |
| replacedInventory | Replace stock with the same label and a new ID. The old command refuses and creates no receipt. |
| scopedPermissionChange | Staff at North cannot release Downtown stock. Withdrawing reserve closes Alice’s review and blocks both receipt replay and another reservation. |
| aliceFirstMobile and bobFirstDesktop | Both customers open review without writing. Confirmations queue in opposite orders at 390 and 1024 pixels. One receipt, one active row. The loser sees zero free drills and none of the winner’s records. |
| oneActiveReservation | Two sessions for Alice send distinct requests for the two saws. One commits. Alice sees one free saw and a disabled button. Bob can reserve the other saw even with queue visibility. Cancellation lets Alice reserve again. |
| duplicateInFlight | Two simultaneous copies of the same request on two-unit stock get the same receipt. A payload change refuses. |
| droppedReply | Lose the answer after commit. Other tabs for Bob and North cannot inherit the intent. Reload the original tab and retry the original body. Exactly one reservation exists. |
| staleReleaseAndHistory | Cancel a release. Pause a real confirmation. Release elsewhere, allocate to Bob, then resume the old command. Alice gets her original receipt and released history. Only Bob gets a reminder across two delivery passes. |
| currentGrants | Customer and staff commands are distinct. Withdraw a grant between review and confirmation. The page loses its data and server reads refuse. A revoked customer also loses receipt access. |
| twoUnitsAndSeparateDesks | A retired confirmation cannot submit another review. Bob can reserve another saw after staff release the first booking. North receives no update messages during the Downtown writes and its snapshot stays unchanged. |

The contention checks hold the target row from a third connection, wait for each writer to appear in the Postgres blocking graph, then release it. This forces an order without timing guesses. The grader knows this adapter locks a target row. A different locking strategy would need a different barrier.

## Inspect the decision that actually runs

```sh
./kit build drill
./kit plan drill
echo '[{"title":"Downtown","actor":"Bob","access":{"reserve":true,"read_queue":false,"release":false},"customers":[],"stock":[{"id":"00000000-0000-4000-8000-000000000003","equipment_id":"00000000-0000-4000-8000-000000000004","name":"Drill","units":1,"active":1}],"reservations":[]},{"Reserve":"00000000-0000-4000-8000-000000000003"}]' | ./kit observe drill
```

The result includes the label Reserve Drill and the refusal Unavailable. Change active to zero and the refusal becomes null. No database is needed for this calculation. The plan prints the resource, derived command names, relations and compiled SQL. This inspector can explain a supplied snapshot. It cannot verify whether the query selected the right rows.

### Inspect a whole screen

Pass a model object without a command to `./kit oracle drill`. The inspector walks `Screen::page` for a single model. For an overview, pass the `model` with its `workspaces` array from the overview snapshot. It validates the collection, then lists each view with its controls, policy and source target under `views`. The top-level `controls` are for the first view. A single-model command probe only inspects the desk page. It includes hidden candidates. Call [`verifyControls(page)`](../checks/lab.mjs) on a resting page to check the selected view’s ordered button labels and disabled states. All views checks each panel separately. Pass a previously observed model as the second argument to verify local navigation without another read. The separate role expectations check the policy itself. Neither check covers every possible state.

### Check coverage

Use `./kit oracle drill --witness < case.json` for a bounded collection. Supply `observed` as the full collection model and `expected` as a map from workspace ID to relation names and expected rows. Include empty workspaces. Each named relation must match the exact set of row IDs. Add only the properties you want checked to each expected row. For example, a row with `id` and `customer_id` checks attribution. A mismatch exits with the workspace, relation, row and failing property where available.

Generate the expected facts independently. [historyWitness](../checks/resident.mjs) uses a fixed grant fixture and base tables while the browser reads SQL views. The comparison assumes a stable fixture. A competing write between the two reads can also produce a difference. The ordinary snapshot report makes no claim about omitted desks or history.

### Inspect read scope

`./kit oracle drill --db` lists the workspace page under `reads.one` and the mounted collection views under `reads.across`. `overview_requires` is evaluated separately per location. `reads.relations` shows which relations widen on a grant. The compiler uses these same declarations for the server query. This describes the shared data required by the mount. It cannot infer the minimal fields used by arbitrary Rust code.

Pipe a captured model to `./kit oracle drill` for its `scope`. A collection lists every supplied location ID, even one without a control. Use an independent witness to check for omitted locations.

### Check which tables refresh a screen

Run `./kit oracle drill --db` against an initialized kit schema. This is the only Oracle mode that connects to Postgres. It walks the [catalog](../engine/src/pg/catalog.sql) from the compiled view names and access relations through nested views. It checks for enabled change and truncate triggers, then prepares the actual query in a read-only transaction. No customer rows are returned.

| Read | Source | Expected wake |
| --- | --- | --- |
| `read_stock` | `inventory` and `reservations` | `desk` |
| `read_stock` | `equipment` | `*` for a shared name |
| `read_reservations` | `reservations` | `desk` |
| `read_customers` | `reservations` | `desk` |
| `read_customers` | `actors` | `*` |
| `signed_in` | `sessions` | `actor` |

A missing trigger should produce a `gap` and exit 1. A connection or query error exits 2. A broad wake can be valid, so check the reported scope against the intended behavior. The catalog cannot establish a function’s dynamic SQL dependencies, validate trigger bodies, prove every scope key correct or tell whether a projection returns the intended rows. Use the browser and an independent database read for those outcomes.

### Trace a resource through the UI and storage

Pipe the same input into `./kit oracle drill`. [The inspector](../engine/src/oracle.rs) changes one scalar at a time, then recomputes the [same offer](../engine/src/lib.rs) that drives the browser. It reports changes to the label, refusal, presentation and mounted row titles. `rows: []` means no control on this workspace page binds the supplied command. A bound command can still be hidden. For unsigned numbers the probe tries zero, one and up to eight numeric values from sibling fields. This can reveal a threshold such as two active reservations on two units. It samples up to 256 decodable edits. Skipped edits include invalid enum substitutions and edits beyond that budget. No effect in this sample proves nothing about other inputs. A missing edge cannot justify skipping a test.

The separate catalog schedule uses a real database and browser to challenge those observations. It pauses a confirmation before the request reaches Postgres. The user sees Pending while the database still has no booking. A UUID in an offer identifies the desk's stock row. Changing a name never changes the target.

### Layer gates

Use R1–R8 to evaluate the framework independently of the product schedules. Apply each gate to both the starter and the consuming app. Record the executable evidence beside the layer it checks.

| Layer | Current evidence | What would close the next gap |
| --- | --- | --- |
| Resources and reads · R1 | Typed keys, scoped relations, and a compiled SQL plan shared with the inspector | A typed projection shared by local reads, SQL and invalidation. Account for every writer and separate aggregates from visible rows. |
| Authority and rendering · R2–R3 | Login, per-desk grants, queue visibility, withdrawal and replay have browser and Postgres witnesses. Oracle reads the same page that supplies finished controls to custom layouts. | Check the intended row and visible controls independently. A wrong ID of the same type still compiles. A custom layout can omit a control or add its own markup. |
| Composition and ownership · R4–R5 | Retired confirmations, replay and independent database witnesses | Derive finite states from running definitions and independently inventory unowned writes. |
| Evidence · R6 | Run the full suite. Sample changes to guide investigation. | Explain invalidation and compare every proposed skip to independent full runs. |
| Delivery and portability · R7–R8 | Browser schedules and a separate starter | Reviewed artifact handoff and matched developer cohorts. |

### When to stop

Change the holdback rule in one model edit. Add a second action without editing transport, duplicating policy or inventing a retry loop. Check the last unit race and grant withdrawal again. Count every runtime file touched, including registration and framework work. Report initial setup separately.

Fix correctness failures immediately. For convenience APIs, wait until two independent changes repeat the same work. Prefer removing a decision from the caller over adding another way to express it.

Aim for two or three runtime files per routine change. Before freezing, require the applicable gates above and two consecutive groups of ten comparable changes with at least nine independent first-pass acceptances and at most one framework intervention per group. Stop optimizing when median time to acceptance improves by less than 10% across those groups.

### Revisit only when needed

| Trigger | Smallest useful experiment |
| --- | --- |
| A designer needs to change behavior during a handoff | Export an HTML artifact with the design system, synthetic data and a few mocked operations. Review the behavior diff as proposed expectations. Recheck the accepted journey against the real app. Keep grants and executable code out of the import. |
| A real extension must run untrusted code | Evaluate a sandbox with explicit host permissions. The current server runs trusted Rust. A per-user container adds no evidence about current grants. |
| A reported race escapes the existing schedules | Replay the order of commands and replies with synthetic data before building a general recorder. |

### Deferred until the end · local search and delta reads

Keep a confirmed base and mark local results as provisional until coverage is known. Distinguish a complete authorized collection from an ordered search window. Completeness always belongs to an actor, scope, projection, filter, sort, page and revision.

1. With 200 complete account summaries in memory, search and sort should require zero extra reads. A cache miss for a restricted detail can still require a separate read.
2. For a large directory, show known matches immediately. Ask the server for the ranked first page. Send only missing or changed row bodies when revisions match, plus the ordered IDs and removals needed to correct membership. A local miss cannot establish absence. A partial count cannot establish a total.
3. Accept a reply only for its live query and scope. Ignore an old reply after a new search. Evict revoked data and refresh authorized coverage on a gap. A full window replacement is valid if a delta cannot be verified.
4. For a command, show intent immediately and keep confirmed stock separate. Reconcile the receipt and any subscription update by operation ID. The transactional controller remains authoritative. Oracle runs outside the request path.

The host reuses unchanged desks during scoped refreshes and diffs authorized projections per subscription. Use `releaseDelta` to measure decoded bytes separately from database work. Compare reconnect costs, query work and time to confirmed paint before extending this to large collections.

### Check a multi-workspace read

Run `./kit plan drill` and inspect `overview`. It composes the existing stock and history projections for each permitted target. The catalog checks that Postgres can prepare this query. It cannot tell how much work the query performs.

In a disposable schema, give one viewer access to many desks and distribute closed bookings across them. Run `ANALYZE reservations`. Inspect the history lookup with `EXPLAIN (ANALYZE, BUFFERS)` and representative target IDs. Look for the number of loops on `reservations` and rows removed by filter. A sequential scan can be right for a small table. A full scan repeated for every desk is a warning. The `reservation_history` index covers closed bookings as well as active ones. The partial stock index cannot serve this read.

Measure the serialized size of the overview separately. A faster lookup does not shrink the payload.

## Challenge an edit

```sh
./kit change drill
```

[The exercise](../checks/drill-change.mjs) copies the code to an ignored build directory. It checks a one-line holdback policy across the inspector, page and real transaction. It challenges the relationship key type, the calculation operator and a conflicting SQL producer of the count. It also expects Rust error E0004 when the Release policy case is removed. It disables an inventory trigger in the temporary schema and expects a catalog failure. It removes the guard and changes a button target in separate builds. Both deliberately incorrect variants must be detected. The two runtime mutations must build successfully. The exercise matches exact source text, so refactoring a patch site can require updating this script.

## Where the evidence stops

- **Product.** The schedules cover local demo identities, real Postgres effects and Chromium. The inbox is local. The calendar transfer remains a separate held-out benchmark.
- **Ownership.** The same model evaluates proposals and fresh writes. Rust requires an admitted change in the mounted store. The SQL projection, independent writers, and the choice of row passed to a control still require review.
- **Detection.** The mutations are executable examples. There is no whole-program verifier, automatic witness selection or proof for arbitrary future changes. The suite runs in full. The separate desk check counts event messages during one schedule. It does not measure general invalidation cost.
- **Cost.** The policy edit changes one comparison. Starting another application still involves SQL, a model, a view, package configuration and checks. These runs do not measure agent velocity or establish a win over another implementation.
