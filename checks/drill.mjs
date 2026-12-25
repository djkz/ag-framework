import {
	resident,
	historyWitness,
	releaseDelta,
	droppedDelta,
	scopedReads,
	replay,
	calculationParity,
} from "./resident.mjs";
import { readFileSync } from "node:fs";
import { execFileSync } from "node:child_process";
import {
	run,
	login,
	verifyControls,
	assert,
	expect,
	click,
	button,
	read,
	send,
	request,
} from "./lab.mjs";
function reserveFor(model, name) {
	const row = model.stock.find((s) => s.name === name);
	assert(row, "Missing stock row for " + name);
	return { Reserve: row.id };
}
function orders(model) {
	return {
		reserve: reserveFor(model, "Drill"),
		saw: reserveFor(model, "Circular saw"),
		sander: reserveFor(model, "Sander"),
	};
}
const release = (id) => ({ Release: id });
const receipts = (sql) => Number(sql("select count(*) from receipts"));
const available = (m, item = "Drill") => {
	const s = m.stock.find((x) => x.name === item);
	return s.units - s.active;
};
const inspect = (model, cmd, mode = "--oracle") =>
	JSON.parse(
		execFileSync("target/debug/drill", [mode], {
			input: JSON.stringify([model, cmd]),
		}),
	);
const observe = (model, cmd) => inspect(model, cmd, "--observe");
const invariant = (sql) =>
	assert.equal(
		sql(
			`select count(*) from stock e where units < (select count(*) from reservations r where r.target_id=e.target_id and r.inventory=e.id and released_at is null)`,
		),
		"0",
	);
const active = (sql) =>
	sql(
		"select name from reservations join actors on actors.id=owner_id where released_at is null order by number",
	);
const runReminders = (sql) => sql(readFileSync("examples/drill/reminders.sql", "utf8"));

async function race({ open, together, sql }, first, second, width) {
	const a = await open(first, "Downtown", width),
		b = await open(second, "Downtown", width);
	for (const page of [a, b]) {
		await expect(button(page, "Reserve Sander")).toBeDisabled();
		await click(page, "Reserve Drill");
		await expect(page.getByRole("heading", { level: 1 })).toHaveText(
			"Reserve Drill",
		);
	}
	assert.equal(receipts(sql), 0);
	assert.equal(active(sql), "");
	const confirm = async (p) => {
		const response = p.waitForResponse(
			(r) => r.url() === p.api && r.request().method() === "POST",
		);
		await click(p, "Confirm");
		return (await response).json();
	};
	const watch = await b.context().newCDPSession(b);
	await watch.send("Network.enable");
	const updates = [];
	watch.on("Network.eventSourceMessageReceived", (e) =>
		updates.push(JSON.parse(e.data)),
	);
	const [win, lose] = await together(
		a.target,
		() => confirm(a),
		() => confirm(b),
		(schema) =>
			`SELECT ${schema}.c1_hold('${a.target}','a new reservations'), pg_backend_pid()`,
	);
	assert.equal(win.status, "committed");
	assert.equal(lose.reason, "Unavailable");
	assert.equal(active(sql), first);
	assert.equal(receipts(sql), 1);
	assert.equal(lose.model, null);
	assert(!JSON.stringify(lose).includes(first));
	await expect
		.poll(() => updates.some((e) => e.Delta?.edits.length))
		.toBe(true);
	const edits = updates.flatMap((e) => e.Delta?.edits ?? []);
	assert.deepEqual(
		edits.map((edit) => edit.relation),
		["stock"],
	);
	const stock = edits[0].put[0][1];
	assert.equal(stock.name, "Drill");
	assert.equal(stock.units - stock.active, 0);
	assert(!JSON.stringify(updates).includes(first));
	assert(!JSON.stringify(updates).includes(win.receipt));
	const visible = await read(b);
	assert.equal(available(visible), 0);
	assert.deepEqual(visible.reservations, []);
	assert.deepEqual(visible.customers, []);
	await expect(button(b, "Reserve Drill")).toBeDisabled();
	await expect(b.locator(".record")).toHaveCount(0);
	await expect(b.getByRole("status")).toContainText("Unavailable");
	await a.reload();
	await b.reload();
	await expect(button(b, "Reserve Drill")).toBeDisabled();
	await expect(a.locator(".record")).toContainText(first);
	assert.equal((await read(a)).reservations[0].id, win.receipt);
	invariant(sql);
}

