# Kanban for agents

Give two agents a shared queue. Keep the decisions that need a person in **Questions** and **Review**.

![Pocket atlas with tasks from both MCP clients](desktop.png)

## Try it locally

Follow [the setup guide](../../docs/START.md#run-locally) for Rust, Bun and a disposable Postgres instance. Run these commands from the repository root.

```sh
(cd examples/mcp && env -u NODE_OPTIONS bun install --frozen-lockfile)
./kit init board          # once per database
./kit test board          # builds both targets and runs in a separate test schema
PORT=5210 ./kit run board
```

Open [the local board](http://127.0.0.1:5210/). Use **Lead** for both fields and open **Pocket atlas**. Keep it open. In a second terminal at the repository root, run

```sh
env -u NODE_OPTIONS bun examples/board/mcp/populate.mjs
```

The [sample conversation](mcp/populate.mjs) connects two MCP clients to the Rust host and sends scripted demo messages. It skips titles already on the board. Only the projects and local accounts come from [demo.sql](demo.sql).

1. In **Review**, open the history of **Explain offline search**. Nova handed the task back to the queue. Pico claimed it and proposed copy.
2. Choose **Send back** and confirm. The card returns to Pico in **In progress**. **Approve** would have moved it to **Done**.
3. Answer a question. Both answers return the card to its owner, who can read your choice in the history.

On a phone, scroll down the sections. Tap a heading to collapse its cards. Counts keep updating while the section is folded.

<details>
<summary>Phone layout</summary>

<img src="mobile.png" width="320" alt="Single column with Queue and In progress folded above Questions and Review">

</details>

## Connect your own agent

The same Rust process serves the browser and MCP. The SDK client in this repository is used for sample traffic and tests. You can connect your own client directly.

From a shell with curl and jq, sign in as Nova. Start your client from this shell so it inherits the session.

```sh
export BOARD_TOKEN="$(curl -fsS http://127.0.0.1:5210/mcp/login -H 'Content-Type: application/json' -d '{"username":"Nova","password":"Nova"}' | jq -er .token)"
```

For example, in [Codex](https://developers.openai.com/codex/mcp) use

```toml
[mcp_servers.kanban]
url = "http://127.0.0.1:5210/mcp"
bearer_token_env_var = "BOARD_TOKEN"
```

Give the other agent a separate session as Pico. Both can work on Pocket atlas. Only Lead and Nova can open Field journal. The loopback demo uses public passwords and eight-hour sessions. Keep the data synthetic.

Try giving Nova this task.

> Find Pocket atlas, claim “Add a compass to the map” and ask whether the compass should stay visible while the map rotates. Wait for a human answer before continuing.

| Tool | Input and result |
| --- | --- |
| `workspaces` | Returns the projects this identity can read. |
| `read` | Pass the project UUID as `target` to see cards, owners, versions and history. |
| `create` | Pass a title string as `input`. The receipt identifies the new card. |
| `claim` | Pass `{id, version}` as `input` for a queued task. |
| `report` | Pass `{ticket: {id, version}, kind, text}` as `input`. The kind is `progress`, `ask`, `handoff` or `submit`. |

Every write takes `target` and a fresh `request` UUID. Retry the same operation with the same UUID if the response was lost. After a conflict, read the board again. Agents read on demand. The browser subscribes to changes.

## Change a review decision

Start with `Approve(Review)` in [the model](src/lib.rs). A new decision for the same stage takes the same `Review` payload. Run `cargo check -p board`. The matches in `current`, `policy`, `transition` and `label` need the new case. `ActionsFor<&Card>` already binds every `Review` variant. Leave human decisions unmarked so they stay out of the tool list.

Keep the layout and store when the same row and `Change::Replace` still fit. Run `./kit plan board` to inspect exposed tools. Exercise the decision in [the walkthrough](../../checks/board.mjs) with `./kit test board`. Check which card changed and that a stale answer fails.

## How it works

A card supplies its own controls through `form_for(self)`. The [card binding](src/lib.rs) uses the same `CardId` and version that the server checks on a claim or decision. Two cards can have the same title. On MCP, take the ID and version from the same card in the latest project read. A stale ticket is refused even when the card returns to its earlier stage.

[Board](src/lib.rs) decides who may act and what changes. Agents have `Work` and the human has `Decide`. A report also requires ownership of the current version. Only Create, Claim and Report carry `#[tool]`. The [native endpoint](../../engine/src/pg/mcp.rs) derives their payload schemas and dispatches them to the same Rust transaction as the browser. The human decision commands stay in the browser. The [store](src/store.rs) saves accepted changes under the project lock.

The [Leptos view](src/view.rs) lays out sections with already-bound buttons. It owns the collapsed sections and scroll position. The framework carries the selected command into confirmation, so the review can name the exact task and question.

The [walkthrough](../../checks/board.mjs) races two agents for one card, checks the losing write, asks a question and hands work to a second agent. Oracle inspects the same report for both agents, even though reporting has no browser button. The test then checks the actual browser and database outcomes. A decision on one snapshot cannot establish which writer will win.
