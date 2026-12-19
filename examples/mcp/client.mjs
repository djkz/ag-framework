// Test client for the local kit accounts. An MCP host needs only the URL and
// a bearer token. Neither this client nor Bun is part of the app server.
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";

export async function attach(name, base) {
	const login = await fetch(new URL("/mcp/login", base), {
		method: "POST",
		headers: { "content-type": "application/json" },
		body: JSON.stringify({ username: name, password: name }),
		redirect: "error",
	});
	if (!login.ok) throw Error("MCP login failed: " + login.status);
	const { token } = await login.json();
	const client = new Client({ name: "kit-example", version: "1" });
	const transport = new StreamableHTTPClientTransport(new URL("/mcp", base), {
		requestInit: {
			headers: { Authorization: "Bearer " + token },
			redirect: "error",
		},
	});
	await client.connect(transport);
	return {
		close: () => client.close(),
		tools: async () => (await client.listTools()).tools,
		async call(tool, args = {}) {
			const result = await client.callTool({ name: tool, arguments: args });
			if (!result.structuredContent)
				throw Error(result.content[0]?.text ?? "No tool result");
			return result.structuredContent;
		},
	};
}
