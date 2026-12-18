// Exercise a real policy edit in a private copy. Never modify the running project.
import { cpSync, readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { execFileSync, spawnSync } from "node:child_process";
import { assert, expect, run, read, button, send, request } from "./lab.mjs";
const root = process.cwd();
const dir = root + "/.lab/change";
mkdirSync(dir, { recursive: true });
for (const path of [
	"Cargo.toml",
	"Cargo.lock",
	"kit",
	"engine",
	"starter",
	"drill",
]) {
	cpSync(path, dir + "/" + path, { recursive: true });
}
process.chdir(dir);
const model = "drill/src/model.rs",
	view = "drill/src/view.rs";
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
			sql("alter table inventory disable trigger c1_change");
			const broken = catalog();
			assert.equal(broken.status, 1, broken.stderr);
			assert(JSON.parse(broken.stdout).routes.some((route) =>
				route.root === "read_stock" && route.source === "inventory" && route.gap
			));
			console.log("DETECTED disabled inventory trigger in catalog");
		},
	], "Downtown");
};
const held = replace(
	original,
	"if self.available() == 0",
	"if self.available() <= 1",
);
try {
	writeFileSync(
		model,
		replace(
			original,
			"Command::Release(_) => Policy::Both(Atom::Release, Atom::ReadQueue),",
			"",
		),
	);
	const missing = spawnSync(
		"cargo",
		["check", "--locked", "-p", "drill", "--lib"],
		{ encoding: "utf8" },
	);
	assert.notEqual(missing.status, 0);
	assert.match(missing.stderr, /error\[E0004\][^\n]*Release/);
	console.log("DETECTED missing Release policy at compile time");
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
