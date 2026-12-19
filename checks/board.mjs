import {
	run,
	assert,
	expect,
	click,
	request,
	send,
	verifyControls,
} from "./lab.mjs";
import { populate } from "../examples/board/mcp/populate.mjs";
import { attach } from "../examples/board/mcp/client.mjs";
import { execFileSync } from "node:child_process";

function inspect(model, command) {
	return JSON.parse(
		execFileSync("target/debug/board", ["--oracle"], {
			input: JSON.stringify([model, command]),
		}),
	);
}

await run(
	"board",
	[
		async function kanban({ open, base, sql, together }) {
			const login = await fetch(base + "/login");
			assert.equal(new URL(login.url).pathname, "/");
			assert.equal(login.status, 200);
			const lead = await open("Lead", "Pocket atlas", 1280);
			const nova = await attach("Nova", base);
			const pico = await attach("Pico", base);
			try {
				const project = lead.target;
				const projects = await pico.call("projects");
				assert.deepEqual(projects, [{ id: project, title: "Pocket atlas" }]);
				const privateProject = (await nova.call("projects")).find(
					(p) => p.title === "Field journal",
				);
				await assert.rejects(
					pico.call("board", { project: privateProject.id }),
				);
				const read = (agent) => agent.call("board", { project });
				const initial = await populate(nova, pico);
				assert.equal(initial.length, 8);
				assert.deepEqual(await populate(nova, pico), initial);
				await expect(lead.getByRole("article")).toHaveCount(initial.length);
				const submitted = lead
					.getByRole("article")
					.filter({ hasText: "Explain offline search" });
				await submitted.locator("summary").click();
				await expect(submitted).toContainText("Nova · Handoff");
				await expect(submitted.locator(".owner")).toHaveText(
					"Assigned to Pico",
				);
				await verifyControls(lead);
				const lanes = lead.locator(".lane");
				const positions = () =>
					lanes.evaluateAll((els) =>
						els.map((el) => el.getBoundingClientRect()),
					);
				const wide = await positions();
				assert.equal(wide.length, 5);
				assert(wide.every((el) => el.y === wide[0].y && el.right <= 1280));
				await lead.setViewportSize({ width: 375, height: 800 });
				const narrow = await positions();
				assert(
					narrow.every(
						(el, i) =>
							el.x === narrow[0].x && (!i || el.y >= narrow[i - 1].bottom),
					),
				);
				const queue = lanes.first();
				await queue.locator(":scope > summary").click();
				await expect(queue).not.toHaveAttribute("open");
				const title = "Check offline labels";
				const input = { project, title, request: crypto.randomUUID() };
				const created = await nova.call("create", input);
				assert.equal(created.status, "committed");
				assert.deepEqual(await nova.call("create", input), created);
				const id = created.receipt;
				const owner = async (agent) =>
					(await read(agent)).cards.find((c) => c.id === id);
				const ticket = { id, version: 1 };
				const claim = (agent) =>
					agent.call("claim", {
						project,
						...ticket,
						request: crypto.randomUUID(),
					});
				const [first, second] = await together(
					project,
					() => claim(nova),
					() => claim(pico),
				);
				assert.equal(first.status, "committed");
				assert.equal(second.status, "rejected");
				assert.equal((await owner(pico)).owner, "Nova");
				const message = {
					ticket: { id, version: 2 },
					kind: "ask",
					text: "Include footpaths?",
				};
				const report = (agent, change) =>
					agent.call("report", {
						project,
						...change.ticket,
						text: change.text,
						kind: change.kind,
						request: crypto.randomUUID(),
					});
				const probe = inspect(await read(nova), { report: message });
				assert.equal(probe.offer.presentation, "enabled");
				assert.deepEqual(probe.rows, []);
				assert.equal(
					inspect(await read(pico), { report: message }).offer.refusal,
					"not_owner",
				);
				assert.equal((await report(pico, message)).reason, "not_owner");
				assert.equal((await report(nova, message)).status, "committed");
				const card = lead.getByRole("article").filter({ hasText: title });
				await expect(card).toContainText(message.text);
				await expect(queue).not.toHaveAttribute("open");
				await expect(queue.locator("article").first()).toBeHidden();
				await click(card, "Yes");
				await expect(lead.locator(".review")).toContainText(message.text);
				await click(lead, "Confirm");
				await expect(
					lead.getByRole("region", { name: "In progress", exact: true }),
				).toContainText(title);
				await expect(card.locator(".owner")).toHaveText("Assigned to Nova");
				assert.equal((await owner(nova)).history.at(-1).text, "Yes");
				assert.equal(
					(await send(lead, request(lead, { no: { id, version: 3 } }))).reason,
					"changed",
				);
				const handoff = {
					ticket: { id, version: 4 },
					kind: "handoff",
					text: "Footpaths agreed. Check the legend.",
				};
				assert.equal((await report(nova, handoff)).status, "committed");
				assert.equal(
					(await owner(pico)).history.at(-1).text,
					"Handoff · " + handoff.text,
				);
				await pico.call("claim", {
					project,
					id,
					version: 5,
					request: crypto.randomUUID(),
				});
				const submit = {
					ticket: { id, version: 6 },
					kind: "submit",
					text: "Legend verified.",
				};
				assert.equal((await report(pico, submit)).status, "committed");
				await expect(card).toContainText("Legend verified.");
				await expect(card.locator(".owner")).toHaveText("Assigned to Pico");
				assert.equal(
					inspect(await read(pico), { approve: { id, version: 7 } }).offer
						.presentation,
					"hidden",
				);
				await expect(queue).not.toHaveAttribute("open");
				await queue.locator(":scope > summary").click();
				await expect(queue.locator("article").first()).toBeVisible();
				await click(card, "Approve");
				await click(lead, "Confirm");
				await expect(
					lead.getByRole("region", { name: "Done", exact: true }),
				).toContainText(title);
				assert.equal(
					sql(
						"select stage||':'||owner||':'||version from cards where title='Check offline labels'",
					),
					"done:Pico:8",
				);
				await lead.setViewportSize({ width: 375, height: 800 });
				assert(
					await lead
						.locator(".lanes")
						.evaluate(
							(el) =>
								el.scrollWidth === el.clientWidth &&
								document.documentElement.scrollWidth === innerWidth,
						),
				);
			} finally {
				await Promise.all([nova.close(), pico.close()]);
			}
		},
	],
	"Pocket atlas",
	"examples/board",
);
