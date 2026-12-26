// Generate a deterministic, single-page domain ontology from the compiled C1
// catalog (--oracle-db), plan (--plan), and optional external SQL/TS writers.
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

const args = process.argv.slice(2);
let externalDir = null;
let externalPrefix = "";
let grantsFile = null;
const positional = [];
for (let i = 0; i < args.length; i++) {
	if (args[i] === "--external" && args[i + 1]) {
		externalDir = args[++i];
	} else if (args[i] === "--schema" && args[i + 1]) {
		externalPrefix = `${args[++i]}\\.`;
	} else if (args[i] === "--grants" && args[i + 1]) {
		grantsFile = args[++i];
	} else {
		positional.push(args[i]);
	}
}
const [app, catalogPath, planPath] = positional;
if (!app || !catalogPath || !planPath) {
	console.error(
		"Usage: bun engine/ui/ontology.mjs <app> <catalog.json> <plan.json> [--external <dir>] [--schema <name>] [--grants <file>]",
	);
	process.exit(2);
}

const catalog = JSON.parse(readFileSync(catalogPath, "utf8"));
const plan = JSON.parse(readFileSync(planPath, "utf8"));

const ENGINE_TABLES = new Set([
	"actors", "sessions", "signed_in", "targets", "access",
	"access_atoms", "timed_grants", "receipts", "c1_log",
	"c1_migrations", "c1_known_atoms", "c1_staged_blobs",
	"target_features", "groups", "group_members", "roles",
	"role_atoms", "user_roles", "access_group_atoms",
]);

function scanExternalWriters(knownTables) {
	const writers = new Map();
	if (!externalDir || !existsSync(externalDir)) return writers;
	const add = (table, file) => {
		if (!knownTables.has(table)) return;
		if (!writers.has(table)) writers.set(table, new Set());
		writers.get(table).add(file);
	};
	const prefix = externalPrefix ? `(?:${externalPrefix})?` : "";
	const patterns = [
		new RegExp(`\\bINSERT\\s+INTO\\s+${prefix}([a-z][a-z0-9_]*)\\b`, "gi"),
		new RegExp(`\\bUPDATE\\s+${prefix}([a-z][a-z0-9_]*)\\s+(?:SET|[a-z]+\\s+SET)\\b`, "gi"),
		new RegExp(`\\bDELETE\\s+FROM\\s+${prefix}([a-z][a-z0-9_]*)\\b`, "gi"),
		new RegExp(`\\bCOPY\\s+${prefix}([a-z][a-z0-9_]*)\\b`, "gi"),
	];
	for (const entry of readdirSync(externalDir).sort()) {
		const path = join(externalDir, entry);
		if (!statSync(path).isFile()) continue;
		const text = readFileSync(path, "utf8");
		for (const re of patterns) {
			for (const m of text.matchAll(re)) add(m[1].toLowerCase(), path);
		}
	}
	return writers;
}

const bindings = catalog.bindings || {};
const baseTables = [...new Set([
	...Object.keys(bindings).filter(name => !name.startsWith("read_") && !ENGINE_TABLES.has(name)),
	...(plan.workers || []).flatMap(w => w.writes || []),
])].sort();
const knownSet = new Set(baseTables);
const extWriters = scanExternalWriters(knownSet);
const showExternal = Boolean(externalDir);

const viewSources = new Map();
const tableViews = new Map();
for (const route of catalog.routes || []) {
	if (!route.root?.startsWith("read_") || !route.source) continue;
	if (!viewSources.has(route.root)) viewSources.set(route.root, new Set());
	viewSources.get(route.root).add(route.source);
	if (!tableViews.has(route.source)) tableViews.set(route.source, new Set());
	tableViews.get(route.source).add(route.root);
}

