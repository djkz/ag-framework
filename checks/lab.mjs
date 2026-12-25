import assert from "node:assert/strict";
import { once } from "node:events";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { chromium } from "playwright";
import { expect } from "@playwright/test";
export { assert, expect };
export const button = (p, name) => p.getByRole("button", { name, exact: true });
export const click = (p, name) => button(p, name).click();
export async function login(page, actor, password = actor) {
	await page.getByLabel("Username").fill(actor);
	await page.getByLabel("Password").fill(password);
	await click(page, "Log in");
}
export const request = (page, command, id = crypto.randomUUID()) => ({
	session: page.session,
	target: page.target,
	intent: { id, command },
});
export const send = async (page, body) => {
	const reply = await page.request.post(page.api, { data: body });
	assert.equal(reply.status(), 200);
	return reply.json();
};
export async function read(page) {
	const r = await page.request.get(page.api);
	assert.equal(r.status(), 200);
	return (await r.json()).model;
}
export async function verifyControls(page, model) {
	model ??= await read(page);
	const { coverage, views, navigation } = JSON.parse(
		execFileSync("target/debug/" + page.app, ["--oracle"], {
			input: JSON.stringify(model),
		}),
	);
	assert.equal(coverage, "snapshot");
	const main = page.getByRole("main");
	if (views.length === 1) {
		await verifyButtons(main, views[0].controls);
		return views[0].controls;
	}
	const nav = page.getByRole("navigation", { name: "Views", exact: true });
	const links = nav.getByRole("link");
	await expect(links).toHaveText(navigation);
	await expect(nav.locator('[aria-current="page"]')).toHaveCount(1);
	const index = await links.evaluateAll((items) =>
		items.findIndex((item) => item.getAttribute("aria-current") === "page"),
	);
	// The optional last link shows all panels in their original order.
	const panels = index === views.length ? views : [views[index]];
	await expect(main.getByRole("region")).toHaveCount(panels.length);
	for (const panel of panels) {
		const area = main.getByRole("region", { name: panel.title, exact: true });
		await expect(area).toHaveCount(1);
		await verifyButtons(area, panel.controls);
	}
	return panels.flatMap((panel) => panel.controls);
}
async function verifyButtons(area, controls) {
	const visible = controls.filter((c) => c.offer.presentation !== "hidden");
	const buttons = area.getByRole("button");
	await expect(buttons).toHaveCount(visible.length);
	for (const [index, { offer }] of visible.entries()) {
		const control = buttons.nth(index);
		await expect(control).toHaveAccessibleName(offer.label);
		await expect(control).toBeEnabled({ enabled: offer.presentation === "enabled" });
	}
}
export async function run(app, checks, workspace) {
	const source = existsSync(`examples/${app}/Cargo.toml`) ? `examples/${app}` : app;
	assert(checks.length, "No browser checks registered for " + app);
	const db = process.env.KIT_DB;
	assert.match(new URL(db).host, /^127\.0\.0\.1:556[01]$/);
	const schema = "verify_" + crypto.randomUUID().replaceAll("-", "");
	const args = [db, "-XqAt", "-v", "ON_ERROR_STOP=1"];
	const sql = (text) =>
		execFileSync(
			"psql",
			[
				...args,
				"-c",
				"set client_min_messages to warning; set search_path to " +
					schema +
					";" +
					text,
			],
			{ encoding: "utf8" },
		).trim();
	const env = {
		...process.env,
		C1_DATABASE: db + "?options=-csearch_path%3D" + schema,
		PORT: "0",
		C1_DEMO: "1",
	};
	const reset = () => {
		sql("drop schema if exists " + schema + " cascade");
		execFileSync("target/debug/" + app, ["--migrate"], {
			env,
			stdio: "pipe",
		});
		if (existsSync(source + "/demo.sql")) {
			sql(readFileSync(source + "/demo.sql", "utf8"));
		}
	};
	// Hold the contested lock until the two independent command connections queue, in a known order.
	async function together(target, first, second, barrier, beforeRelease) {
		assert.match(target, /^[0-9a-f-]{36}$/);
		const gate = spawn("psql", args, { stdio: ["pipe", "pipe", "inherit"] });
		const closed = once(gate, "close");
		try {
			const hold =
				barrier?.(schema) ??
				"SELECT CASE WHEN count(*) > 0 THEN pg_backend_pid() END FROM (SELECT 1 FROM " +
					schema +
					".access WHERE target='" +
					target +
					"' FOR NO KEY UPDATE) held";
			gate.stdin.write("BEGIN; " + hold + ";\n");
			const pid = Number(
				(await once(gate.stdout, "data"))[0].toString().trim().split("|").at(-1),
			);
			assert(Number.isInteger(pid) && pid > 0);
			const blocked = () =>
				Number(
					sql(
						"WITH RECURSIVE w(pid) AS (values (" +
							pid +
							") UNION SELECT a.pid FROM pg_stat_activity a JOIN w ON w.pid=ANY(pg_blocking_pids(a.pid))) SELECT count(*)-1 FROM w",
					),
				);
			const a = first();
			await expect.poll(blocked).toBe(1);
			const b = second();
			await expect.poll(blocked).toBe(2);
			if (beforeRelease) await beforeRelease();
			gate.stdin.end("COMMIT;\n");
			assert.equal((await closed)[0], 0);
			return await Promise.all([a, b]);
		} finally {
			if (!gate.stdin.writableEnded) gate.stdin.end("ROLLBACK;\n");
		}
	}
	reset();
	const catalog = () =>
		spawnSync("target/debug/" + app, ["--oracle-db"], { env, encoding: "utf8" });
	const server = spawn("target/debug/" + app, [], {
		env,
		stdio: ["ignore", "pipe", "inherit"],
	});
	let browser;
	try {
		const base = new URL(
			(await once(server.stdout, "data"))[0].toString().trim(),
		).origin;
		const audit = catalog();
		assert.equal(audit.status, 0, audit.stderr || audit.stdout);
		assert.equal(JSON.parse(audit.stdout).coverage, "catalog");
		browser = await chromium.launch();
		for (const test of checks) {
			if (test !== checks[0]) reset();
			const errors = [];
			async function open(actor, desk = workspace, width = 390, context) {
				assert(desk, "Specify a workspace to open");
				const session =
					context ??
					(await browser.newContext({ viewport: { width, height: 840 } }));
				const page = await session.newPage();
				page.setDefaultTimeout(5500);
				page.on("pageerror", (e) => errors.push(e.message));
				await page.goto(context ? base + "/p/" + actor + "/" : base);
				if (new URL(page.url()).pathname === "/") await login(page, actor);
				await expect(
					page.getByText("Signed in as " + actor, { exact: true }),
				).toBeVisible();
				await page.getByRole("link", { name: desk, exact: true }).click();
				await expect(page.getByRole("heading", { level: 1 })).toHaveText(desk);
				page.app = app;
				page.api = page.url() + "/state";
				page.target = page.url().split("/").at(-1);
				page.session = (
					await (await page.request.get(page.api)).json()
				).session;
				assert.equal(
					await page.evaluate(
						() => document.documentElement.scrollWidth <= innerWidth,
					),
					true,
				);
				return page;
			}
			await test({ sql, open, together, base, browser, catalog });
			for (const context of browser.contexts()) await context.close();
			assert.deepEqual(errors, []);
			console.log("PASS", test.name);
		}
	} finally {
		server.kill();
		if (browser) await browser.close();
		sql("drop schema if exists " + schema + " cascade");
	}
}
