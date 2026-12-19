// Check shared module roots against Cargo's actual inputs. Never import or publish a file.
import { existsSync, readFileSync, readdirSync, realpathSync } from "node:fs";
import { relative, resolve } from "node:path";

const [, , source, ...builds] = process.argv;
const base = realpathSync(source) + "/src";
const roots = [base + "/model.rs"];
if (existsSync(base + "/model")) {
	for (const entry of readdirSync(base + "/model", { withFileTypes: true })) {
		const path = base + "/model/" + entry.name;
		if (entry.isDirectory()) roots.push(path + "/mod.rs");
		else if (entry.name.endsWith(".rs")) roots.push(path);
	}
}
const candidates = roots.filter(existsSync).sort();
if (!candidates.length) process.exit(0);
for (const file of builds) {
	// Rust dep-info uses make-style escaped spaces.
	const inputs = readFileSync(file, "utf8").trimEnd().split(/(?<!\\)\s+/);
	const compiled = new Set(inputs.map((path) => resolve(path.replaceAll("\\ ", " "))));
	for (const path of candidates) {
		if (compiled.has(path)) continue;
		console.error(`Uncompiled model root: ${relative(process.cwd(), path)} (${file}). Check the parent mod declaration.`);
		process.exitCode = 1;
	}
}
