# One authorized read, several local views

**Decision.** Keep this as an experiment. Loading the same data to answer a different question is avoidable for a bounded queue. We have no evidence yet for general replication or a Rust advantage over a comparable TypeScript implementation.

## Try it

Run `./kit test drill`. For an interactive run follow the [setup](../README.md#play). Reserve a drill as Alice. In another tab sign in as Staff and choose Customers. Switch to Inventory, Equipment history and All views. Cancel one review, then confirm a release. The desk that supplied the booking receives the command. The next confirmed snapshot updates all the views.

## Under the hood

The store and selector pattern is familiar from [Redux](https://redux.js.org/usage/deriving-data-selectors). A selector derives an answer from a state value. A [root reducer](https://redux.js.org/usage/structuring-reducers/beyond-combinereducers) can coordinate slices. The browser here has no local reducer that commits a booking. A transition produces a proposed change. Postgres owns the commit, and the next authorized snapshot replaces the local revision.

| Decision | Owner | Failure to watch for |
| --- | --- | --- |
| Which desks can contribute? | Existing grant query and `Atom::ReadQueue` | Combining permissions from different desks |
| Is this a usable queue? | [Snapshot admission](../engine/src/records.rs) and [queue checks](../drill/src/model.rs) | Treating absent data as zero |
| Which bookings belong together? | `customers` and `equipment_history` over `ReadsBookings` | Counting history as outstanding stock |
| Where can I release? | The original booking policy, command and source workspace | Routing a valid ID to the wrong target |
| Which grouping is open? | [Local navigation](../engine/src/browser.rs) | A navigation that silently reloads data or reopens a review |
| What if the reply is lost? | Existing request journal and receipt lookup | A second execution |

The server still calls the cross-workspace route `overview`. The URL fragment chooses a local view. [Records](../engine/src/records.rs) owns a map keyed by workspace ID. Stock and bookings remain inside their desk. Views borrow those records and allocate presentation rows. They recompute groups when rendered. There is no application-wide normalized entity cache or selector memoization. The lifetime ends when the collection unmounts. A new snapshot replaces the entire map.

A booking exposes a reservation, equipment and location labels, and an opaque `Origin` for binding forms. A negative compilation probe in a disposable copy tried to read `booking.source.0.model.access`. Rust rejected the private field with E0616. The limitation is local to that interface. Changing a function to accept the full records or performing unrelated I/O still requires review.

## Evidence and limits

The [resident check](../checks/resident.mjs) starts with a real reservation in a disposable schema. It counts browser requests across local navigation, compares source targets with Oracle and checks a release from each view. The test deliberately removes active rows from the database view. The browser discards the inconsistent revision, and a repaired revision cannot reopen the retired confirmation. Removing access to a desk removes its bookings from every view.

Oracle shares the admission checks and reports the actual bound offers. It cannot prove a complete input set. A missing closed booking or an entire desk can go undetected if the supplied counts still agree. Names are unique grouping labels in this benchmark. The current wire data lacks separate stable customer and equipment IDs. A narrower projection or a paged result would need its own coverage contract.

**Additional change in a disposable copy.** Show only customers currently holding equipment at more than one location. Filter the grouped current bookings by distinct location and mount the existing history renderer. Two Downtown bookings did not qualify Alice. A North booking qualified her. Releasing it removed her from that view and preserved the Downtown bookings. The engine, schema and transport stayed fixed. The experiment author wrote this selector, so it supplies no independent agent productivity result.

**Storage tradeoff.** The unchanged c821aa0 build produced 152,655 gzip bytes of Drill Wasm. The experiment produced 168,614 bytes with the same toolchain and `gzip -nc`. This excludes the JavaScript loader and CSS. In an intermediate build, adding a per-record B-tree index cost another 4,943 gzip bytes. With 2,001 bookings in Chromium, both intermediate variants took a median 25 ms over nine local switches from click to the first animation frame observing the selected link. This small sample does not measure completed paint or peak memory. Drop the extra index until a representative workload shows a benefit.

## When to revisit the remaining experiments

1. **Interest-based loading.** Revisit when full authorized snapshots exceed the interaction budget or a view needs filtered or paginated data. Require evidence for missing versus empty results first.
2. **Commands on objects.** Revisit if another grouping has to repeat source or identity binding. Test that a valid action cannot accidentally attach to a different booking.
3. **Prediction and reconciliation.** Revisit when measured confirmation latency impairs a specific interaction. Preserve the existing last-unit and lost-reply schedules.
4. **Alternative rendering.** Revisit when a second renderer or custom layout needs to reuse the same decisions. Measure whether it duplicates eligibility or data selection.
