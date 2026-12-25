import { readFileSync } from "node:fs";
import { execFileSync, spawnSync } from "node:child_process";
import { assert, button, click, expect, read, request, send, verifyControls } from "./lab.mjs";

// The fixture grants Staff both desks. Select base facts independently of
// read_reservations, including empty desks. No live grant query is reimplemented.
export async function historyWitness({ open, sql }) {
	const alice = await open("Alice");
	const bob = await open("Bob");
	const saw = (await read(alice)).stock.find((s) => s.name === "Circular saw");
	const first = await send(alice, request(alice, { Reserve: saw.id }));
	await send(alice, request(alice, { Cancel: first.receipt }));
	await send(bob, request(bob, { Reserve: saw.id }));
	const staff = await open("Staff", "Customers");
	const observed = await read(staff);
	const expected = JSON.parse(
		sql(`select jsonb_object_agg(t.id,jsonb_build_object('reservations',
        coalesce((select jsonb_agg(jsonb_build_object('id',r.id,'customer_id',r.owner_id,
        'inventory',r.inventory,'active',r.released_at is null,'cancelled',r.cancelled))
        from reservations r where r.target_id=t.id),'[]'::jsonb))) from targets t`),
	);
	const verify = (model) =>
		spawnSync("target/debug/drill", ["--oracle", "--witness"], {
			input: JSON.stringify({ observed: model, expected }),
			encoding: "utf8",
		});
	const good = verify(observed);
	assert.equal(good.status, 0, good.stderr);
	assert.equal(JSON.parse(good.stdout).witness.length, 2);
	for (const [pattern, mutate] of [
		[
			/Missing workspace/,
			(all) =>
				(all.workspaces = all.workspaces.filter(
					(w) => w.target === alice.target,
				)),
		],
		[
			/missing/,
			(_, desk) =>
				(desk.reservations = desk.reservations.filter((r) => r.active)),
		],
		[
			/customer_id.*mismatch/,
			(_, desk) =>
				(desk.reservations.find((r) => r.active).customer_id =
					desk.reservations.find((r) => !r.active).customer_id),
		],
		[/duplicate/i, (_, desk) => desk.reservations.push(desk.reservations[0])],
	]) {
		const changed = structuredClone(observed);
		mutate(
			changed,
			changed.workspaces.find((w) => w.target === alice.target).model,
		);
		const result = verify(changed);
		assert.equal(result.status, 2);
		assert.match(result.stderr, pattern);
	}
	sql(
		"alter view read_reservations rename to original_reservations; create view read_reservations as select * from original_reservations where active",
	);
	assert.match(verify(await read(staff)).stderr, /missing/);
}

