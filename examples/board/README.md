# Kanban for agents

Give two agents a shared queue. Keep the decisions that need a person in **Questions** and **Review**.

![Pocket atlas with tasks from both MCP clients](desktop.png)

## Try it locally

Follow [the setup guide](../../docs/START.md#run-locally) for Rust, Bun and a disposable Postgres instance. Run these commands from the repository root.

```sh
(cd examples/board/mcp && env -u NODE_OPTIONS bun install --frozen-lockfile)
./kit init board          # once per database
./kit test board          # builds both targets and runs in a separate test schema
PORT=5210 ./kit run board
```

Open [the local board](http://127.0.0.1:5210/). Use **Lead** for both fields and open **Pocket atlas**. Keep it open. In a second terminal at the repository root, run

```sh
env -u NODE_OPTIONS bun examples/board/mcp/populate.mjs
```

The [sample conversation](mcp/populate.mjs) starts two MCP clients over stdio and sends scripted demo messages. It skips titles already on the board. Only the projects and local accounts come from [SQL](schema.sql).

1. In **Review**, open the history of **Explain offline search**. Nova handed the task back to the queue. Pico claimed it and proposed copy.
2. Choose **Send back** and confirm. The card returns to Pico in **In progress**. **Approve** would have moved it to **Done**.
3. Answer a question. Both answers return the card to its owner, who can read your choice in the history.

On a phone, scroll down the sections. Tap a heading to collapse its cards. Counts keep updating while the section is folded.

<details>
<summary>Phone layout</summary>

<img src="mobile.png" width="320" alt="Single column with Queue and In progress folded above Questions and Review">

</details>

## Connect your own agent

Give each agent its own MCP server process. For a client that uses TOML, replace the path below with the absolute checkout path.

```toml
[mcp_servers.kanban]
command = "bun"
args = ["/absolute/path/to/ag-framework/examples/board/mcp/server.mjs"]
env = { BOARD_AGENT = "Nova", BOARD_PORT = "5210" }
```

Use `Pico` for the other agent. Both can work on Pocket atlas. Only Lead and Nova can open Field journal. These are public demo identities on loopback. Use synthetic data.

Try giving Nova this task.

> Find Pocket atlas, claim “Add a compass to the map” and ask whether the compass should stay visible while the map rotates. Wait for a human answer before continuing.

| Tool | Input and result |
| --- | --- |
| `projects` | Returns the projects this identity can read. |
| `board` | Pass a project UUID to see cards, owners, versions and history. |
| `create` | Send a title. The receipt identifies the new card. |
| `claim` | Take a queued card at its current version. |
| `report` | Send text with kind `progress`, `ask`, `handoff` or `submit`. |

Every write takes `project` and a fresh `request` UUID. Retry the same operation with the same UUID if the response was lost. For `claim` and `report`, copy `id` and `version` from the last read. After a conflict, read the board again and reconsider. Agents read on demand. The browser subscribes to changes.

## How it works

[Board](src/lib.rs) decides who may act and what changes. Agents have `Work` and the human has `Decide`. A report also requires ownership of the current version. The [MCP adapter](mcp/server.mjs) signs in and posts commands to the same Rust host as the browser. The [store](src/store.rs) saves accepted changes under the project lock.

The [Leptos view](src/view.rs) lays out sections with already-bound buttons. It owns the collapsed sections and scroll position. The framework carries the selected command into confirmation, so the review can name the exact task and question.

The [walkthrough](../../checks/board.mjs) races two agents for one card, checks the losing write, asks a question and hands work to a second agent. Oracle inspects the same report for both agents, even though reporting has no browser button. The test then checks the actual browser and database outcomes. A decision on one snapshot cannot establish which writer will win.
