# The Last Unit

Two people see one drill. Both confirm. One loses the reply. Which reservation survived?

[Build the pickup desk](../../docs/LAST-UNIT.md) · [Follow the local views](../../docs/RESIDENT.md) · [Run the benchmark](../../docs/CHECKS.md)

## Run locally

Follow the [toolchain and database setup](../../docs/START.md#run-locally). Run these commands from the repository root.

```sh
(cd examples/mcp && bun install --frozen-lockfile)   # MCP test client
./kit init drill     # once per fresh database
./kit test drill     # builds both targets and tests disposable schemas
./kit run drill
```

Open [Tool desk](http://localhost:5203/) in separate tabs. Log in as `Alice` with password `Alice` in one tab and `Bob` with password `Bob` in another. Choose Downtown in both. Both can review the last drill. Confirm one, then try the other. The winner alone can cancel their own booking. Sign in as `Staff` with password `Staff`. Open **Customers** from the workspace picker to see current reservations and history across all permitted locations. Each booking keeps its own location’s permissions. Review and release the winning reservation there or from the desk queue. The other tab updates automatically after release. North has its own inventory. Use `./kit reminders drill` to run one local inbox delivery pass.

The typed reads require the current [projection views](schema.sql). To keep an older installation intact, use a fresh schema for this version. Run `KIT_SCHEMA=kit_delta ./kit init drill` once, then `KIT_SCHEMA=kit_delta PORT=5206 ./kit run drill`. When upgrading a typed demo to scoped refreshes or changing tables or foreign keys, run `KIT_SCHEMA=kit_delta ./kit watch drill` to refresh [change notifications](../../engine/watch.sql).

## Inspect a change

Run `./kit plan drill` to inspect the scoped relations, SQL and MCP tools. Use `./kit oracle drill --db` to check which tables wake the projection. Run `./kit change drill` to try deliberate mistakes in a disposable copy.

[Shared calculations](../../docs/CALCULATIONS.md) follows one stock total from its Rust declaration to SQL and a browser consistency check.