export async function resident({ open, sql }) {
	const alice = await open("Alice");
	const reserve = async () => {
		const drill = (await read(alice)).stock.find((s) => s.name === "Drill");
		const answer = await send(alice, request(alice, { Reserve: drill.id }));
		assert.equal(answer.status, "committed");
		return answer.receipt;
	};
	const first = await reserve();
	const staff = await open("Staff", "Customers");
	const nav = staff.getByRole("navigation", { name: "Views" });
	const select = async (name) => {
		await nav.getByRole("link", { name, exact: true }).click({ timeout: 2500 });
		await expect(nav.getByRole("link", { name, exact: true })).toHaveAttribute(
			"aria-current",
			"page",
		);
	};
	const area = (name) => staff.getByRole("region", { name, exact: true });
	const current = (name) =>
		area(name).getByRole("button", { name: /Release Drill · Alice/ });
	const root = await read(staff);
	const report = JSON.parse(
		execFileSync("target/debug/drill", ["--oracle"], {
			input: JSON.stringify(root),
		}),
	);
	assert.deepEqual(report.navigation, [
		"Customers",
		"Inventory",
		"Equipment history",
		"All views",
	]);
	const requests = [];
	const track = (r) => requests.push(r.method() + " " + r.url());
	staff.on("request", track);
	for (const title of ["Inventory", "Equipment history", "Customers", "All views"]) {
		await select(title);
		await verifyControls(staff, root);
	}
	staff.off("request", track);
	assert.deepEqual(requests, []);
	for (const name of ["Customers", "Inventory", "Equipment history"]) {
		await expect(current(name)).toHaveCount(1);
		const offers = report.views.find((v) => v.title === name).controls;
		const release = offers.find((c) => c.command.Release === first);
		assert.equal(release.target, alice.target);
		assert.equal(release.offer.presentation, "enabled");
	}
	await current("Equipment history").click();
	await click(staff, "Cancel");
	assert.equal(sql("select count(*) from receipts"), "1");
	for (const [i, source] of [
		"Equipment history",
		"Inventory",
		"Customers",
	].entries()) {
		if (i > 0) await reserve();
		await expect(area("Customers")).toContainText("1 current");
		await current(source).click();
		await click(staff, "Confirm");
		for (const name of ["Customers", "Inventory", "Equipment history"]) {
			await expect(current(name)).toHaveCount(0);
			await expect(area(name)).toContainText("Released");
		}
		await expect(area("Customers")).toContainText(
			"0 current · " + (i + 1) + " past",
		);
		await expect(area("Inventory")).toContainText("1 available");
		await expect(button(alice, "Reserve Drill")).toBeEnabled();
	}
	assert.equal(sql("select count(*) from receipts"), "6");
	const broken = structuredClone(root);
	broken.workspaces.find((w) => w.target === alice.target).model.reservations =
		[];
	const probe = spawnSync("target/debug/drill", ["--oracle"], {
		input: JSON.stringify(broken),
		encoding: "utf8",
	});
	assert.notEqual(probe.status, 0);
	assert.match(probe.stderr, /incomplete/i);
	await reserve();
	await expect(current("Customers")).toHaveCount(1);
	await current("Inventory").click();
	// An incomplete queue must never become a claim of zero current bookings.
	sql(
		"alter view read_reservations rename to complete_history; create view read_reservations as select * from complete_history where not active; insert into c1_log(scope,source) select id,'targets' from targets; select pg_notify('c1_'||md5(current_schema()),'')",
	);
	await expect(staff.getByRole("status")).toContainText("Incomplete");
	await expect(button(staff, "Confirm")).toHaveCount(0);
	await expect(staff.getByRole("main")).not.toContainText("Alice");
	sql(
		"create or replace view read_reservations as select * from complete_history; insert into c1_log(scope,source) select id,'targets' from targets; select pg_notify('c1_'||md5(current_schema()),'')",
	);
	await expect(current("Customers")).toHaveCount(1);
	await expect(button(staff, "Confirm")).toHaveCount(0);
	sql(
		"delete from access where actor=(select id from actors where name='Staff') and target=(select id from targets where title='Downtown')",
	);
	await expect(area("Customers")).not.toContainText("Alice");
	await expect(area("Equipment history")).not.toContainText("Downtown");
	await expect(area("Inventory")).not.toContainText("Downtown");
}