import { agentGrants } from "./agent.mjs";

await run("drill", [
	agentGrants,
	async function loginAndScope({ browser, base, sql, open }) {
		const context = await browser.newContext({
			viewport: { width: 320, height: 740 },
		});
		const page = await context.newPage();
		page.setDefaultTimeout(5500);
		const north = sql("select id from targets where title='North'");
		sql(
			"delete from access where target='" +
				north +
				"' and actor=(select id from actors where name='Alice')",
		);
		await page.goto(base);
		await expect(page.getByRole("heading")).toHaveText("Demo sign in");
		await expect(page.locator("body")).not.toContainText(
			/Alice|Bob|Staff|Downtown|North/,
		);
		assert.equal(
			await page.evaluate(
				() => document.documentElement.scrollWidth <= innerWidth,
			),
			true,
		);
		await login(page, "Alice", "incorrect");
		await expect(page.getByRole("alert")).toHaveText(
			"Incorrect demo username or password.",
		);
		assert.equal(sql("select count(*) from sessions"), "0");
		await login(page, "Alice");
		await expect(page.getByText("Signed in as Alice")).toBeVisible();
		await expect(page.getByRole("link", { name: "North" })).toHaveCount(0);
		const restricted = base + "/p/Alice/" + north;
		for (const path of [restricted, restricted + "/state"])
			assert.equal((await page.request.get(path)).status(), 403);
		await page.getByRole("link", { name: "Downtown" }).click();
		await expect(button(page, "Reserve Drill")).toBeEnabled();
		const alice = page.url();
		const bob = await open("Bob", "North", 390, context);
		await click(page, "Sign out");
		await expect(page.getByRole("heading")).toHaveText("Demo sign in");
		assert.equal(sql("select count(*) from sessions"), "1");
		assert.equal((await page.request.get(alice + "/state")).status(), 403);
		assert.equal((await read(bob)).actor, "Bob");
		await page.goBack();
		await expect(page.getByRole("status")).toHaveText("No access");
		sql("update sessions set expires_at=now()-interval '1 minute'");
		assert.equal((await bob.request.get(bob.api)).status(), 403);
		await expect(bob.getByRole("status")).toHaveText("No access", {
			timeout: 9000,
		});
		await expect(button(bob, "Reserve Drill")).toHaveCount(0);
	},
	async function independentGrants({ open, sql }) {
		const a = await open("Alice");
		const model = await read(a);
		const cmd = orders(model).reserve;
		const effects = (m, c, key) =>
			inspect(m, c).observed.find((x) => x.path === "/access/" + key)?.changes;
		assert.deepEqual(effects(model, cmd, "reserve"), [
			"refusal",
			"presentation",
		]);
		const saved = await send(a, request(a, cmd));
		const b = await open("Bob");
		assert.deepEqual((await read(b)).reservations, []);
		sql(
			"update access set read_reach='whole' where actor=(select id from actors where name='Bob') and target=(select id from targets where title='Downtown');" +
				"insert into access_atoms(actor,target,atom,reach) select a.id,t.id,'read_queue','whole' from actors a cross join targets t where a.name='Bob' and t.title='Downtown'",
		);
		await b.reload();
		await expect(b.getByRole("heading", { name: "Desk queue" })).toBeVisible();
		await expect(b.locator(".record")).toContainText("Alice");
		await expect(b.getByRole("button", { name: /^Release/ })).toHaveCount(0);
		const check = release(saved.receipt);
		const queue = await read(b);
		assert.deepEqual(
			effects({ ...queue, access: { ...queue.access, release: true } }, check, "release"),
			["refusal", "presentation"],
		);
		assert.equal(inspect(queue, check).offer.presentation, "hidden");
		assert.equal((await send(b, request(b, check))).reason, "Forbidden");
		assert.equal(receipts(sql), 1);
		const other = await open("Bob", "North", 390, b.context());
		assert.equal((await read(other)).access.read_queue ?? false, false);
	},
	async function ownerCancellation({ open, sql }) {
		const alice = await open("Alice");
		const saved = await send(
			alice,
			request(alice, orders(await read(alice)).reserve),
		);
		const cancel = { Cancel: saved.receipt };
		await alice.reload();
		const label = "Cancel Drill #1";
		await expect(button(alice, label)).toBeEnabled();
		const controls = await verifyControls(alice);
		const state = (list, name) =>
			list.find((c) => c.offer.label === name)?.offer.presentation;
		assert.equal(state(controls, "Reserve Drill"), "disabled");
		assert.equal(state(controls, label), "enabled");
		assert.equal(state(controls, "Release Drill · Alice #1"), "hidden");

		// Bob can inspect the whole queue and cancel his own reservations only.
		sql(
			"update access set read_reach='whole' where actor=(select id from actors where name='Bob');" +
				"insert into access_atoms(actor,target,atom,reach) select a.id,t.id,'read_queue','whole' from actors a cross join targets t where a.name='Bob'",
		);
		const bob = await open("Bob");
		await expect(bob.locator(".record")).toContainText("Alice");
		const others = await verifyControls(bob);
		assert.equal(state(others, label), "hidden");
		assert.equal((await send(bob, request(bob, cancel))).reason, "Forbidden");
		const staff = await open("Staff");
		const queue = await verifyControls(staff);
		assert.equal(state(queue, label), "hidden");
		assert.equal(state(queue, "Release Drill · Alice #1"), "enabled");
		assert.equal(state(queue, "Reserve Drill"), "hidden");
		await click(staff, "Release Drill · Alice #1");

		await click(alice, label);
		await expect(alice.getByRole("heading", { level: 1 })).toHaveText(label);
		const submitted = alice.waitForRequest(
			(r) => r.method() === "POST" && r.url() === alice.api,
		);
		await click(alice, "Confirm");
		await expect(alice.locator(".record")).toContainText("Cancelled");
		await verifyControls(alice);
		await expect(button(staff, "Confirm")).toHaveCount(0, { timeout: 9000 });
		await expect(staff.locator(".record")).toContainText("Cancelled");
		assert.equal(
			(await send(staff, request(staff, release(saved.receipt)))).reason,
			"NoLongerActive",
		);
		assert.equal(
			(await send(alice, (await submitted).postDataJSON())).receipt,
			saved.receipt,
		);
		assert.equal(available(await read(bob)), 1);
		assert.equal(active(sql), "");
		assert.equal(receipts(sql), 2);
		runReminders(sql);
		assert.equal(sql("select count(*) from inbox"), "0");
		invariant(sql);
	},
	async function customers({ open, sql }) {
		const alice = await open("Alice");
		const home = (page) => page.getByRole("link", { name: "Tool desk", exact: true });
		const north = await open("Alice", "North", 390, alice.context());
		const staff = await open("Staff");
		const link = (p) => p.getByRole("link", { name: "Customers", exact: true });
		const bob = await open("Bob");
		const { reserve, saw } = orders(await read(alice));
		const downtown = await send(alice, request(alice, reserve));
		const northern = await send(north, request(north, orders(await read(north)).reserve));
		const cancelled = await send(alice, request(alice, saw));
		await send(alice, request(alice, { Cancel: cancelled.receipt }));
		await send(bob, request(bob, saw));
		const grant = (atom, value) =>
			sql(
				value
					? `insert into access_atoms(actor,target,atom,reach) select a.id,t.id,'${atom}','whole' from actors a cross join targets t where a.name='Staff' and t.title='North' on conflict do nothing`
					: `delete from access_atoms where atom='${atom}' and actor=(select id from actors where name='Staff') and target=(select id from targets where title='North')`,
			);
		grant("release", false);
		const label = "Release Drill · Alice #1";
		const northLabel = "Release Drill · Alice #2";
		await expect(button(staff, label)).toBeEnabled();
		const queue = await verifyControls(staff);
		await home(staff).click();
		await link(staff).click();
		staff.api = staff.url() + "/state";
		const overview = staff.url();
		await expect(staff.getByRole("heading", { level: 1 })).toHaveText("Customers");
		const section = (name) => staff.locator("section").filter({
			has: staff.getByRole("heading", { name, exact: true }),
		});
		const a = section("Alice");
		await expect(a).toContainText("2 current · 1 past");
		await expect(a.locator(".record")).toHaveText([/North.*Reserved/, /Downtown.*Reserved/, /Downtown.*Cancelled/]);
		await expect(section("Bob")).toContainText("Circular saw");
		await expect(section("Bob")).not.toContainText("Drill");
		await expect(button(staff, northLabel)).toHaveCount(0);
		const controls = await verifyControls(staff);
		const bound = controls.find((c) => c.offer.label === label);
		assert.equal(bound.target, alice.target);
		assert.deepEqual(bound.command, release(downtown.receipt));
		assert.deepEqual(bound.command, queue.find((c) => c.offer.label === label).command);
		assert.equal(controls.find((c) => c.offer.label === northLabel).offer.presentation, "hidden");
		await click(staff, label);
		await click(staff, "Cancel");
		assert.equal(receipts(sql), 5);
		await click(staff, label);
		// Lose the response, then reload the global read and retry the original workspace request.
		const endpoint = overview.replace(/overview$/, alice.target + "/state");
		await staff.route(endpoint, async (route) => {
			await route.fetch();
			await route.abort();
		});
		const submitted = staff.waitForRequest((r) => r.method() === "POST");
		await click(staff, "Confirm");
		const post = await submitted;
		assert.equal(post.url(), endpoint);
		await expect(button(staff, "Retry same request")).toBeVisible();
		await staff.unroute(endpoint);
		await staff.reload();
		const retry = staff.waitForRequest((r) => r.method() === "POST");
		await click(staff, "Retry same request");
		assert.deepEqual((await retry).postDataJSON(),post.postDataJSON());
		await expect(button(staff, "Retry same request")).toBeHidden();
		assert.equal(post.postDataJSON().target, alice.target);
		await expect(a).toContainText("1 current · 2 past");
		await expect(a).toContainText("Released");
		await expect(button(alice, "Reserve Drill")).toBeEnabled();
		await expect(button(north, "Reserve Drill")).toBeDisabled();
		assert.equal(receipts(sql), 6);
		grant("release", true);
		await click(staff, northLabel);
		await expect(staff.getByRole("main")).toContainText("North");
		grant("read_queue", false);
		await expect(button(staff,"Confirm")).toHaveCount(0);
		await expect(a).toContainText("0 current · 2 past");
		await expect(staff.getByRole("main")).not.toContainText("North");
		assert.deepEqual((await read(staff)).workspaces.map(w => w.target), [alice.target]);
		assert.equal(sql("select count(*) from reservations where id='" + northern.receipt + "' and released_at is null"), "1");
		// A temporary grant can reveal the missing desk and expire without a database notification.
		sql("insert into timed_grants(actor,target,atom,starts_at,ends_at) select u.id,t.id,'read_queue',now(),now()+interval '2 seconds' from actors u cross join targets t where u.name='Staff' and t.title='North'");
		await expect(a).toContainText("1 current · 2 past");
		await expect(a).toContainText("0 current · 2 past");
		await home(bob).click();
		await expect(link(bob)).toHaveCount(0);
		for (const url of [overview,staff.api]) {
			assert.equal((await bob.request.get(url.replace("/Staff/", "/Bob/"))).status(), 403);
		}
		sql("delete from access_atoms where atom='read_queue' and actor=(select id from actors where name='Staff')");
		await expect(staff.getByRole("status")).toHaveText("No access");
		await expect(staff.getByRole("main")).not.toContainText("Alice");
		await home(staff).click();
		await expect(link(staff)).toHaveCount(0);
	},
	resident,
	historyWitness,
	releaseDelta,
	droppedDelta,
	scopedReads,
	replay,
	calculationParity,
	async function temporaryCoverage({ open, sql, together }) {
		const alice = await open("Alice"),
			bob = await open("Bob");
		const m = await read(alice);
		const first = await send(alice, request(alice, orders(m).reserve));
		const second = await send(alice, request(alice, orders(m).saw));
		assert.deepEqual((await read(bob)).reservations, []);
		sql(`insert into timed_grants(actor,target,atom,starts_at,ends_at)
          select u.id,t.id,g.atom,now()-interval '10 minutes',now()+interval '10 minutes'
          from actors u cross join targets t cross join (values ('read'),('read_queue'),('release')) g(atom)
          where u.name='Bob' and t.title='Downtown'`);
		await bob.reload();
		await expect(bob.locator(".record")).toHaveCount(2);
		const queue = await verifyControls(bob);
		assert.equal(
			queue.filter(
				(c) => c.command.Release && c.offer.presentation === "enabled",
			).length,
			2,
		);
		const north = await open("Bob", "North", 390, bob.context());
		assert.equal((await read(north)).access.release ?? false, false);
		const previous = request(bob, release(first.receipt));
		assert.equal((await send(bob, previous)).status, "committed");
		await bob.reload();
		await click(bob, "Release Circular saw · Alice #2");
		// Let the timed grant expire by wall clock while the first writer waits on its row.
		sql("update timed_grants set ends_at=now()+interval '1 second'");
		const stale = request(bob, release(second.receipt));
		const [attempt, replay] = await together(
			bob.target,
			() => send(bob, stale),
			() => send(bob, previous),
			undefined,
			() => Bun.sleep(1300),
		);
		assert(attempt.status === "forbidden" || attempt.reason === "Forbidden");
		assert.equal(replay.status, "committed");
		assert.equal(replay.receipt, first.receipt);
		await expect(button(bob, "Confirm")).toHaveCount(0, { timeout: 9000 });
		await expect(bob.locator(".record")).toHaveCount(0);
		await verifyControls(bob);
		assert.equal(active(sql), "Alice");
		assert.equal(receipts(sql), 3);
	},
	async function dataDrivenCatalog({ open, sql }) {
		const name = "Planer " + crypto.randomUUID().slice(0, 8);
		const id =
			sql(`with new_item as (insert into equipment(name) values ('${name}') returning id)
      insert into stock(target_id,equipment,units)
      select t.id,e.id,1 from targets t cross join new_item e where t.title='Downtown' returning id`);
		const page = await open("Alice"),
			north = await open("Alice", "North");
		const m = await read(page);
		const command = reserveFor(m, name);
		assert.equal(command.Reserve, id);
		assert.equal(
			(await send(north, request(north, command))).reason,
			"Forbidden",
		);
		const trace = inspect(m, command);
		assert.equal(trace.coverage, "sampled");
		assert.equal(trace.offer.label, "Reserve " + name);
		assert.deepEqual(trace.rows, [name]);
		const row = m.stock.findIndex((s) => s.id === id);
		const effects = (field) =>
			trace.observed.find((x) => x.path === "/stock/" + row + "/" + field)
				?.changes;
		assert.deepEqual(effects("name"), ["label", "rows"]);
		for (const field of ["id", "active", "units"])
			assert(effects(field)?.includes("refusal"), field);
		await click(page, trace.offer.label);
		await expect(page.getByRole("heading", { level: 1 })).toHaveText(
			trace.offer.label,
		);
		const renamed = "Bench " + name;
		sql(`update equipment set name='${renamed}' where name='${name}'`);
		await expect(page.getByRole("heading", { level: 1 })).toHaveText(
			"Reserve " + renamed,
			{ timeout: 9000 },
		);
		const captured = Promise.withResolvers(),
			respond = Promise.withResolvers();
		await page.route(page.api, async (route) => {
			if (route.request().method() !== "POST") return route.continue();
			captured.resolve(route.request().postDataJSON());
			await respond.promise;
			await route.continue();
		});
		let body;
		try {
			await click(page, "Confirm");
			body = await captured.promise;
			await expect(page.getByRole("status")).toHaveText(
				"Reserve " + renamed + " · Pending",
			);
			await expect(button(page, "Reserve " + renamed)).toBeDisabled();
			assert.equal(receipts(sql), 0);
			assert.equal(active(sql), "");
		} finally {
			respond.resolve();
		}
		assert.deepEqual(body.intent.command, command);
		await expect(page.locator(".record")).toContainText(renamed);
		assert.equal(sql("select inventory from reservations"), id);
		const staff = await open("Staff");
		await click(staff, "Release " + renamed + " · Alice #1");
		await click(staff, "Confirm");
		await expect(staff.locator(".record")).toContainText("Released");
		const replay = await send(page, body);
		assert.equal(replay.receipt, sql("select id from reservations"));
		assert.equal(replay.model.reservations[0].active, false);
		assert.equal(available(replay.model, renamed), 1);
		assert.equal(receipts(sql), 2);
	},
	async function replacedInventory({ open, sql }) {
		const a = await open("Alice");
		const { reserve } = orders(await read(a));
		sql(
			`update stock set id=gen_random_uuid() where id='${reserve.Reserve}'`,
		);
		assert.equal((await send(a, request(a, reserve))).reason, "Forbidden");
		assert.equal(receipts(sql), 0);
		assert.equal(active(sql), "");
		const replacement = orders(await read(a)).reserve;
		assert.notEqual(replacement.Reserve, reserve.Reserve);
		assert.equal((await send(a, request(a, replacement))).status, "committed");
	},

	async function scopedPermissionChange({ open, sql }) {
		const a = await open("Alice"),
			north = await open("Staff", "North");
		const { reserve, saw } = orders(await read(a));
		const old = request(a, reserve);
		const saved = await send(a, old);
		assert.equal(
			(await send(north, request(north, release(saved.receipt)))).reason,
			"Forbidden",
		);
		await click(a, "Reserve Circular saw");
		await expect(button(a, "Confirm")).toBeVisible();
		sql(
			"delete from access_atoms where atom='reserve' and actor=(select id from actors where name='Alice')",
		);
		await expect(button(a, "Confirm")).toHaveCount(0, { timeout: 9000 });
		await expect(button(a, "Reserve Circular saw")).toHaveCount(0);
		await expect(a.getByRole("heading", { level: 1 })).toHaveText("Downtown");
		assert.equal((await send(a, old)).receipt, saved.receipt);
		assert.equal((await send(a, request(a, saw))).reason, "Forbidden");
		assert.equal(active(sql), "Alice");
		assert.equal(receipts(sql), 1);
	},
	async function aliceFirstMobile(h) {
		await race(h, "Alice", "Bob", 390);
	},
	async function bobFirstDesktop(h) {
		await race(h, "Bob", "Alice", 1024);
	},
	async function oneActiveReservation({ open, together, sql }) {
		const alice = await open("Alice");
		const other = await open("Alice");
		const model = await read(alice);
		const { saw } = orders(model);
		const trace = inspect(model, saw);
		const row = model.stock.findIndex((s) => s.id === saw.Reserve);
		assert(trace.observed.some((e) =>
			e.path === "/stock/" + row + "/active" && e.changes.includes("refusal")
		));
		// Two distinct requests compete for two units. Only the customer limit can stop one.
		const [first, second] = await together(
			alice.target,
			() => send(alice, request(alice, saw)),
			() => send(other, request(other, saw)),
			(schema) =>
				`SELECT ${schema}.c1_hold('${alice.target}','a new reservations'), pg_backend_pid()`,
		);
		assert.equal(first.status, "committed");
		assert.equal(second.reason, "AlreadyReserved");
		assert.equal(receipts(sql), 1);
		assert.equal(active(sql), "Alice");
		assert.equal(available(second.model, "Circular saw"), 1);
		await other.reload();
		await expect(button(other, "Reserve Circular saw")).toBeDisabled();
		await expect(other.getByText("You already reserved this item.")).toBeVisible();
		await expect(button(other, "Reserve Drill")).toBeEnabled();
		await verifyControls(other);

		// Seeing Alice’s reservation in the queue must not disqualify Bob.
		sql(
			"update access set read_reach='whole' where actor=(select id from actors where name='Bob');" +
				"insert into access_atoms(actor,target,atom,reach) select a.id,t.id,'read_queue','whole' from actors a cross join targets t where a.name='Bob'",
		);
		const bob = await open("Bob");
		await expect(bob.locator(".record")).toContainText("Alice");
		await expect(button(bob, "Reserve Circular saw")).toBeEnabled();
		assert.equal((await send(bob, request(bob, saw))).status, "committed");
		await click(other, "Cancel Circular saw #1");
		await click(other, "Confirm");
		await expect(button(other, "Reserve Circular saw")).toBeEnabled();
		assert.equal((await send(other, request(other, saw))).status, "committed");
		invariant(sql);
	},
	async function duplicateInFlight({ open, together, sql }) {
		const a = await open("Alice");
		const { reserve, saw } = orders(await read(a));
		const intent = request(a, saw);
		const [x, y] = await together(
			a.target,
			() => send(a, intent),
			() => send(a, intent),
		);
		assert.equal(x.status, "committed");
		assert.equal(y.status, "committed");
		assert.equal(x.receipt, y.receipt);
		const changed = request(a, reserve, intent.intent.id);
		assert.equal((await send(a, changed)).status, "conflict");
		assert.equal(available(await read(a), "Circular saw"), 1);
		assert.equal(available(await read(a)), 1);
		assert.equal(receipts(sql), 1);
		assert.equal(active(sql), "Alice");
	},
	async function droppedReply({ open, sql }) {
		const a = await open("Alice");
		let original;
		await a.route(a.api, async (route) => {
			if (route.request().method() !== "POST") return route.continue();
			original = route.request().postDataJSON();
			await route.fetch();
			await route.abort();
		});
		await click(a, "Reserve Drill");
		await click(a, "Confirm");
		await expect(button(a, "Retry same request")).toBeVisible();
		const receipt = sql("select id from reservations");
		assert.match(receipt, /^[a-f0-9-]{36}$/);
		await a.unroute(a.api);
		const bob = await open("Bob", "Downtown", 390, a.context());
		const north = await open("Alice", "North", 390, a.context());
		await expect(button(bob, "Retry same request")).toBeHidden();
		assert.equal((await send(bob, original)).status, "forbidden");
		assert.equal((await send(north, original)).status, "forbidden");
		await a.reload();
		const retry = a.waitForRequest((r) => r.method() === "POST");
		await click(a, "Retry same request");
		assert.deepEqual((await retry).postDataJSON(), original);
		await expect(a.getByRole("status")).toContainText(receipt);
		assert.equal(receipts(sql), 1);
		assert.equal(sql("select count(*) from reservations"), "1");
	},
	async function staleReleaseAndHistory({ open, sql }) {
		const a = await open("Alice"),
			b = await open("Bob");
		const { reserve } = orders(await read(a));
		const original = request(a, reserve);
		const saved = await send(a, original);
		const staff = await open("Staff");
		await expect(button(staff, "Reserve Drill")).toHaveCount(0);
		await a.reload();
		await expect(a.locator(".record")).toContainText("Alice");
		await expect(a.getByRole("button", { name: /Release/ })).toHaveCount(0);
		const label = "Release Drill · Alice #1";
		await click(staff, label);
		await click(staff, "Cancel");
		assert.equal(receipts(sql), 1);
		const delayed = request(staff, release(saved.receipt));
		await click(staff, label);
		const hold = Promise.withResolvers(),
			pending = Promise.withResolvers();
		await staff.route(staff.api, async (r) => {
			if (r.request().method() !== "POST") return r.continue();
			pending.resolve(r.request().postDataJSON());
			await hold.promise;
			await r.continue();
		});
		const answer = staff.waitForResponse(
			(r) => r.url() === staff.api && r.request().method() === "POST",
		);
		await click(staff, "Confirm");
		try {
			assert.deepEqual(
				(await pending.promise).intent.command,
				delayed.intent.command,
			);
			const second = await open("Staff", "Downtown", 1024);
			await click(second, label);
			await click(second, "Confirm");
			await expect(second.locator(".record")).toContainText("Released");
			assert.equal(available(await read(b)), 1);
			assert.equal((await send(b, request(b, reserve))).status, "committed");
		} finally {
			hold.resolve();
		}
		assert.equal((await (await answer).json()).reason, "NoLongerActive");
		const replay = await send(a, original);
		assert.equal(replay.receipt, saved.receipt);
		assert.equal(replay.model.reservations[0].active, false);
		assert.equal(available(replay.model), 0);
		assert.equal(active(sql), "Bob");
		assert.equal(receipts(sql), 3);
		runReminders(sql);
		runReminders(sql);
		assert.equal(
			sql("select name from inbox join actors on recipient=actors.id"),
			"Bob",
		);
		invariant(sql);
	},
	async function currentGrants({ open, sql }) {
		const a = await open("Alice"),
			b = await open("Bob");
		const { reserve } = orders(await read(a));
		const original = request(a, reserve);
		const saved = await send(a, original);
		const staff = await open("Staff");
		assert.equal(
			(await send(a, request(a, release(saved.receipt)))).reason,
			"Forbidden",
		);
		assert.equal(
			(await send(staff, request(staff, reserve))).reason,
			"Forbidden",
		);
		assert.equal(
			(await send(b, request(b, reserve, original.intent.id))).reason,
			"Unavailable",
		);
		assert.equal((await b.request.get(staff.api)).status(), 403);
		await click(staff, "Release Drill · Alice #1");
		// Revoke between confirmation and admission while the stream remains active.
		await staff.route(staff.api, (r) => {
			if (r.request().method() === "POST") {
				sql("delete from access where actor=(select id from actors where name='Staff')");
			}
			return r.continue();
		});
		await click(staff, "Confirm");
		await expect(staff.getByRole("status")).toHaveText("No access");
		await staff.unroute(staff.api);
		await staff.reload();
		await expect(staff.getByRole("status")).toHaveText("No access");
		assert.equal((await staff.request.get(staff.api)).status(), 403);
		await expect(staff.locator("body")).not.toContainText("Alice");
		sql(
			"delete from access where actor=(select id from actors where name='Alice')",
		);
		assert.deepEqual(Object.keys(await send(a, original)).sort(), [
			"id",
			"status",
		]);
		assert.equal((await send(a, original)).status, "forbidden");
		assert.equal(active(sql), "Alice");
		assert.equal(receipts(sql), 1);
	},
	async function twoUnitsAndSeparateDesks({ open, sql }) {
		const a = await open("Alice"),
			b = await open("Bob"),
			staff = await open("Staff", "Downtown", 1024);
		const north = await open("Alice", "North");
		const unrelated = await read(north);
		const stream = await north.context().newCDPSession(north);
		await stream.send("Network.enable");
		let northRefreshes = 0;
		stream.on("Network.eventSourceMessageReceived", () => northRefreshes++);
		const m = await read(a);
		const { saw, sander } = orders(m);
		assert.equal(observe(m, saw).refusal, null);
		assert.equal(observe(m, sander).refusal, "Unavailable");
		assert.equal((await send(a, request(a, sander))).reason, "Unavailable");
		await click(a, "Reserve Circular saw");
		const retired = await button(a, "Confirm").elementHandle();
		await click(a, "Cancel");
		await click(a, "Reserve Drill");
		await retired.evaluate((el) => el.click());
		await expect(a.getByRole("heading", { level: 1 })).toHaveText(
			"Reserve Drill",
		);
		await click(a, "Cancel");
		assert.equal(receipts(sql), 0);
		const first = await send(a, request(a, saw));
		const second = await send(b, request(b, saw));
		assert.notEqual(first.receipt, second.receipt);
		assert.equal((await send(a, request(a, saw))).reason, "Unavailable");
		await staff.reload();
		await expect(staff.locator(".record")).toHaveCount(2);
		await click(staff, "Release Circular saw · Bob #2");
		await click(staff, "Confirm");
		await expect(staff.getByRole("status")).toContainText(second.receipt);
		for (const p of [a, b, staff]) {
			const after = await read(p);
			assert.equal(available(after, "Circular saw"), 1);
			assert.equal(available(after), 1);
			await p.reload();
			await expect(
				p.locator(".row").filter({ hasText: "Circular saw" }).first(),
			).toContainText("1 available");
		}
		assert.deepEqual(await read(north), unrelated);
		assert.equal(northRefreshes, 0, "Downtown writes refreshed North");
		assert.equal(active(sql), "Alice");
		assert.equal(receipts(sql), 3);
		await expect(button(b, "Reserve Circular saw")).toBeEnabled();
		assert.equal((await send(b, request(b, saw))).status, "committed");
		invariant(sql);
	},
], "Downtown");
