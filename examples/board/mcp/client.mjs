import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";

export async function attach(name, base) {
	const client = new Client({ name: "kanban-walk", version: "1" });
	const child = new StdioClientTransport({
		command: process.execPath,
		args: [import.meta.dir + "/server.mjs"],
		env: { BOARD_AGENT: name, BOARD_PORT: new URL(base).port },
	});
	await client.connect(child);
	return {
		close: () => client.close(),
		async call(tool, args = {}) {
			const result = await client.callTool({ name: tool, arguments: args });
			if (result.isError && !result.content[0].text.startsWith("{"))
				throw Error(result.content[0].text);
			return JSON.parse(result.content[0].text);
		},
	};
}