// Count decoded bytes and identities, independent of HTTP compression.
export async function releaseDelta({ open, sql }) {
	const alice = await open("Alice"),
		bob = await open("Bob", "North");
	async function reserve(p, name) {
		const item = (await read(p)).stock.find((s) => s.name === name);
		const result = await send(p, request(p, { Reserve: item.id }));
		assert.equal(result.status, "committed");
		return result.receipt;
	}
	const id = await reserve(alice, "Drill");
	await reserve(bob, "Sander");
	const past = await reserve(alice, "Circular saw");
	await send(alice, request(alice, { Cancel: past }));
	sql(
		"insert into reservations(target_id,inventory,owner_id,released_at) select i.target_id,i.id,a.id,now() from stock i join equipment e on i.equipment=e.id cross join actors a cross join generate_series(1,500) where e.name='Drill' and a.name in ('Alice','Bob')",
	);
	const staff = await open("Staff", "Customers");
	await expect(staff.locator(".record")).toHaveCount(2003, { timeout: 20000 });
	const label = "Release Drill · Alice #1";
	const watch = await staff.context().newCDPSession(staff);
	await watch.send("Network.enable");
	const events = [],
		requests = [];
	watch.on("Network.eventSourceMessageReceived", (e) => events.push(e.data));
	staff.on("request", (r) => requests.push(r.method()));
	await click(staff, label);
	const post = staff.waitForResponse((r) => r.request().method() === "POST");
	await click(staff, "Confirm");
	const body = await (await post).body();
	await expect(button(staff, label)).toHaveCount(0);
	await expect(staff.locator(".record")).toHaveCount(2003);
	await expect.poll(() => events.length).toBeGreaterThan(0);
	const answer = JSON.parse(body);
	assert.equal(answer.receipt, id);
	assert.equal(answer.model, null);
	assert.deepEqual(requests, ["POST"]);
	const updates = events.map((e) => JSON.parse(e).Delta);
	assert(updates.every(Boolean), "unexpected snapshot");
	const edits = updates.flatMap((d) => d.edits);
	assert.deepEqual(edits.map((d) => d.relation).sort(), [
		"reservations",
		"stock",
	]);
	assert(
		edits.every(
			(d) =>
				d.target === alice.target &&
				d.put.length === 1 &&
				d.remove.length === 0,
		),
	);
	const changed = edits.find((d) => d.relation === "reservations").put[0][1];
	assert.equal(changed.id, id);
	assert.equal(changed.active, false);
	assert.equal(
		edits.find((d) => d.relation === "stock").put[0][1].id,
		changed.inventory,
	);
	console.log(
		"2003 rows, release bytes",
		body.length,
		"delta bytes",
		events.reduce((sum, e) => sum + Buffer.byteLength(e), 0),
	);
	// A permission reduction must replace the scope, including all local history.
	sql(
		"delete from access where actor=(select id from actors where name='Staff') and target=(select id from targets where title='North')",
	);
	await expect(staff.locator(".record")).toHaveCount(1002);
	await expect(staff.getByRole("main")).not.toContainText("North");
	await expect
		.poll(() => events.some((e) => JSON.parse(e).Snapshot))
		.toBe(true);
}

// Lose a complete SSE event while the tab still has an open review. The next
// event has a different base and must force re-admission of the entire scope.
export async function droppedDelta({ open, sql }) {
	const a = await open("Alice");
	const stock = (await read(a)).stock.find((s) => s.name === "Drill");
	const saved = await send(a, request(a, { Reserve: stock.id }));
	const staff = await open("Staff", "Customers");
	await staff.addInitScript(() => {
		window.snapshotCount = 0;
		window.dropNext = false;
		window.EventSource = class extends EventSource {
			constructor(...args) {
				super(...args);
				this.addEventListener("message", (e) => {
					const { Snapshot, Delta } = JSON.parse(e.data);
					if (Snapshot) window.snapshotCount++;
					if (Delta?.edits.length && window.dropNext) {
						window.dropNext = false;
						e.stopImmediatePropagation();
					}
				});
			}
		};
	});
	await staff.reload();
	await click(staff, "Release Drill · Alice #1");
	await staff.evaluate(() => {
		window.dropNext = true;
	});
	await send(a, request(a, { Cancel: saved.receipt }));
	await expect.poll(() => staff.evaluate(() => window.dropNext)).toBe(false);
	await expect(button(staff, "Confirm")).toBeVisible();
	await send(a, request(a, { Reserve: stock.id }));
	await expect
		.poll(() => staff.evaluate(() => window.snapshotCount), { timeout: 12000 })
		.toBeGreaterThan(1);
	await expect(button(staff, "Confirm")).toHaveCount(0);
	await expect(button(staff, "Release Drill · Alice #2")).toBeEnabled();
	await expect(staff.locator(".record")).toHaveCount(2);
	assert.equal(sql("select count(*) from receipts"), "3");
}

