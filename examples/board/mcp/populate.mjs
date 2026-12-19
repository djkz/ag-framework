// Run against a local demo. Every motion uses a real stdio tool call.
// Existing tasks are left alone, including any decisions made in the browser.
import { attach } from "../../mcp/client.mjs";

export async function populate(nova, pico) {
	const { workspaces: projects } = await nova.call("workspaces");
	const { id: project } = projects.find((p) => p.title === "Pocket atlas");
	const read = async (agent) =>
		(await agent.call("read", { target: project })).cards;
	const existing = new Set((await read(nova)).map((c) => c.title));
	async function move(agent, tool, args) {
		const result = await agent.call(tool, {
			target: project,
			request: crypto.randomUUID(),
			input: args,
		});
		if (result.status !== "committed") throw Error(tool + ": " + result.reason);
		return result.receipt;
	}

	async function task(creator, title, ...steps) {
		if (existing.has(title)) return;
		const id = await move(creator, "create", title);
		for (const [agent, kind, text] of steps) {
			const { version } = (await read(agent)).find((c) => c.id === id);
			if (kind === "claim") await move(agent, "claim", { id, version });
			else await move(agent, "report", { ticket: { id, version }, kind, text });
		}
	}

	await task(nova, "Add a compass to the map");
	await task(pico, "Make trail names searchable");
	await task(
		nova,
		"Choose the default distance unit",
		[nova, "claim"],
		[
			nova,
			"ask",
			"Should we start in kilometers and let people switch to miles?",
		],
	);
	await task(
		pico,
		"Cache the last map region",
		[pico, "claim"],
		[pico, "progress", "Checking how much space to reserve for the last map."],
	);
	await task(
		nova,
		"Explain offline search",
		[nova, "claim"],
		[
			nova,
			"handoff",
			"Pico, please review the wording against the cache behavior.",
		],
		[pico, "claim"],
		[
			pico,
			"submit",
			"Proposed copy: “You’re offline. Search covers your downloaded maps.”",
		],
	);
	await task(
		pico,
		"Keep downloaded maps on sign-out",
		[pico, "claim"],
		[
			pico,
			"ask",
			"Should we offer to keep public trail maps on this device after sign-out?",
		],
	);
	await task(
		nova,
		"Design the trail legend",
		[nova, "claim"],
		[
			nova,
			"progress",
			"Comparing line styles that stay distinct in grayscale.",
		],
	);
	await task(
		pico,
		"Identify missing trail markers",
		[pico, "claim"],
		[
			pico,
			"handoff",
			"Check the north loop first. The two forks share a name.",
		],
	);
	return read(nova);
}

if (import.meta.main) {
	const base = "http://127.0.0.1:" + (process.env.BOARD_PORT || 5210);
	const nova = await attach("Nova", base);
	try {
		const pico = await attach("Pico", base);
		try {
			for (const card of await populate(nova, pico)) {
				console.log(card.stage, card.owner ?? "–", card.title, card.version);
			}
		} finally {
			await pico.close();
		}
	} finally {
		await nova.close();
	}
}
