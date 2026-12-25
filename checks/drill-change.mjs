// Exercise a real policy edit in a private copy. Never modify the running project.
import { cpSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { execFileSync, spawnSync } from "node:child_process";
import { assert, expect, run, read, button, send, request } from "./lab.mjs";
const root = process.cwd();
const dir = root + "/.lab/change";
mkdirSync(dir, { recursive: true });
// Keep the lockfile's workspace intact as optional libraries and examples grow.
const { workspace } = Bun.TOML.parse(readFileSync("Cargo.toml", "utf8"));
const packages = workspace.members.filter((path) => path !== "engine" && path !== "examples/drill");
for (const path of [
	"Cargo.toml",
	"Cargo.lock",
	"kit",
	"engine",
	"examples/drill",
	...packages.flatMap((path) => [path + "/Cargo.toml", path + "/src"]),
]) {
	cpSync(path, dir + "/" + path, { recursive: true });
}
process.chdir(dir);
const model = "examples/drill/src/model.rs",
	view = "examples/drill/src/screen.rs";
const original = readFileSync(model, "utf8"),
	layout = readFileSync(view, "utf8");
function replace(src, from, to) {
	assert.equal(src.split(from).length, 2, from);
	return src.replace(from, to);
}
const build = () =>
	execFileSync("bash", ["kit", "build", "drill"], { stdio: "inherit" });
const check = async () => {
	await run("drill", [
		async function holdOneBack({ open, sql, catalog }) {
			const p = await open("Alice"),
				staff = await open("Staff");
			const m = await read(p);
			const reserve = (name) => ({
				Reserve: m.stock.find((s) => s.name === name).id,
			});
			const observe = (cmd) =>
				JSON.parse(
					execFileSync("target/debug/drill", ["--observe"], {
						input: JSON.stringify([m, cmd]),
					}),
				);
			assert.equal(
				observe(reserve("Drill")).refusal,
				"Unavailable",
				"holdback admission",
			);
			assert.equal(observe(reserve("Circular saw")).refusal, null);
			await expect(button(p, "Reserve Drill")).toBeDisabled();
			await expect(button(p, "Reserve Circular saw")).toBeEnabled();
			await expect(
				p.locator(".row").filter({ hasText: "Drill" }).first(),
			).toContainText("1 available");
			await expect(
				staff.locator(".row").filter({ hasText: "Drill" }).first(),
			).toContainText("1 available");
			const result = await send(p, request(p, reserve("Drill")));
			assert.equal(result.reason, "Unavailable", "controller admission");
			assert.equal(sql("select count(*) from receipts"), "0");
			const commit = await send(p, request(p, reserve("Circular saw")));
			assert.equal(commit.status, "committed");
			await p.reload();
			await expect(button(p, "Reserve Circular saw")).toBeDisabled();
			assert.equal(sql("select count(*) from reservations"), "1");
			sql("alter view read_stock rename to base_stock; create view read_stock as select *, 0 as active from base_stock");
			const collision = catalog();
			assert.equal(collision.status, 1, collision.stderr);
			assert.match(collision.stdout, /count shadows/);
			sql("drop view read_stock; alter view base_stock rename to read_stock");
			console.log("DETECTED duplicate count in SQL view");
			sql("alter table stock disable trigger c1_update");
			const broken = catalog();
			assert.equal(broken.status, 1, broken.stderr);
			assert(JSON.parse(broken.stdout).routes.some((route) =>
				route.root === "read_stock" && route.source === "stock" && route.gap
			));
			console.log("DETECTED disabled stock trigger in catalog");
		},
	], "Downtown");
};
const held = replace(
	original,
	"if self.available() == 0",
	"if self.available() <= 1",
);
try {
	for (const [from, to, diagnostic] of [
		["reservations.inventory if active", "reservations.customer_id if active", /expected `InventoryId`, found `CustomerId`/],
		["units.saturating_sub(active)", "units.wrapping_sub(active)", /ordinary Rust method/],
	]) {
		writeFileSync(model, replace(original, from, to));
		const result = spawnSync("cargo", ["check", "--locked", "-p", "drill", "--lib"], {encoding:"utf8"});
		assert.notEqual(result.status, 0);
		assert.match(result.stderr, diagnostic);
		console.log("DETECTED invalid calculation", to);
	}
	writeFileSync(
		model,
		replace(
			original,
			"Policy::Whole(&[Atom::Release, Atom::ReadQueue]),",
			"Policy::Whole(&[]),",
		).replace(
			"impl Operation<Desk> for Release {",
			"#[cfg(never)] impl Operation<Desk> for Release {",
		),
	);
	const missing = spawnSync(
		"cargo",
		["check", "--locked", "-p", "drill", "--lib"],
		{ encoding: "utf8" },
	);
	assert.notEqual(missing.status, 0);
	assert.match(
		missing.stderr,
		/Operation<(?:model::)?Desk>.*is not implemented for `(?:model::)?Release`/,
	);
	console.log("DETECTED missing Release operation at compile time");
	writeFileSync(model, held);
	build();
	await check();
	writeFileSync(model, replace(held, "if self.available() <= 1", "if false"));
	build();
	await assert.rejects(check, /holdback admission/);
	console.log("DETECTED missing guard in native decision");
	writeFileSync(model, held);
	writeFileSync(
		view,
		replace(
			layout,
			"form_for(s.id)",
			'form_for(self.stock.iter().find(|row| row.name == "Circular saw").unwrap().id)',
		),
	);
	build();
	await assert.rejects(check, /Reserve Drill/);
	console.log("DETECTED wrong row binding in browser");
} finally {
	writeFileSync(model, original);
	writeFileSync(view, layout);
	process.chdir(root);
}