// Count evaluation of stock values on the server. A small SSE payload alone
// cannot distinguish selective SQL from diffing an entire collection.
export async function scopedReads({ open, sql, catalog }) {
	const plan = JSON.parse(catalog().stdout);
	assert.equal(plan.reads.one, "Tool desk");
	const inspect = async (page) =>
		JSON.parse(
			execFileSync("target/debug/drill", ["--oracle"], {
				input: JSON.stringify(await read(page)),
			}),
		);
	const personal = await open("Alice", "Downtown");
	const local = await inspect(personal);
	assert.deepEqual(local.scope, { one: plan.reads.one });
	await personal.context().close();
	assert.equal(plan.overview_requires, "read_queue");
	assert.deepEqual(plan.reads.relations, [
		{ list: "stock" },
		{ list: "customers" },
		{ list: "reservations" },
	]);
	const staff = await open("Staff", "Customers");
	const initial = await inspect(staff);
	assert.deepEqual(plan.reads.across, initial.navigation);
	assert.equal(initial.scope.requires, plan.overview_requires);
	assert.equal(initial.scope.across.length, 2);
	await staff.getByRole("link", { name: "Inventory", exact: true }).click();
	const area = staff.getByRole("region", { name: "Inventory", exact: true });
	const desk = (name) =>
		area.locator("section").filter({ hasText: name + " · Equipment" });
	await expect(desk("Downtown")).toContainText("Drill");
	await expect(desk("North")).toContainText("Drill");
	// Trap any read of North inside Postgres's READ ONLY projection transaction.
	sql(`alter view read_stock rename to actual_stock;
        create view read_stock as select target_id,sort_key,id,equipment_id,name,
        units + case when target_id=(select id from targets where title='North')
            then (units::text || 'x')::integer else 0 end as units
        from actual_stock;`);
	const drill = sql("select id from equipment where name='Drill'");
	const update = (name) =>
		`update stock set units=units+10 where target_id=(select id from targets where title='${name}') and equipment='${drill}';`;
	sql(update("Downtown"));
	await expect(desk("Downtown")).toContainText("11 available");
	// Restore North before testing a shared commit and shared equipment rename.
	sql("create or replace view read_stock as select * from actual_stock;");
	// Both desks changed in one commit. One notification cannot stand in for the set.
	sql(update("North") + update("Downtown"));
	await expect(desk("North")).toContainText("13 available");
	await expect(desk("Downtown")).toContainText("21 available");
	sql("update equipment set name='Hand drill' where name='Drill'");
	for (const name of ["Downtown", "North"])
		await expect(desk(name)).toContainText("Hand drill");
	sql(
		"delete from access_atoms where atom='read_queue' and actor=(select id from actors where name='Staff') and target=(select id from targets where title='North')",
	);
	await expect(desk("North")).toHaveCount(0);
	const scoped = await inspect(staff);
	assert.deepEqual(scoped.scope.across, [
		sql("select id from targets where title='Downtown'"),
	]);
	// Re-arm the North trap after revocation: a hidden location must never be read.
	sql(`create or replace view read_stock as select target_id,sort_key,id,equipment_id,name,
        units + case when target_id=(select id from targets where title='North')
            then (units::text || 'x')::integer else 0 end as units
        from actual_stock;`);
	sql(update("Downtown"));
	await expect(desk("Downtown")).toContainText("31 available");
}

