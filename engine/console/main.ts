import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { connect } from "./client";

const [mode = "repl", path] = process.argv.slice(2);
const { app, logout } = await connect({
	username: process.env.C1_USER ?? "",
	password: process.env.C1_PASSWORD ?? "",
	port: Number(process.env.C1_PORT ?? 5218),
	target: process.env.C1_TARGET,
});
delete process.env.C1_PASSWORD;
const state: Record<string, unknown> = {};
let turn = 0;
async function run(file: string) {
	const url = pathToFileURL(file);
	url.searchParams.set("turn", String(++turn));
	const script = await import(url.href);
	if (typeof script.default !== "function")
		throw Error("Expected export default async function(app, state)");
	return script.default(app, state);
}
const output = (data: unknown) => console.log(JSON.stringify(data ?? null));
const help = {
	commands: [":read", ":schema", ":run path.ts", ":help", ":quit"],
	methods: [
		"app.read()",
		"app.forms(subject)",
		"app.form(action, subject)",
		"app.edit(form, values)",
		"app.inspect(form)",
		"app.record(start, ...edits)",
		"app.previewForm(form)",
		"app.preview(command)",
		"app.explain(command)",
		"app.commit(id)",
		"app.retry()",
		"app.outstanding()",
	],
	commandSchema: app.actions,
	workspace: app.title,
	usage: "Type an expression with await. Save variables on state.",
};
const ts = new Bun.Transpiler({ loader: "ts", target: "bun" });
async function cell(text: string) {
	switch (text) {
		case ":help":
			return help;
		case ":schema":
			return app.schema;
		case ":read":
			return app.read();
		default:
			if (text.startsWith(":run ")) return run(text.slice(5).trim());
			const js = ts.transformSync("return (async () => (" + text + "))()");
			return new Function("app", "state", js)(app, state);
	}
}
const input = () =>
	createInterface({
		input: process.stdin,
		output: process.stdout,
		terminal: !!process.stdin.isTTY,
	});
async function repl() {
	const lines = input();
	const prompt = () => {
		if (process.stdin.isTTY) process.stdout.write("c1> ");
	};
	output(help);
	prompt();
	for await (const line of lines) {
		const text = line.trim();
		if (text === ":quit") break;
		if (text)
			try {
				output(await cell(text));
			} catch (error) {
				output({
					error:
						error instanceof AggregateError
							? error.errors.map(String).join("\n")
							: String(error),
					outstanding: app.outstanding(),
				});
			}
		prompt();
	}
}
const object = { type: "object", properties: {}, additionalProperties: false };
// Schema references are relative to the MCP tool input document.
const { $defs, ...cmd } = app.schema ?? {};
const tools = [
	{
		name: "read",
		description: "Read the current authorized workspace",
		inputSchema: object,
	},
	...["preview", "explain"].map((name) => ({
		name,
		description:
			name === "preview"
				? "Check one command and return its plan ID"
				: "Probe the current offer without writing",
		inputSchema: {
			...object,
			$defs,
			properties: { command: app.schema ? cmd : false },
			required: ["command"],
		},
	})),
	{
		name: "commit",
		description: "Send a previously previewed command",
		inputSchema: {
			...object,
			properties: { id: { type: "string" } },
			required: ["id"],
		},
	},
	{
		name: "retry",
		description: "Retry an uncertain delivery by its original identity",
		inputSchema: object,
	},
];
async function tool(name: string, args: { command?: object; id?: string }) {
	switch (name) {
		case "read":
			return app.read();
		case "preview":
			return app.preview(args.command);
		case "explain":
			return app.explain(args.command);
		case "commit":
			return app.commit(args.id ?? "");
		case "retry":
			return app.retry();
		default:
			throw Error("Unknown tool");
	}
}
async function mcp() {
	for await (const line of input()) {
		let message;
		try {
			message = JSON.parse(line);
		} catch {
			output({
				jsonrpc: "2.0",
				id: null,
				error: { code: -32700, message: "Invalid JSON" },
			});
			continue;
		}
		const { id, method, params } = message ?? {};
		if (id === undefined) continue;
		const reply = { jsonrpc: "2.0", id };
		if (method === "initialize")
			output({
				...reply,
				result: {
					protocolVersion: "2025-06-18",
					capabilities: { tools: {} },
					serverInfo: { name: "c1-console", version: "1" },
				},
			});
		else if (method === "ping") output({ ...reply, result: {} });
		else if (method === "tools/list") output({ ...reply, result: { tools } });
		else if (method === "tools/call") {
			try {
				const data = await tool(params.name, params.arguments ?? {});
				output({
					...reply,
					result: { content: [{ type: "text", text: JSON.stringify(data) }] },
				});
			} catch (e) {
				output({
					...reply,
					result: {
						isError: true,
						content: [{ type: "text", text: String(e) }],
					},
				});
			}
		} else
			output({ ...reply, error: { code: -32601, message: "Unknown method" } });
	}
}
try {
	if (mode === "repl") await repl();
	else if (mode === "mcp") await mcp();
	else if (mode === "run" && path) output(await run(path));
	else throw Error("Use repl, run <module.ts> or mcp");
} finally {
	if (app.outstanding()) console.error("Unresolved request", app.outstanding());
	await logout();
}
