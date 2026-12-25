import { test, expect, spyOn } from "bun:test";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { focus, record, selectChecks } from "./paths.mjs";

function fixture(check) {
    const cwd = process.cwd();
    const dir = mkdtempSync(join(tmpdir(), "kit-walk-"));
    const log = spyOn(console, "log").mockImplementation(() => {});
    try {
        process.chdir(dir);
        for (const name of ["demo", "engine", "checks", ".oracle"]) mkdirSync(name);
        for (const file of ["kit","Cargo.toml","Cargo.lock","package.json","bun.lock"]) writeFileSync(file, "");
        check(() => log.mock.calls.map(args => args.join(" ")).join("\n"));
    } finally {
        log.mockRestore();
        process.chdir(cwd);
        rmSync(dir, {recursive:true});
    }
}

test("a new walk needs no prior path and cannot publish or replace a receipt", () => fixture(() => {
    const checks = [function addItem() {}];
    const selection = selectChecks("demo", checks, "--walk", "addItem");
    expect(selection.tests).toEqual(["addItem"]);
    expect(() => selectChecks("demo", checks, "--walk", "typo")).toThrow(/addItem/);
    const catalog = {reads:{dependencies:{}}, properties:[
        {action:"Add",steps:[{operation:"insert",step:"Create",table:"items"}]},
    ]};
    function finish(selected) {
        const run = record("demo", checks, selected);
        try {
            run.passed("addItem");
            run.finish(catalog, [], []);
        } finally {
            run.close();
        }
    }
    finish(selection);
    expect(readdirSync(".oracle")).toEqual([]);
    expect(() => finish()).toThrow(/Missing transaction witnesses/);
    const receipts = ["paths", "historical", "focused"].map(kind => ".oracle/demo."+kind+".json");
    for (const file of receipts) writeFileSync(file, file);
    finish(selection);
    for (const file of receipts) expect(readFileSync(file, "utf8")).toBe(file);
}));

test("catalog write dependencies give action checks without live read evidence", () => fixture(output => {
    writeFileSync(".oracle/demo.paths.json", JSON.stringify({
        dependencies:{Add:{reads:[["items","read_items"]]}},
        paths:[{action:"Add", tests:["addItem"]}],
        probes:[{test:"directory",property:"read_staff.name",page:"#staff",routes:[]}],
    }));
    expect(() => focus("demo", "read_items")).not.toThrow();
    expect(output()).toContain("Add → items → read_items");
    expect(output()).toContain("./kit test demo Add · addItem");
    expect(output()).toContain("No observed live change");
    expect(() => selectChecks("demo", [], "read_items")).toThrow(/live probe/);
    expect(selectChecks("demo", [], "read_staff").tests).toEqual(["directory"]);
    expect(() => focus("demo", "read_typo")).toThrow(/No read dependency/);
}));

test("property names select the same checks as full paths, never an arbitrary match", () => fixture(() => {
    const graph = {
        stamp:"old", bindings:{Revise:"EditDraft"}, paths:[{action:"Revise",path:[],tests:["edit"]}],
        traces:[{action:"Revise",input:"/input/discount/percent",observed:["/total"],views:[]}],
        journeys:[{property:"Invoice.total",test:"issue",sample:"one",frames:[],write:["sale"],join:{at:0,from:[]}}],
    };
    writeFileSync(".oracle/demo.paths.json", JSON.stringify(graph));
    expect(focus("demo","discount")).toEqual(focus("demo","Revise.input.discount.percent"));
    expect(focus("demo","invoice.total").tests).toEqual(["issue"]);
    graph.traces.push({...graph.traces[0],input:"/input/discount/reason"});
    writeFileSync(".oracle/demo.paths.json", JSON.stringify(graph));
    expect(() => focus("demo","discount")).toThrow(/Revise.input.discount.percent.*Revise.input.discount.reason/);
    expect(() => focus("demo","Revise.input.day")).toThrow(/No property trace.*EditDraft/);
}));

test("a full run needs a page observation tied to its own committed write", () => fixture(() => {
    const action = "Edit";
    const trace = {input:"/input/rate",observed:["/total"]};
    const steps = [
        {step:"Load",operation:"lock",table:"items",columns:["rate"]},
        {step:"Save",operation:"update",table:"items",columns:["total"]},
    ];
    const view = {action,input:trace.input,output:"/total",page:"Item",selector:"output",
        read:["items","rate"],write:["items","total"],request:"actual-id"};
    function run(views) {
        const evidence = record("demo",[function edit(){}]);
        try {
            const commit = {action,outcome:"committed",request:"actual-id",path:[["Load","hit"],["Save","hit"]]};
            const refused = {action,outcome:"rejected",request:"refused-id",path:[["Load","miss"]]};
            writeFileSync(evidence.file,[commit,refused].map(v=>JSON.stringify(v)).join("\n"));
            evidence.passed("edit",views);
            evidence.finish({reads:{dependencies:{}},properties:[{action,steps}]},[{action,traces:[trace]}],[]);
        } finally { evidence.close(); }
    }
    expect(()=>run([])).toThrow(/Missing page witness for Edit.input.rate/);
    expect(()=>run([{...view,request:"refused-id"}])).toThrow(/No matching commit/);
    expect(()=>run([{...view,request:undefined}])).toThrow(/Missing handoff request/);
    run([view]);
    const saved = readFileSync(".oracle/demo.paths.json","utf8");
    expect(saved).not.toContain("actual-id");
    expect(JSON.parse(saved).traces[0].views[0].output).toBe("/total");
}));
