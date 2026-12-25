import { previous, resultGroups } from "./paths.mjs";
// A self-contained, offline projection of the verifier's receipt.
const report = await Bun.stdin.json();
if (report.coverage !== "finite" || !report.protocols?.length) {
  throw new Error("A finite Oracle report is required");
}
if (process.argv[3]) {
  const result = Bun.spawnSync([process.argv[3], "--oracle-db"]);
  if (!result.success) throw new Error(result.stderr.toString() || "Catalog audit failed");
  const catalog = JSON.parse(result.stdout);
  if (catalog.resource !== report.resource) throw new Error("Catalog resource mismatch");
  report.properties = catalog.properties;
  const evidence=previous(catalog.resource);
  report.journeys=evidence?.journeys ?? [];
  for(const c of report.contracts) for(const trace of c.traces??[]) {
    trace.views=evidence?.traces?.find(t=>t.action===c.action && t.input===trace.input)?.views ?? [];
  }
  if(evidence) for(const p of report.properties) {
    p.paths=evidence.paths.filter(r=>r.action===p.action);
    p.missing=evidence.required.filter(o=>o.action===p.action&&!o.tests.length).map(o=>o.step+" "+o.edge);
  }
}
// A port is a declared step, including any parent lock. Table nodes can be
// shared. Their edges describe access, never identity of values across rows.
for (const db of report.properties ?? []) {
  db.ports = db.steps.map(s => {
    const side = ({ lock:"read", lock_many:"read", lock_under:"read", exists:"read", insert:"write", update:"write" })[s.operation];
    if (!side) throw new Error("Unknown catalog operation " + s.operation);
    const tables = [[s.table, s.columns]];
    if (s.locked_parent) tables.push([s.locked_parent[0], s.locked_parent[2]]);
    return { side, tables };
  });
}
report.groups = resultGroups(report.contracts);
const template = await Bun.file(new URL("./graph.html", import.meta.url)).text();
const output = process.argv[2];
await Bun.write(output, template.replace("__REPORT__", () =>
  JSON.stringify(report).replaceAll("<", "\\u003c")
));
console.log(output);