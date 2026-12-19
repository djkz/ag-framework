# Which calculations should the framework own?

**Keep the scoped count. Keep policies explicit. Treat the scalar syntax as an experiment.** Adding an operator to expose a Rust expression in a report is a poor trade. A second consumer should need the result and be able to check it independently.

## Start with the last drill

Alice takes the only drill downtown. Bob sees zero available and an empty history. Staff see the same stock total and one booking. Counting Bob’s visible rows would put the last drill back on sale.

The [model](../examples/drill/src/model.rs) publishes a desk-wide fact on `Desk`.

```rust
#[target_count(stock.active = reservations.inventory if active, scope = desk)]
```

Read it as “for each stock row, count active reservations with this inventory ID at this desk.” The result is public **within the desk grant**. Publishing even this number is a product decision. Ordinary ownership checks still restrict names and booking rows.

The native [read planner](../engine/src/pg/reader.rs) emits the equivalent of this query for both a single desk and a collection.

```sql
SELECT p.*,
       (SELECT count(*) FROM reservations c
        WHERE c.desk = p.target_id AND c.inventory = p.id AND c.active) AS active
FROM read_stock p
```

The outer query selects the authorized target. The count reads the physical table independently of `read_reservations`. If a faulty history view drops a current booking, a complete queue can detect that discrepancy. Computing both answers from the same partial history would hide the error.

The [schema](../examples/drill/schema.sql) defines `reservations.active` as a stored boolean derived from `released_at IS NULL`. The partial index, history view, closing writes and reminder job use that same fact. The SQL adapter still owns physical names, joins and persistence.

## What the compiler checks

| Boundary | Check | Remaining assumption |
| --- | --- | --- |
| Rust derive | The child foreign key has the parent's key type, the predicate is boolean and the destination is a `u32`. | Distinct concepts need distinct Rust key types. |
| Read plan | Count outputs are unique, the parent is a list and the child is mounted. An owned child's widening atom must match the collection grant. | The declared total is appropriate for everyone reading the parent. |
| Host startup and `oracle --db` | Prepare the real query, reject a shadowing view column and check the source trigger routes on the declared scope. | The trigger and physical schema are trusted. A same-typed but semantically wrong join still needs an independent example. |
| Single desk | Use the server's aggregate, even if a personal history is empty. | A single desk makes no completeness claim about its child rows. |
| Full collection | For each admitted desk, recompute counts from children on load and for touched desks on edits. Reject missing parents and mismatched totals before publishing the revision. | A count cannot establish the identity of each row or the presence of closed bookings. |

A grant change replaces the projection. A clock deadline can remove access without a database write. The existing server and event stream still own this lifecycle. The inspector shares the compiled plan and validation code. No inspector process runs for each change.

## How small was the vocabulary?

| Drill decision | Expression or owner |
| --- | --- |
| Units available | `#[calculation(available = units.saturating_sub(active))]` on Stock |
| This booking counts toward my hold | `#[calculation(held_by_me = mine && active)]` on Reservation |
| Show a pickup reminder | `#[calculation(pickup_reminded = active && reminded)]` on Reservation |
| Already reserved by this actor | Existing `MyHold` membership, indexed by inventory ID, and a positive count |
| Reserve | Existing `Policy::Target` plus stock and repeat-reservation guards |
| Release | Existing `Policy::Both` for Release and ReadQueue, then the current-booking guard |
| Cancel | Existing `Policy::Own` for Cancel and the exact booking owner, then the current-booking guard |
| Personal or desk history | Existing ReadQueue atom, scoped to that desk |
| Reservation state and refusal priority | Exhaustive Rust decisions in the model |
| Customer and equipment histories | Ordinary Rust grouping and ordering over validated records |
| Reminder delivery and concurrency | The SQL job, transaction locks and receipt protocol |

The two scalar operations generate Rust methods and equivalent SQL over a complete, typed JSON row. The live path calls Rust. The [parity check](../checks/resident.mjs) executes the SQL against real authorized rows and observes the controls. An arbitrary Rust method remains available for custom behavior. The planner cannot infer its inputs or translate it.

## What changed for a builder?

A projected count used to require a hand-written SQL aggregate and a second counting loop in the queue validator. The declaration now produces both. The existing form bindings, routing and server transport stayed unchanged. The model still checks overbooking, consistent identities and other business invariants. Those checks have different meanings from counting.

The price is visible in [the derive](../engine/derive/src/lib.rs). It parses a small grammar. A scalar expression that crosses no other boundary would be clearer as a normal Rust method. Keep the grammar closed until a live use such as server-side sorting across unloaded rows needs the same expression. If the only additional consumer remains a synthetic test, remove the scalar annotations and keep the count.

**Stop conditions.** Reconsider the count API when a second app needs a different table name, multiple scopes, partial children, or a different grant to reveal a total. A silently incomplete collection must never qualify. Keep the broad refresh fallback until measuring actual database savings. The current plan still rereads a changed desk, and full queue validation scans that desk’s children.

## Reproduce

Use the [starter setup](START.md#run-locally) and a fresh Drill schema. The old schema has a hand-written `read_stock.active` and lacks the generated reservation column.

```sh
./kit plan drill
KIT_SCHEMA=kit_calculations ./kit init drill
KIT_SCHEMA=kit_calculations ./kit oracle drill --db
./kit test drill
./kit test starter
./kit change drill
```

The Postgres 19 run passed 23 Drill schedules, two starter schedules and the holdback exercise. Seven deliberately broken edits were detected. The Wasm build grew from 196,121 to 196,304 gzip bytes. The [dependency experiment](RESIDENT.md#which-reads-can-postgres-skip) still found 13 candidate reads for 11 changed results across six writes. These figures establish behavior for this fixture. They provide no database speedup or agent productivity estimate.