const tableCommands = new Map();
for (const c of catalog.contracts || []) {
	for (const s of c.statements || []) {
		if (s.operation !== "insert" && s.operation !== "update") continue;
		if (!tableCommands.has(s.table)) tableCommands.set(s.table, new Set());
		const label = s.across ? `${c.action} (across ${s.across[0]}.${s.across[1]})` : c.action;
		tableCommands.get(s.table).add(label);
	}
}
const triggersOut = new Map();
const triggersIn = new Map();
for (const t of catalog.writes?.triggers || []) {
	if (!triggersOut.has(t.table)) triggersOut.set(t.table, []);
	triggersOut.get(t.table).push(`${t.name} → ${t.destination}`);
	if (!triggersIn.has(t.destination)) triggersIn.set(t.destination, []);
	triggersIn.get(t.destination).push(`${t.table}.${t.name}`);
}

// Map tables & ports -> Rust-owned background workers from plan.workers.
const tableWorkers = new Map();
const portWorkers = new Map();
for (const w of plan.workers || []) {
	for (const table of w.writes || []) {
		if (!tableWorkers.has(table)) tableWorkers.set(table, new Set());
		tableWorkers.get(table).add(w.name);
	}
	for (const port of w.ports || []) {
		if (!portWorkers.has(port)) portWorkers.set(port, new Set());
		portWorkers.get(port).add(w.name);
	}
}
const showWorkers = (plan.workers || []).length > 0;
const relationInfo = [];
const atomReads = new Map();
for (const rel of catalog.reads?.relations || []) {
	let kind, name, atom = "read";
	if (rel.detail) { kind = "detail"; name = rel.detail; }
	else if (rel.list) { kind = "list"; name = rel.list; }
	else if (rel.preview) { kind = `preview(${rel.preview[1]})`; name = rel.preview[0]; }
	else if (rel.granted) { kind = "granted"; name = rel.granted[0]; atom = rel.granted[1]; }
	else continue;
	const view = `read_${name}`;
	const cols = bindings[view] || [];
	const owned = cols.some(c => c.name === "owner_id");
	const addressed = cols.some(c => c.name === "only_for");
	const scope = owned && addressed ? "own + only_for" : owned ? "own" : addressed ? "only_for" : "workspace";
	relationInfo.push({ view, kind, atom, scope, sources: [...(viewSources.get(view) || [])].sort() });
	if (!atomReads.has(atom)) atomReads.set(atom, []);
	atomReads.get(atom).push(view);
}
relationInfo.sort((a, b) => a.view.localeCompare(b.view));

const appDir = existsSync(`examples/${app}/Cargo.toml`) ? `examples/${app}` : app;
const grantsText = grantsFile && existsSync(grantsFile) ? readFileSync(grantsFile, "utf8") : "";
const demoText = existsSync(`${appDir}/demo.sql`) ? readFileSync(`${appDir}/demo.sql`, "utf8") : "";
const inSql = (text, atom) => new RegExp(`'${atom}'`).test(text);

const code = s => `\`${s}\``;
const list = items => items.length ? items.map(code).join(", ") : "—";

const out = [];
out.push(`# ${app} Ontology`);
out.push("");
out.push(`> Generated by \`./kit db-check ${app} --write\`. Do not edit by hand.`);
out.push("> Single-page ownership map of every Postgres table, read view, C1 command, and permission atom.");
out.push("");

out.push("## 1. Tables & Writers");
out.push("");
const headers = ["Table", "Parent FK", "Owner Col", "Read Views", "C1 Command Writers"];
if (showWorkers) headers.push("Rust Workers");
headers.push("Triggers");
if (showExternal) headers.push(`External \`${externalDir}/\` Writers`);
out.push(`| ${headers.join(" | ")} |`);
out.push(`|${headers.map(() => "---").join("|")}|`);
for (const table of baseTables) {
	const cols = bindings[table] || [];
	const parents = [...new Set(cols.map(c => c.parent).filter(Boolean))].sort();
	const hasOwner = cols.some(c => c.name === "owner_id") ? "yes" : "—";
	const views = [...(tableViews.get(table) || [])].sort();
	const cmds = [...(tableCommands.get(table) || [])].sort();
	const workers = [...(tableWorkers.get(table) || [])].sort();
	const trigs = [...(triggersOut.get(table) || []), ...(triggersIn.get(table) || []).map(x => `← ${x}`)].sort();
	const cells = [code(table), list(parents), hasOwner, list(views), list(cmds)];
	if (showWorkers) cells.push(list(workers));
	cells.push(trigs.length ? trigs.join("; ") : "—");
	if (showExternal) {
		const ext = [...(extWriters.get(table) || [])].sort();
		cells.push(list(ext));
	}
	out.push(`| ${cells.join(" | ")} |`);
}
out.push("");

