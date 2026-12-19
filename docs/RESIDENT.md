# One authorized read, several local views

**Decision.** Keep this as an experiment. Loading the same data to answer a different question is avoidable for a bounded queue. We have no evidence yet for general replication or a Rust advantage over a comparable TypeScript implementation.

## Try it

Run `./kit test drill`. For an interactive run follow the [setup](../examples/drill/README.md#run-locally). Reserve a drill as Alice. In another tab sign in as Staff and choose Customers. Switch to Inventory, Equipment history and All views. Cancel one review, then confirm a release. The desk that supplied the booking receives the command. The next authorized change updates the views.

## Under the hood

The store and selector pattern is familiar from [Redux](https://redux.js.org/usage/deriving-data-selectors). A selector derives an answer from a state value. A [root reducer](https://redux.js.org/usage/structuring-reducers/beyond-combinereducers) can coordinate slices. The browser here has no local reducer that commits a booking. A transition produces a proposed change. Postgres owns the commit, and the open stream delivers the next authorized revision.

| Decision | Owner | Failure to watch for |
| --- | --- | --- |
| Which desks can contribute? | Existing grant query and `Atom::ReadQueue` | Combining permissions from different desks |
| Is this a usable queue? | [Snapshot admission](../engine/src/records.rs) and [queue checks](../examples/drill/src/model.rs) | Treating absent data as zero |
| Which bookings belong together? | `customers` and `equipment_history` over `ReadsBookings` | Counting history as outstanding stock |
| Where can I release? | The original booking policy, command and source workspace | Routing a valid ID to the wrong target |
| Which grouping is open? | [Local navigation](../engine/src/browser.rs) | A navigation that silently reloads data or reopens a review |
| What if the reply is lost? | Existing request journal and receipt lookup | A second execution |

The collection lives for the lifetime of the mounted application. Switching the URL fragment selects a local view. [Records](../engine/src/records.rs) holds workspaces by ID. Each desk contains ordered, keyed stock, customers and reservations. Histories group by stable customer and equipment IDs. Each view still builds its groups when rendered.

A booking exposes a reservation, equipment and location labels, and an opaque `Origin` for binding forms. A negative compilation probe in a disposable copy tried to read `booking.source.0.model.access`. Rust rejected the private field with E0616. The limitation is local to that interface. Changing a function to accept the full records or performing unrelated I/O still requires review.

## Evidence and limits

The [resident check](../checks/resident.mjs) starts with a real reservation in a disposable schema. It counts browser requests across local navigation, compares source targets with Oracle and checks a release from each view. The test deliberately removes active rows from the database view. The browser discards the inconsistent revision, and a repaired revision cannot reopen the retired confirmation. Removing access to a desk removes its bookings from every view.

Oracle shares the admission checks and reports actual bound offers. To verify a complete set of rows, feed it [independent expectations](CHECKS.md#check-coverage). The history fixture compares native records to base tables including empty desks. A page of a larger result would need a separate coverage contract.

**Additional change in a disposable copy.** Show only customers currently holding equipment at more than one location. Filter the grouped current bookings by comparing each booking’s `source` with the first current source. Reuse the existing history renderer. Two Downtown bookings did not qualify Alice. A North booking qualified her. Releasing it removed her from that view and preserved the Downtown bookings. The engine, schema and transport stayed fixed. The experiment author wrote this selector, so it supplies no independent agent productivity result.

**Live transfer.** With 2,003 bookings, releasing one Downtown drill previously delivered 576,757 decoded bytes to Staff. With the same fixture the browser received a 128-byte POST reply and a 673-byte event containing one stock row and one reservation. This measures response bodies and event data. It excludes headers, compression, the initial load and database work.

**How much does Postgres read?** Opening Downtown requests one authorized workspace. The Customers, Inventory and Equipment history views share a collection of locations with `ReadQueue`. Each owned relation still checks ownership or its widening grant at that location. A staff grant at Downtown has no effect on North. A stock total can include someone else's reservation while the holder and booking stay private.

The [scoped read check](../checks/resident.mjs) counts evaluated stock values in the database. A Downtown update used to project three Downtown and three North rows. Now it projects three Downtown rows and zero North rows. One transaction changing both desks refreshes both. Renaming shared equipment also refreshes both.

**Where the cost moved.** Each subscription keeps the previous authorized model. Postgres rechecks all grants and compares per-workspace stamps in one statement. A matching session, actor, grant set and stamps permit the host to reuse a workspace. The transaction that changes data also updates the stamps. This adds write work and can create contention on frequently updated scopes. Broad wakes, missed notifications and refresh deadlines take a full read. Even a single changed booking still requires projecting its whole desk. The browser shares unaffected workspaces. Stable row replacements share the key index and copy the affected blocks. Inserts, deletes and moves rebuild positions. The stream revision identifies an exact base on that connection. Reconnect starts with a new snapshot. A durable log and offline replay remain open.

**Build size.** The original drill build used 152,655 gzip bytes of Wasm. The first resident build used 168,614. The typed rows and delta build used 193,725. Sharing the row indexes on the scoped build brought that to 193,298. Typed patching and grouped counts brought it to 196,121. Compiled calculations and full-collection counts brought it to 196,304. Measure the current build with `gzip -nc dist/drill/app_bg.wasm | wc -c`. This excludes the JavaScript loader and CSS.

With 2,001 bookings, nine local switches in Chromium took a median 24 ms from click to the first animation frame that reported the selected link, compared with 25 ms in the previous experiment. These samples measure neither completed paint nor a meaningful speedup.

## What belongs in the engine?

[Unreal abilities](https://dev.epicgames.com/documentation/en-us/unreal-engine/gameplay-ability-system-for-unreal-engine) separate the conditions for activating an action from its effects. Keep the existing policy and transition for Reserve. Its inputs include available stock and one named calculation, `already_reserved`. The calculation should read just as clearly as an [Ash calculation](https://ash.hexdocs.pm/calculations.html).

[Flecs caches which tables match a query](https://www.flecs.dev/flecs/Queries.html). For Drill the useful piece is maintaining membership as data changes. [MyHold](../examples/drill/src/model.rs) expresses the one row-local rule.

```rust
impl c1::Membership<Reservation> for MyHold {
    fn group(row: &Reservation) -> Option<Self> {
        row.held_by_me().then_some(MyHold(row.inventory))
    }
}
```

The [calculation prototype](CALCULATIONS.md) defines `held_by_me` as `mine && active`. The desk declares `Rows<Reservation, MyHold>`. Each Reserve decision reads `self.reservations.count(MyHold(id)) > 0`. A hidden reservation still affects stock through the SQL aggregate. Counting visible bookings to infer availability would give the wrong answer.

In the [2,003-row test](../engine/src/delta.rs), loading computes 2,003 contributions. A hundred lookups evaluate none. One reassignment evaluates the old and new contributions. With a flat vector this copied 2,003 rows. Blocks of 64 reduced that to 64. The block handles and count map still copy. A high-cardinality grouping or a list with frequent insertions needs a different cost assessment. Collection validation and history rendering still scan rows.

`./kit oracle drill --replay` is an offline comparator. [The browser check](../checks/resident.mjs) captures a snapshot and five changes with a fresh authorized GET after each. The comparator applies the browser's typed edits and compares the resulting records, positions and counts against a fresh build. A broken revision or wrong reference fails. Both paths share the domain rule, so a wrong rule still needs an independent business example.

## Which reads can Postgres skip?

[Unreal's Replication Graph](https://dev.epicgames.com/documentation/en-us/unreal-engine/replication-graph-in-unreal-engine) keeps track of relevance to each connection. Here the live boundary is the authorized workspace. [Database triggers](../engine/watch.sql) already stamp both ends of a move. [NOTIFY](https://www.postgresql.org/docs/current/sql-notify.html) wakes the host after commit. It carries a routing hint. The host checks the session and grants again, including changes caused by a clock deadline.

From the repository root run `psql "$KIT_DB" -Xqf checks/pg-dependencies.sql` against the disposable lab database. The probe loads the generated stock query via `./kit plan drill`. The [SQL experiment](../checks/pg-dependencies.sql) creates a scratch schema and rolls it back. It compares changed columns against [pg_depend](https://www.postgresql.org/docs/current/catalog-pg-depend.html) for the three direct views. It checks each prediction against complete before and after results on the fixture.

| Write | Candidate reads | Actual changes |
| --- | --- | --- |
| Inventory units | Stock | Stock |
| First booking | All | All |
| Second item for the same customer | All | Stock, reservations |
| Release | Stock, reservations | Stock, reservations |
| Cancellation flag only | Reservations | Reservations |
| Delete closed bookings | All | Customers, reservations |

That is 13 candidates out of 18, with 11 actual changes. This is a dependency experiment. The running server still reads the affected desk. The probe measures candidate sets only. Latency and changes to user-specific projections need separate measurements. The probe covers direct column references in these views only. Keep broad reads for scope changes, opaque functions, whole-row dependencies and unknown sources. Before narrowing live reads, measure the extra stamp maintenance against the cost of reprojecting the desk. Preserve checks on grant expiry even when no table changes.

## When to revisit the remaining experiments

1. **Interest-based loading.** Revisit when full authorized snapshots exceed the interaction budget or a view needs filtered or paginated data. Require evidence for missing versus empty results first.
2. **Commands on objects.** Revisit if another grouping has to repeat source or identity binding. Test that a valid action cannot accidentally attach to a different booking.
3. **Prediction and reconciliation.** Revisit when measured confirmation latency impairs a specific interaction. Preserve the existing last-unit and lost-reply schedules.
4. **Alternative rendering.** Revisit when a second renderer or custom layout needs to reuse the same decisions. Measure whether it duplicates eligibility or data selection.
