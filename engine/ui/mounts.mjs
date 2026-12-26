// Compare ordinary Rust modules with Cargo's dep-info. Never auto-import a file.
import { existsSync, readFileSync, readdirSync, realpathSync } from "node:fs";
import { relative, resolve } from "node:path";

const [, , source, native, browser] = process.argv;
const base = realpathSync(source) + "/src";
function inputs(file) {
	const words = readFileSync(file, "utf8").trimEnd().split(/(?<!\\)\s+/);
	return new Set(words.map(path => resolve(path.replaceAll("\\ ", " "))));
}
const host = inputs(native);
const wasm = browser && inputs(browser);
const files = readdirSync(base, { recursive: true }).sort();
const hasModelDir = existsSync(resolve(base, "model"));
const hasStoreDir = existsSync(resolve(base, "store"));

for (const file of files) {
	// `./kit prove` builds these.
	if (!file.endsWith(".rs") || file.endsWith("/proofs.rs")) continue;
	const path = resolve(base, file);
	const server = host.has(path);
	const client = wasm?.has(path);
	// A shared feature root has to exist in both builds. A nested helper
	// can be target-specific (for example, a native concurrency witness).
	const shared = /^model(?:\.rs|\/[^/]+\.rs|\/[^/]+\/mod\.rs)$/.test(file);
	const store = /^store[./]/.test(file);
	const view = /^view[./]/.test(file);
	if ((view && server) || (store && client)) {
		console.error(`Wrong target: ${relative(process.cwd(), path)} belongs only in the ${view ? "browser" : "host"} build. Move shared logic to the model.`);
		process.exitCode = 1;
		continue;
	}
	// Rails-style 1-to-1 layer stem alignment: every store/<stem>.rs (except db.rs)
	// must match model/<stem>.rs (or model/<stem>/mod.rs), and store.rs must not
	// hide inline Persist impls once src/store/ exists.
	const storeStem = file.match(/^store\/([^/]+)\.rs$/)?.[1];
	if (storeStem && storeStem !== "db") {
		const hasModel = existsSync(resolve(base, `model/${storeStem}.rs`))
			|| existsSync(resolve(base, `model/${storeStem}/mod.rs`));
		if (!hasModel) {
			console.error(`Unaligned store module: ${relative(process.cwd(), path)} has no matching model/${storeStem}.rs.`);
			process.exitCode = 1;
		}
	}
	if (hasModelDir && hasStoreDir && file === "store.rs") {
		const text = readFileSync(path, "utf8");
		if (/\b(?:c1::persist!|impl\s+Persist<)/.test(text)) {
			console.error(`Inline persistence in ${relative(process.cwd(), path)}: move Persist impls into matching src/store/<feature>.rs files.`);
			process.exitCode = 1;
		}
	}
	let missing;
	if ((shared || store) && !server) missing = native;
	else if (wasm && (shared || view) && !client) missing = browser;
	else if (wasm && !server && !client && !file.startsWith("bin/")) missing = "either target";
	else continue;
	console.error(`Uncompiled module: ${relative(process.cwd(), path)} (missing from ${missing}). Check the parent mod declaration.`);
	process.exitCode = 1;
}

const viewsDir = resolve(realpathSync(source), "views");
if (existsSync(viewsDir)) {
	for (const file of readdirSync(viewsDir, { recursive: true }).sort()) {
		if (!file.endsWith(".sql")) continue;
		const path = resolve(viewsDir, file);
		if (!host.has(path)) {
			console.error(`Unincluded view file: ${relative(process.cwd(), path)} (missing from ${native}). List it in Store::VIEWS.`);
			process.exitCode = 1;
		}
	}
}