out.push("## 2. Read Views");
out.push("");
out.push("| View | Kind | Requires Atom | Row Scope | Feeding Tables |");
out.push("|---|---|---|---|---|");
for (const r of relationInfo) {
	out.push(`| ${code(r.view)} | ${r.kind} | ${code(r.atom)} | ${r.scope} | ${list(r.sources)} |`);
}
out.push("");

out.push("## 3. Commands & Capabilities");
out.push("");
out.push("| Command | Result Relation | Guards / Probes | Writes | Holds |");
out.push("|---|---|---|---|---|");
const contracts = [...(catalog.contracts || [])].sort((a, b) => a.action.localeCompare(b.action));
for (const c of contracts) {
	const guards = [...new Set((c.statements || []).filter(s => ["lock", "lock_many", "lock_under", "exists"].includes(s.operation)).map(s => s.across ? `${s.table} (across ${s.across[0]}.${s.across[1]})` : s.table))].sort();
	const writes = [...new Set((c.statements || []).filter(s => ["insert", "update"].includes(s.operation)).map(s => s.across ? `${s.operation}:${s.table} (across ${s.across[0]}.${s.across[1]})` : `${s.operation}:${s.table}`))].sort();
	const holds = [
		...(c.holds?.names || []),
		...(c.holds?.rows || []).map(r => Array.isArray(r) ? r.join(":") : String(r)),
	];
	out.push(`| ${code(c.action)} | ${code(c.relation)} | ${list(guards)} | ${list(writes)} | ${list(holds)} |`);
}
out.push("");

out.push("## 4. Permission Atoms");
out.push("");
const atomGrants = plan.atom_grants || {};
const showGrants = Boolean(grantsFile) || Object.keys(atomGrants).length > 0;
if (showGrants) {
	out.push("| Atom | Gated Read Views | Grant Rule | Demo Seed (`demo.sql`) |");
	out.push("|---|---|---|---|");
} else {
	out.push("| Atom | Gated Read Views | Demo Seed (`demo.sql`) |");
	out.push("|---|---|---|");
}
for (const atom of [...(plan.atoms || [])].sort()) {
	const views = (atomReads.get(atom) || []).sort();
	const demo = atom === "read" ? "all" : inSql(demoText, atom) ? "granted" : "—";
	if (showGrants) {
		const rule = atomGrants[atom] ? code(atomGrants[atom]) : (atom === "read" ? "required" : inSql(grantsText, atom) ? "granted" : "withheld");
		out.push(`| ${code(atom)} | ${list(views)} | ${rule} | ${demo} |`);
	} else {
		out.push(`| ${code(atom)} | ${list(views)} | ${demo} |`);
	}
}
out.push("");

const ports = [...(plan.ports || [])].sort((a, b) => a.name.localeCompare(b.name));
if (ports.length) {
	out.push("## 5. External Ports");
	out.push("");
	out.push("| Port | Rust Workers | Input Fields | Output Fields |");
	out.push("|---|---|---|---|");
	for (const p of ports) {
		const owners = [...(portWorkers.get(p.name) || [])].sort();
		const inFields = Object.keys(p.input?.properties || {}).sort();
		const outFields = Object.keys(p.output?.properties || {}).sort();
		out.push(`| ${code(p.name)} | ${list(owners)} | ${list(inFields)} | ${list(outFields)} |`);
	}
	out.push("");
}

process.stdout.write(out.join("\n"));
