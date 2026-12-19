import { assert, read, send, request } from "./lab.mjs";
import { attach } from "../examples/mcp/client.mjs";

// One reservation crosses two transports. Change the caller's grants while
// both are open and compare the browser's scoped read with the MCP read.
export async function agentGrants({ base, sql, open }) {
	const desk = await open("Alice", "Downtown");
	const target = desk.target;
	const alice = await attach("Alice", base);
	const bob = await attach("Bob", base);
	const staff = await attach("Staff", base);
	try {
		const tools = (await alice.tools()).map((t) => t.name);
		assert.deepEqual(tools, [
			"workspaces",
			"read",
			"reserve",
			"release",
			"cancel",
		]);
		const snapshot = async (agent) => agent.call("read", { target });
		const before = await snapshot(alice);
		assert.deepEqual(before, await read(desk));
		const input = before.stock.find((s) => s.name === "Drill").id;
		const write = (agent, name, input) =>
			agent.call(name, { target, input, request: crypto.randomUUID() });
		const args = { target, request: crypto.randomUUID(), input };
		const claim = await alice.call("reserve", args);
		assert.equal(claim.status, "committed");
		// The receipt is scoped to the actual actor, even across sessions and clients.
		const repeat = await send(
			desk,
			request(desk, { Reserve: input }, args.request),
		);
		assert.equal(repeat.receipt, claim.receipt);
		assert.equal(sql("select count(*) from receipts"), "1");
		assert.equal((await snapshot(bob)).reservations.length, 0);
		assert.equal(
			(await write(bob, "cancel", claim.receipt)).status,
			"rejected",
		);
		assert.equal(
			(await write(alice, "release", claim.receipt)).status,
			"rejected",
		);
		const staffScope =
			" actor=(select id from actors where name='Staff') and target='" +
			target +
			"'";
		sql(
			"update access set permissions=permissions-'release' where" + staffScope,
		);
		assert.equal(
			(await write(staff, "release", claim.receipt)).status,
			"rejected",
		);
		sql(
			"insert into timed_grants(actor,target,atom,starts_at,ends_at) select actor,target,'release',now()-interval '1 minute',now()+interval '1 minute' from access where" +
				staffScope,
		);
		assert.equal(
			(await write(staff, "release", claim.receipt)).status,
			"committed",
		);
		sql("delete from timed_grants where" + staffScope);
		const next = await write(alice, "reserve", input);
		assert.equal(next.status, "committed");
		assert.equal(
			(await write(staff, "release", next.receipt)).status,
			"rejected",
		);
		sql("delete from access where" + staffScope);
		assert.equal(
			(await staff.call("workspaces")).workspaces.some((w) => w.id === target),
			false,
		);
		await assert.rejects(snapshot(staff));
		assert.equal(
			(await write(staff, "release", next.receipt)).status,
			"forbidden",
		);
		assert.equal(
			(await snapshot(alice)).reservations.some((r) => r.id === next.receipt),
			true,
		);
		sql(
			"update sessions set expires_at=now()-interval '1 minute' where actor=(select id from actors where name='Bob')",
		);
		await assert.rejects(bob.call("workspaces"));
	} finally {
		await Promise.all([alice.close(), bob.close(), staff.close()]);
	}
}
