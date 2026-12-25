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
import { attach } from "../examples/mcp/client.mjs";
import { execFileSync } from "node:child_process";

function inspect(model, command, ...flags) {
	return JSON.parse(
		execFileSync("target/debug/board", ["--oracle", ...flags], {
			input: JSON.stringify([model, command]),
		}),
	);
}

await run(
	"board",
	[
		async function sameTitle({ open, base }) {
			const page = await open("Nova", "Pocket atlas");
			const agent = await attach("Nova", base);
			try {
				const target = page.target;
				for (let i = 0; i < 2; i++) {
					await agent.call("create", { target, request: crypto.randomUUID(), input: "Twin" });
				}
				const cards = async () => (await agent.call("read", { target })).cards;
				const rows = page.getByRole("article").filter({ hasText: "Twin" });
				await expect(rows).toHaveCount(2);
				const [first, second] = await cards();
				const ticket = { id: second.id, version: second.version };
				const controls = await verifyControls(page);
				assert.deepEqual(controls[1].command, { claim: ticket });
				const claim = { target, request: crypto.randomUUID(), input: ticket };
				const tool = inspect(await agent.call("read", { target }), {
					name: "claim", arguments: claim,
				}, "--tool");
				assert.deepEqual(tool.command, controls[1].command);
				await click(rows.nth(1), "Claim");
				await click(page, "Confirm");
				await expect
					.poll(async () => (await cards()).find((c) => c.id === second.id)?.version)
					.toBe(ticket.version + 1);
				assert.deepEqual((await cards()).find((c) => c.id === first.id), first);
				const handoff = await agent.call("report", {
					target,
					request: crypto.randomUUID(),
					input: {
						ticket: { id: ticket.id, version: ticket.version + 1 },
						kind: "handoff",
						text: "Back in the queue",
					},
				});
				assert.equal(handoff.status, "committed");
				// Same card, same stage, different revision.
				assert.equal((await agent.call("claim", claim)).reason, "changed");
			} finally {
				await agent.close();
			}
		},
		async function kanban({ open, base, sql, together }) {
			const login = await fetch(base + "/login");
			assert.equal(new URL(login.url).pathname, "/");
			assert.equal(login.status, 200);
			const lead = await open("Lead", "Pocket atlas", 1280);
			const noAgent = await lead.request.post(base + "/mcp", { data: {} });
			assert.equal(noAgent.status(), 401);
			const nova = await attach("Nova", base);
			const pico = await attach("Pico", base);
			try {
				const project = lead.target;
				const { workspaces: projects } = await pico.call("workspaces");
				const tools = await pico.tools();
				assert.deepEqual(
					tools.map((t) => t.name),
					["workspaces", "read", "create", "claim", "report"],
				);
				const plan = JSON.parse(execFileSync("target/debug/board", ["--plan"]));
				assert.deepEqual(tools, plan.mcp);
				assert.deepEqual(projects, [{ id: project, title: "Pocket atlas" }]);
				const privateProject = (await nova.call("workspaces")).workspaces.find(
					(p) => p.title === "Field journal",
				);
				await assert.rejects(pico.call("read", { target: privateProject.id }));
				const read = (agent) => agent.call("read", { target: project });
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
				const input = {
					target: project,
					input: title,
					request: crypto.randomUUID(),
				};
				const created = await nova.call("create", input);
				assert.equal(created.status, "committed");
				assert.deepEqual(await nova.call("create", input), created);
				const id = created.receipt;
				const owner = async (agent) =>
					(await read(agent)).cards.find((c) => c.id === id);
				const ticket = { id, version: 1 };
				const claim = (agent) =>
					agent.call("claim", {
						target: project,
						input: ticket,
						request: crypto.randomUUID(),
					});
				const [first, second] = await together(
					project,
					() => claim(nova),
					() => claim(pico),
					(schema) =>
						`SELECT pg_backend_pid() FROM ${schema}.cards WHERE target_id='${project}' AND id='${id}' FOR UPDATE`,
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
						target: project,
						input: change,
						request: crypto.randomUUID(),
					});
				const args = {
					target: project,
					input: message,
					request: crypto.randomUUID(),
				};
				const probe = inspect(
					await read(nova),
					{ name: "report", arguments: args },
					"--tool",
				);
				assert.deepEqual(probe.command, { report: message });
				assert.equal(probe.tool.request, args.request);
				assert.equal(probe.offer.presentation, "enabled");
				assert.deepEqual(probe.rows, []);
				assert.equal(
					inspect(await read(pico), { report: message }).offer.refusal,
					"not_owner",
				);
				assert.equal((await report(pico, message)).reason, "not_owner");
				assert.equal((await nova.call("report", args)).status, "committed");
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
					target: project,
					input: { id, version: 5 },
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
				await assert.rejects(
					pico.call("approve", {
						target: project,
						request: crypto.randomUUID(),
						input: { id, version: 7 },
					}),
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
						"select stage||':'||owner||':'||version from read_cards where title='Check offline labels'",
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
);
