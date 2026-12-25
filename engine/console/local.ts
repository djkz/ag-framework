import { spawn } from "node:child_process";
import { once } from "node:events";

/** Run a loopback host for the duration of a console or an isolated walk. */
export async function withConsole(
	app: string,
	env: NodeJS.ProcessEnv,
	walk: (port: number) => Promise<void>,
) {
	const host = spawn("target/debug/" + app, ["--console"], {
		env: { ...env, PORT: "0" },
		stdio: ["ignore", "pipe", "inherit"],
	});
	const closed = once(host, "exit");
	try {
		let address = "";
		for await (const chunk of host.stdout) {
			address += chunk.toString();
			if (address.includes("\n")) break;
		}
		if (!address.trim()) throw Error("Console host failed to start");
		await walk(Number(new URL(address.trim()).port));
	} finally {
		host.kill();
		await closed;
	}
}

if (import.meta.main) {
	const [, , app, actor] = process.argv;
	await withConsole(app, process.env, async (port) => {
		process.env.C1_USER = actor;
		process.env.C1_PASSWORD = actor;
		process.env.C1_PORT = String(port);
		delete process.env.C1_DATABASE;
		delete process.env.KIT_DB;
		process.argv.splice(2, 2);
		await import("./main");
	});
}