// Record the exact events Chromium received and independently read the
// authorized projection once each transaction has settled.
export async function replay({ open, sql }) {
	const alice = await open("Alice");
	const bob = await open("Bob");
	const watch = await alice.context().newCDPSession(alice);
	await watch.send("Network.enable");
	const events = [];
	watch.on("Network.eventSourceMessageReceived", (e) =>
		events.push(JSON.parse(e.data)),
	);
	await alice.reload();
	await expect(button(alice, "Reserve Circular saw")).toBeEnabled();
	await expect.poll(() => events.length).toBeGreaterThan(0);
	const trace = { initial: events.shift(), steps: [] };
	assert(trace.initial.Snapshot);
	const saw = (await read(alice)).stock.find((s) => s.name === "Circular saw");
	let prior = await read(alice);
	const record = async (change) => {
		const result = await change();
		await expect
			.poll(() => events.some((e) => e.Delta?.edits.length))
			.toBe(true);
		const expected = await read(alice);
		for (const event of events.splice(0)) {
			if (event.Delta?.edits.length) prior = expected;
			trace.steps.push({ event, expected: prior });
		}
		return result;
	};
	const reserve = (p) => send(p, request(p, { Reserve: saw.id }));
	const mine = await record(() => reserve(alice));
	await expect(button(alice, "Reserve Circular saw")).toBeDisabled();
	await expect(
		alice.getByText("You already reserved this item."),
	).toBeVisible();
	const theirs = await record(() => reserve(bob));
	assert(!JSON.stringify(trace).includes(theirs.receipt));
	await record(() => send(alice, request(alice, { Cancel: mine.receipt })));
	await expect(button(alice, "Reserve Circular saw")).toBeEnabled();
	// External change removes the final visible customer and reservation.
	await record(() =>
		sql("delete from reservations where id='" + mine.receipt + "'"),
	);
	await expect(alice.locator(".record")).toHaveCount(0);
	await record(() => reserve(alice));
	await expect(button(alice, "Reserve Circular saw")).toBeDisabled();
	const run = () =>
		spawnSync("target/debug/drill", ["--oracle", "--replay"], {
			input: JSON.stringify(trace),
			encoding: "utf8",
		});
	const good = run();
	assert.equal(good.status, 0, good.stderr);
	assert.equal(JSON.parse(good.stdout).steps.length, trace.steps.length);
	const first = trace.steps[0].event.Delta;
	const original = first.base;
	first.base = first.revision;
	const gap = run();
	assert.equal(gap.status, 2);
	assert.match(gap.stderr, /Step 1: revision gap/);
	first.base = original;
	const index = trace.steps.findIndex((s) => s.event.Delta.edits.length);
	trace.steps[index].expected.reservations[0].active = false;
	const bad = run();
	assert.equal(bad.status, 2);
	assert(bad.stderr.includes(`Step ${index + 1}: incremental`));
}

// Use exactly the rows a particular user received. The second customer
// cannot reconstruct the public stock count from personal history.
export async function calculationParity({ open, sql, catalog }) {
	const { calculations } = JSON.parse(catalog().stdout);
	const evaluate = (name, row) => {
		const rule = calculations.find((c) => c.name === name);
		assert(rule, name);
		const hex = Buffer.from(JSON.stringify(row)).toString("hex");
		return JSON.parse(sql(`select to_json(${rule.sql}) from
			(select convert_from(decode('${hex}', 'hex'),'UTF8')::jsonb r) facts`));
	};
	const alice = await open("Alice");
	const bob = await open("Bob");
	const saw = (model) => model.stock.find((s) => s.name === "Circular saw");
	const key = saw(await read(alice)).id;
	const saved = await send(alice, request(alice, { Reserve: key }));
	const theirs = await read(bob);
	assert.deepEqual(theirs.reservations, []);
	assert.equal(evaluate("available", saw(theirs)), 1);
	await expect(button(bob, "Reserve Circular saw")).toBeEnabled();
	const mine = (await read(alice)).reservations[0];
	assert.equal(evaluate("held_by_me", mine), true);
	await expect(button(alice, "Reserve Circular saw")).toBeDisabled();
	await expect(alice.getByText("You already reserved this item.")).toBeVisible();
	const staff = await open("Staff");
	assert.equal(evaluate("held_by_me", (await read(staff)).reservations[0]), false);
	assert.equal(evaluate("pickup_reminded", mine), false);
	sql(readFileSync("examples/drill/reminders.sql", "utf8"));
	assert.equal(evaluate("pickup_reminded", (await read(alice)).reservations[0]), true);
	await expect(alice.getByText("Pickup reminder sent", { exact: true })).toBeVisible();
	await send(alice, request(alice, { Cancel: saved.receipt }));
	const end = await read(alice);
	assert.equal(evaluate("pickup_reminded", end.reservations[0]), false);
	assert.equal(evaluate("held_by_me", end.reservations[0]), false);
	assert.equal(evaluate("available", saw(end)), 2);
	await expect(alice.getByText("Pickup reminder sent", { exact: true })).toHaveCount(0);
	await expect(button(alice, "Reserve Circular saw")).toBeEnabled();
}
