// A test owns its observations only after the assertions and page checks pass.
import { readRoutes, requireReads } from "./reads.mjs";
import { createHash } from "node:crypto";
import { mkdirSync, readFileSync, readdirSync, renameSync, writeFileSync, unlinkSync, existsSync } from "node:fs";

function stamp(app, addedTicket) {
    const hash = createHash("sha256");
    function add(file) {
        hash.update(file+"\0").update(readFileSync(file)).update("\0");
    }
    for (const dir of ["engine", app, "checks"]) {
        for (const entry of readdirSync(dir,{recursive:true,withFileTypes:true})
            .filter(e => e.isFile()).map(e=>e.parentPath+"/"+e.name).sort()) if(entry!==addedTicket) add(entry);
    }
    for(const file of ["Cargo.toml","Cargo.lock","kit","package.json","bun.lock"]) add(file);
    return hash.digest("hex");
}

// A browser walk may execute source outside the application tree (e.g. an importer).
const digest = text => createHash("sha256").update(text).digest("hex");
const changed = sources => sources.some(s=>!existsSync(s.file)||digest(readFileSync(s.file))!==s.digest);
export const current = (app, report, addedTicket) => !report.required?.some(o=>!o.tests.length) && report.stamp===stamp(app, addedTicket) && !changed(report.sources??[]);
const output = app => `.oracle/${app}.paths.json`;
export function previous(app) {
    if (!existsSync(output(app))) return null;
    const report=JSON.parse(readFileSync(output(app),"utf8"));
    return current(app,report) ? report : null;
}

// These are branch witnesses. A taken branch alone cannot certify its business semantics.
export function obligations(actions, observed) {
    return actions.flatMap(({action,steps,conditional}) => steps.flatMap(s => {
        const cases = s.operation === "exists" ? ["yes","no"] :
            s.operation === "lock" || conditional ? ["hit","miss"] : ["hit"];
        return cases.map(edge => {
            const tests = observed.filter(r=> r.action===action &&
                r.path.some(([k,v])=>k===s.step && v===edge) &&
                // Two missing rows cannot establish which one caused the refusal.
                (edge !== "miss" || r.path.filter(([,v])=>v==="miss").length === 1) &&
                (s.operation==="exists" ? ["committed","rejected"].includes(r.outcome)
                    : r.outcome===(edge==="miss" ? "rejected" : "committed")))
                .flatMap(r=>r.tests);
            return {action, step:s.step, edge, tests:[...new Set(tests)]};
        });
    }));
}

// One input perturbation can change several outputs. A browser comparison
// covers only its named output, even when all outputs share a Rust type.
// A JSONB column proves only the envelope. Require the concrete Rust document
// schema for both paths and the same calculation result and consumer as the probe.
export function documentPath(trace, view, steps, catalog) {
    const [table, column, ...path] = view.write;
    if (!path.length) return;
    const invalid = () => {throw new Error("Disconnected document path "+view.write.join(".")+" in "+view.action)};
    const field = catalog.bindings?.[table]?.find(c => c.name===column);
    const names = new Set(steps.filter(s => s.table===table && ["update","insert"].includes(s.operation) &&
        s.columns.includes(column)).flatMap(s => s.parameters.filter(p=>p.name===column).map(p=>p.rust)));
    const [name] = names;
    const schema = catalog.documents?.[name];
    if (field?.sql!=="jsonb" || names.size!==1 || !schema) invalid();
    function follow(keys) {
        let node=schema;
        const refs=[];
        for(const key of keys) {
            node=node.properties?.[key] ?? (/^\d+$/.test(key) ? node.items : undefined);
            if(node?.anyOf) {
                const choices=node.anyOf.filter(c=>c.type!=="null");
                if(choices.length!==1) invalid();
                node=choices[0];
            }
            const ref=node?.$ref?.split("#/$defs/")[1];
            refs.push(ref);
            if(ref) node=schema.$defs[ref];
            if(!node) invalid();
        }
        return refs;
    }
    const [source,from,...read]=view.read;
    if(source!==table || from!==column) invalid();
    follow(read);
    const refs=follow(path);
    const output=trace.observed.includes(view.output) && view.output.slice(1).split("/");
    const prefix=path.length-output.length;
    if(!output || prefix<1 || refs[prefix-1]!==trace.output_schema ||
        refs.at(-1)!==trace.consumer_schema || output.some((key,i)=>key!==path[prefix+i])) invalid();
    return name;
}

function commitIndex(commits, request, fail) {
    if (typeof request!=="string" || !request.trim()) fail("Missing handoff request");
    const matches = commit => commit?.request===request;
    const at = commits.findIndex(matches);
    if (at<0) fail("No matching commit for handoff");
    if (at!==commits.findLastIndex(matches)) fail("Ambiguous handoff request");
    return at;
}

export function lifecycles(contracts, actions, observations, catalog) {
    const traces = contracts.flatMap(c => (c.traces ?? []).map(t => ({...t, action:c.action, views:[]})));
    for (const [{request,...view}, commits] of observations) {
        const at = commitIndex(commits,request,reason=>{
            throw Error(view.test+" · "+view.action+view.input+" · "+reason);
        });
        const commit = commits[at];
        const trace = traces.find(t => t.action===view.action && t.input===view.input && t.observed.includes(view.output));
        const db = actions.find(p => p.action===view.action);
        // A row the action stands on is read through its scoped view.
        const held = s => s.scope==="guard" ? s.table.replace(/^read_/, "") : s.table;
        const touches = (path, operations, [table,column]) => db?.steps.some(s =>
            operations.includes(s.operation) && held(s)===table && s.columns.includes(column) &&
            path.some(([step,result]) => step===s.step && result==="hit"));
        if (!trace || commit.action!==view.action || !touches(commit.path,["lock","lock_many","lock_under"],view.read)
            || !touches(commit.path,["update","insert"],view.write))
            throw new Error("Disconnected page observation in "+view.test+" for "+view.action+view.input);
        const document=documentPath(trace,view,db.steps,catalog);
        trace.views.push({...view,document});
    }
    return traces;
}

export function property(t) {
    return t.action+t.input.replaceAll("/",".");
}
function describeTrace(t) {
    console.log(" ",t.codec,"→",t.output,"·",t.consumer);
    for(const output of t.observed) {
        const consumers=t.views.filter(v=>v.output===output);
        if(!consumers.length) console.log(" ",output,"· no page witness");
        for(const v of consumers) {
            console.log(" ",v.read.join("."),"→",output,"→",v.page,v.selector,"· saved",v.write.join("."),v.document ? "("+v.document+")" : "","·",v.test);
        }
    }
}


// Validate a single walkthrough before paths from different runs are deduplicated.
// A committed SQL shape alone cannot establish data flow between two actions.
export function replayJourney(walk, commits, protocols, actions) {
    const {property, sample, protocol, frames, join} = walk;
    const fail = reason => { throw new Error(property+" · "+sample+" · "+reason); };
    const blocks = protocols.find(p=>p.name===protocol)?.blocks;
    if (blocks?.length!==1) fail("Expected one machine for "+protocol);
    const {proof:{nodes},model:{factors}} = blocks[0];
    // Each participating factor consumes its last producer. A shared
    // event joins those predecessors even if their arrival order changes.
    const owners = event => {
        const keys = factors.filter(f=>Object.hasOwn(f.rows,event)).map(f=>f.key);
        if (!keys.length) fail("Unknown event "+event);
        return keys;
    };
    const producers = new Map(), links = [];
    let prefix;
    const inputs = keys => [...new Set(keys.map(key=>producers.get(key) ?? prefix))];
    let state = 0, last = -1;
    const next = event => {
        const index = nodes[state].edges[event];
        if (!Number.isInteger(index) || !nodes[index]) fail(protocol+" refuses "+event+" in S"+state);
        return index;
    };
    const seen = new Set();
    for (const frame of frames) {
        const {at,action,event} = frame;
        const commit = commits[at];
        if (at<=last || commit?.action!==action || seen.has(action)) fail("Expected committed "+action+" at "+at);
        const steps = actions.find(a=>a.action===action)?.steps;
        const target = frame.write ?? walk.write;
        if (!steps?.some(s=>["insert","update"].includes(s.operation) && s.table===target[0] &&
            s.columns.includes(target[1]) && commit.path.some(([key,result])=>key===s.step && result==="hit")))
            fail(action+" did not write "+target.join("."));
        frame.path = commit.path;
        if (event) {
            state = next(event);
            const keys = owners(event);
            for(const from of inputs(keys)) if(from) links.push([from,action]);
            for(const key of keys) producers.set(key,action);
        } else {
            if(producers.size) fail("Missing event for "+action);
            if(prefix) links.push([prefix,action]);
            prefix = action;
        }
        frame.state = state;
        last = at;
        seen.add(action);
    }
    if (!commits[join.at] || join.at<last) fail('Missing closing commit');
    next(join.event);
    const from = inputs(owners(join.event));
    if (!frames.length || from.includes(undefined)) fail("Missing input for "+join.event);
    return {...walk,links,join:{...join,from}};
}

// A page can pass an ordinary value across a transaction without advancing a
// protocol. Check the observed identities and the actual committed write. This
// is evidence for one sample, never a claim about all states of a machine.
export function handoff(walk, commits, actions) {
    const {property,sample,test,write,transfer} = walk;
    const {action,request,field,page,detail,source,sent,saved,destination} = transfer;
    const fail = reason => { throw Error(property+" · "+sample+" · "+reason); };
    if (!field || !page || !destination || !property || !sample) fail("Incomplete handoff");
    const at = commitIndex(commits,request,fail);
    if(!source?.id || !(typeof source.value==="string" && source.value.trim() || Number.isFinite(source.value))) fail("Missing source");
    for (const [where,row] of [["command",sent],["saved",saved]]) {
        if (row?.id!==source.id || row.value!==source.value)
            fail(where+" differs from "+page+" for "+field);
    }
    const commit=commits[at];
    const steps=actions.find(a=>a.action===action)?.steps;
    if(commit?.action!==action || !steps?.some(s=>["insert","update"].includes(s.operation)
        && s.table===write[0] && s.columns.includes(write[1])
        && commit.path.some(([key,result])=>key===s.step && result==="hit")))
        fail("No matching commit at "+at+" for "+action+" → "+write.join("."));
    const value=String(source.value);
    return {property,sample,test,write,protocol:null,links:[],
        frames:[{at,action,page,field,detail,value,path:commit.path}],
        join:{at,event:property,label:value,detail:destination,from:[action]}};
}

// This is the union of declared inputs for planning. Only a witnessed
// transaction path says which alternatives a specific request used.
export function actionDependencies(action, catalog) {
    const guards = new Set();
    const writes = new Set();
    for (const s of action.steps) {
        if (["lock", "lock_many", "lock_under", "exists"].includes(s.operation)) guards.add(s.table);
        if (s.locked_parent) guards.add(s.locked_parent[0]);
        if (s.requires) guards.add(s.requires[0]);
        if (["insert", "update"].includes(s.operation)) writes.add(s.table);
    }
    const reads = [...writes].flatMap(table => (catalog.reads.dependencies[table] ?? []).map(view => [table, view]));
    return {guards: [...guards], writes: [...writes], reads, inputs: action.inputs};
}

// What a change to one action can disturb. An action waits for whoever holds
// the same row or name, and anything it reads without holding can move under it.
export function review(action, catalog) {
    const all = catalog.properties.filter(a => a.holds);
    const {rows, names, writes, updates} = action.holds;
    const later = action.holds.later ?? [];
    const named = h => [...h.names, ...(h.later ?? []).map(([, , name]) => name)];
    const others = meets => all.filter(o => o.action !== action.action && meets(o.holds)).map(o => o.action);
    // Two that only decide from a row share it. They wait when either changes it.
    const meets = [
        ...named(action.holds).map(on => [on, others(h => named(h).includes(on))]),
        ...rows.map(on => [on, others(h => h.rows.includes(on) && (updates.includes(on) || h.updates.includes(on)))]),
    ];
    // The same question an open page asks: does this list read what was written?
    // A new parent has no rows yet, so it changes no list of its children.
    const reaches = (table, route) => action.steps.some(s => s.table === table &&
        (s.operation === "insert" ? route.follow !== "parent"
            : s.operation === "update" && s.columns.some(c => route.columns?.includes(c))));
    const changes = writes.flatMap(table => (catalog.routes ?? [])
        .filter(r => r.source === table && r.root.startsWith("read_") && catalog.reads.changes?.[table]?.[r.root.slice(5)] && reaches(table, r))
        .map(r => [table, r.root.slice(5), r.follow]));
    // Only an update can move a row someone has read. A new row cannot.
    const written = new Set(all.flatMap(o => o.holds.updates));
    const views = new Set(action.steps.filter(s => ["lock", "lock_many", "lock_under"].includes(s.operation)).map(s => s.table));
    const unheld = [...new Set((catalog.routes ?? []).filter(r => views.has(r.root) && written.has(r.source) &&
        !rows.includes(r.source)).map(r => r.source))];
    return {rows, updates, names, later, meets, changes, unheld};
}

// The compiled plan knows statements. Only a catalog inspection can add
// downstream views and verified trigger links. Neither proves a page ran.
export function planningGraph(contracts, catalog) {
    const bindings={}, receiptChecks={}, triggers={}, dependencies={};
    const results=contracts.map(({action,relation,result})=>({action,relation,result}));
    for (const c of contracts) {
        bindings[c.action]=c.draft?.value ?? c.input;
        if (c.receipt_check) receiptChecks[c.action]={relation:c.relation,receipt:c.receipt,...c.receipt_check};
    }
    for (const a of catalog.properties) {
        dependencies[a.action]=actionDependencies(a,catalog);
        if (a.holds) dependencies[a.action].review=review(a,catalog);
        if (a.triggers) triggers[a.action]=a.triggers;
    }
    return {results,relations:catalog.reads.relations,bindings,receiptChecks,triggers,dependencies};
}

export function declaredGraph(plan) {
    const graph=planningGraph(plan.contracts, {
        properties:plan.contracts.map(c=>({action:c.action, steps:c.statements, holds:c.holds})),
        reads:{relations:plan.relations, dependencies:{}},
    });
    return {...graph, declared:plan.triggers, journeys:[], paths:[]};
}

// Group by the resident result relation. Members point into the original contracts.
// Retain actual step sequences separately from the catalog of possible statements.
export function resultGroups(contracts) {
    const byRelation = new Map();
    const seen = new Set();
    for (const [i, c] of contracts.entries()) {
      if (!c.relation || !c.action || seen.has(c.action)) throw new Error("Invalid action contract " + c.action);
      seen.add(c.action);
      if (!byRelation.has(c.relation)) byRelation.set(c.relation, []);
      byRelation.get(c.relation).push(i);
    }
    return Array.from(byRelation, ([relation, members]) => ({ relation, members }));
}

export function record(app, tests, selection) {
    mkdirSync(".oracle",{recursive:true});
    const start = stamp(app);
    // Invalidate release evidence while preserving last-run leads for planning.
    if (!selection && existsSync(output(app))) {
        const last=JSON.parse(readFileSync(output(app),"utf8"));
        if(last.required?.some(o=>!o.tests.length)) unlinkSync(output(app));
        else renameSync(output(app),".oracle/"+app+".historical.json");
    }
    const file = `.oracle/${crypto.randomUUID()}.jsonl`;
    writeFileSync(file,"",{flag:"wx",mode:0o600});
    const routes = new Map();
    const observations = [];
    const mounts = [];
    const walks = [];
    const sources = [];
    const checks = tests.map(t=>t.name);
    const witnesses = [];
    const probes = [];
    const focused = `.oracle/${app}.focused.json`;
    if (!selection?.walk && existsSync(focused)) unlinkSync(focused);
    let offset = 0;
    return {
        file,
        close(){if(existsSync(file)) unlinkSync(file)},
        source(test,file) {
            const text=readFileSync(file,"utf8");
            sources.push({test,file,digest:digest(text)});
            return text;
        },
        passed(test, views = [], bindings = []) {
            for (const binding of bindings) {
                const {action,file,line,page}=JSON.parse(binding);
                if (!/^[a-zA-Z_]\w*$/.test(action) || !/^(?:[\w-]+\/)+[\w-]+\.rs$/.test(file)
                    || (page!==undefined && !/^[a-zA-Z_]\w*$/.test(page))
                    || !existsSync(file) || !Number.isSafeInteger(line) || line < 1)
                    throw new Error("Invalid editor mount in "+test);
                mounts.push({action,file,line,test,page});
            }
            const commits = [];
            const lines=readFileSync(file,"utf8");
            for (const line of lines.slice(offset).trim().split("\n").filter(Boolean)) {
                // Request IDs only correlate observations within this test.
                const {request,...route}=JSON.parse(line);
                if (route.outcome==="committed" && route.path.length) commits.push({...route,request});
                const key=JSON.stringify(route);
                if (!routes.has(key)) routes.set(key,{...route,tests:[]});
                const names = routes.get(key).tests;
                if (!names.includes(test)) names.push(test);
            }
            offset=lines.length;
            for (const view of views) {
                if (view.witness) witnesses.push({test,id:view.witness,count:view.count});
                else if (view.probe) probes.push({test, ...view.probe});
                else if (view.frames || view.transfer) walks.push([{...view,test}, commits]);
                else observations.push([{...view,test},commits]);
            }
        },
        finish(catalog, contracts, protocols) {
            const actions=catalog.properties;
            if(stamp(app)!==start || changed(sources)) throw new Error("Sources changed during the walk. Rerun the suite.");
            const paths=[...routes.values()];
            const traces=lifecycles(contracts,actions,observations,catalog);
            // Partial runs may legitimately omit the page. A full run owns every declared input trace.
            if (!selection) for (const t of traces) {
                if (!t.views.length) throw Error("Missing page witness for "+property(t));
            }
            const journeys=walks.map(([w,commits])=>w.transfer ? handoff(w,commits,actions) : replayJourney(w,commits,protocols,actions));
            const names=new Set();
            for (const w of journeys) {
                const key=JSON.stringify([w.property,w.sample]);
                if(names.has(key)) throw new Error("Duplicate walkthrough sample "+key);
                names.add(key);
            }
            for (const p of probes) p.routes = readRoutes(p.property, catalog);
            if (selection?.walk) {
                console.log("Single walkthrough only. No receipt published.");
                return;
            }
            if (selection?.probes) requireReads(selection.probes, probes);
            if(selection?.journeys) {
                for(const old of selection.journeys) if(!journeys.some(w=>w.test===old.test &&
                    w.property===old.property && w.sample===old.sample)) throw new Error("Missing trace for "+old.sample);
            }
            if(selection?.property) {
                const observed=traces.find(t=>property(t)===selection.property);
                if(!observed || selection.views.some(old=>!observed.views.some(v=>v.output===old.output && v.test===old.test)))
                    throw new Error("Missing page witness for "+selection.property);
            }
            if (selection) {
                const {action,step}=selection;
                if(!selection.probes && !selection.journeys && !paths.some(r=>r.action===action && (!step || r.path.some(([k])=>k===step))))
                    throw new Error("Selected checks no longer reach this path. Run ./kit test.");
                writeFileSync(file,JSON.stringify({stamp:start,checks,witnesses,journeys,probes,sources}));
                renameSync(file,focused);
                console.log("Focused run only. Full-suite receipt unchanged.");
                return;
            }
            const required=obligations(actions,paths);
            const gaps=required.filter(o=>!o.tests.length);
            const report={stamp:start, checks, witnesses, probes, paths, required, traces, journeys, sources, mounts,
                ...planningGraph(contracts,catalog)};
            console.log(`Observed ${paths.length} transaction paths · ${required.length-gaps.length}/${required.length} required step outcomes · ${probes.length} live read probes`);
            if (gaps.length) throw new Error("Missing transaction witnesses: "+gaps.map(o=>o.action+"."+o.step+" "+o.edge).join(", "));
            writeFileSync(file,JSON.stringify(report,null,2));
            renameSync(file,output(app));
        }
    };
}

// Binding evidence is separate from the sampled values in a journey.
export function showTriggers(report, actions) {
    for (const action of new Set(actions)) {
        const check = report.receiptChecks?.[action] ?? report.insertions?.[action];
        if (check) console.log("Generated receipt check:",action,"→",check.relation,
            "by",check.receipt.split("::").at(-1),"·",check.fields.join(", "),
            ["versioned","column"].includes(check.kind) ? "· at version + 1, later revisions supersede" : "· inserted row");
        const deps = report.dependencies?.[action];
        if (deps?.guards.length) {
            if (deps.inputs) console.log("Possible guards:",action,"←",deps.inputs,"←",deps.guards.join(", "));
            else console.log("Guard:",action,"←",deps.guards.join(" + "));
        }
        const look = deps?.review;
        if (look) {
            console.log("Holds:",action,"→",[...look.names,...look.rows.map(r=>look.updates.includes(r) ? r : r+" (shared)")].join(", ") || "nothing");
            for (const [table, trigger, name] of look.later) console.log("  Then takes",name,"in",trigger,"when it writes",table);
            for (const [on, others] of look.meets) if (others.length) console.log("  Takes turns on",on,"with",others.join(", "));
            if (look.unheld.length) console.log("  Reads without holding:",look.unheld.join(", "));
        }
        for (const [table, view] of deps?.reads ?? []) {
            const follow = look?.changes.find(([t,list])=>t===table && "read_"+list===view)?.[2];
            if (look?.changes.length && !follow) continue;
            console.log("Read dependency:",action,"→",table,"→",view,...(follow ? [follow==="row" ? "· that row" : "· the list again"] : []));
            for (const p of report.probes??[]) if(p.property.startsWith(view+".") && p.routes.some(r=>r.source===table))
                console.log("  Separate read probe:",p.property,"→",p.page,"·",p.test);
        }
    }
    showEffects(report, actions);
}

export function showEffects(report, actions, table) {
    const effects = new Map();
    for (const action of new Set(actions)) for (const t of report.triggers?.[action]??[]) {
        if (table && table !== t.table) continue;
        const key = t.table+"."+t.name;
        if (!effects.has(key)) effects.set(key, {trigger:t, actions:[]});
        effects.get(key).actions.push(action);
    }
    const destinations = new Set();
    for (const [key, {trigger:t, actions}] of effects) {
        console.log("SQL candidate:",actions.join(", "),"→",key,"→",t.function,"→",t.destination,t.guarded?"(conditional)":"");
        destinations.add(t.destination);
    }
    return destinations;
}

// A named walk comes from the current test registry, even on the first run.
export function selectChecks(app, checks, selector, name) {
    if (!selector) return;
    if (selector === "--walk") {
        const names = checks.map(test => test.name);
        if (!name || names.filter(n => n === name).length !== 1)
            throw Error("Choose one registered walk with ./kit test "+app+" --walk <name>: "+names.join(", "));
        return {tests:[name], walk:true};
    }
    const selection = focus(app, selector);
    if (!selection) throw Error("A focused read needs a live probe. Run the linked action checks above.");
    return selection;
}

// Only resolve names from the recorded evidence. Never guess a test from a source filename.
export function resolve(report, query) {
    const names = new Set([...Object.keys(report.bindings ?? {}), ...(report.paths ?? []).map(p=>p.action),
        ...(report.traces ?? []).map(property), ...(report.journeys ?? []).map(w=>w.property),
        ...(report.probes ?? []).map(p=>p.property)]);
    if (names.has(query) || query.startsWith("read_")) return query;
    const exact = [...names].filter(n=>n.toLowerCase()===query.toLowerCase());
    const matches = exact.length ? exact : [...names].filter(n=>n.toLowerCase().split(".").slice(1).includes(query.toLowerCase()));
    if(matches.length>1) throw Error("Choose one measured property: "+matches.join(", "));
    return matches[0] ?? query;
}

export function focus(app, selector, report) {
    if (!report && !existsSync(output(app))) throw new Error("No full run. Run ./kit test "+app+" or use ./kit test "+app+" --walk <exported function> from checks/"+app+".mjs. For declarations use ./kit oracle "+app+" --machines.");
    report ??= JSON.parse(readFileSync(output(app),"utf8"));
    if (!selector) {
        console.log(current(app,report) ? "Last full run · current sources" : "Historical only · rerun ./kit test "+app);
        const list = (label, values) => console.log(label, [...new Set(values)].join(", ") || "none");
        list("Calculated inputs:", (report.traces??[]).map(property));
        list("Walkthrough outputs:", (report.journeys??[]).map(w=>w.property));
        list("Live reads:", (report.probes??[]).map(p=>p.property));
        list("Actions:", report.paths.map(p=>p.action));
        console.log("Inspect with ./kit oracle <name>. Repeat with ./kit test", app,"<name>.");
        return;
    }
    selector = resolve(report, selector);
    const traces=report.traces??[];
    const trace=traces.find(t=>property(t)===selector);
    const stale = !current(app, report);
    if (selector.startsWith("read_")) {
        const probes = (report.probes ?? []).filter(p => p.property === selector || p.property.startsWith(selector+"."));
        const linked = Object.entries(report.dependencies ?? {}).filter(([,d]) => d.reads.some(([,view])=>view===selector));
        if (!probes.length && !linked.length)
            throw Error("No read dependency or live probe for "+selector+" in the last full run.");
        console.log(selector+(stale?" · changed sources, historical results only":" · last full run"));
        for (const [action, deps] of linked) {
            const tables = deps.reads.filter(([,view])=>view===selector).map(([table])=>table);
            const tests = new Set(report.paths.filter(p=>p.action===action).flatMap(p=>p.tests));
            console.log("Catalog dependency:", action, "→", tables.join(", "), "→", selector);
            if (tests.size) console.log("  ./kit test", app, action, "·", [...tests].join(", "));
        }
        if (!probes.length) {
            console.log("No observed live change. Use probe() in a page walkthrough to check this read.");
            return;
        }
        console.log("Observed live changes:");
        for (const p of probes)
            console.log(" ", p.routes.map(r => r.source+" ("+r.wake+")").join(", "), "→", p.property, "→", p.page, "·", p.test);
        const tests = [...new Set(probes.map(p => p.test))];
        console.log("Focused checks:", tests.join(", "));
        return {tests, probes};
    }
    const sources = (report.sources??[]).filter(s=>report.paths.some(r=>r.action===selector.split(".")[0] && r.tests.includes(s.test)));
    const walks=report.journeys??[];
    const journeys=walks.filter(w=>w.property===selector);
    if(journeys.length) {
        console.log(selector+(stale?" · changed sources, historical results only":" · observed in the last full run"));
        for(const w of journeys) {
            console.log(w.sample,"·",w.write.join("."),"·",w.protocol ?? "observed handoff");
            for(const f of w.frames) console.log(" ",f.at+1,f.action,"→",f.field,"·",f.page,"·",f.value,"·",f.detail,f.event?"→ S"+f.state:"");
            console.log(" ",w.join.from.join(" + "),"→",w.join.label,"at step",w.join.at+1,"·",w.join.detail);
        }
        showTriggers(report,journeys.flatMap(w=>w.frames.map(f=>f.action)));
        const tests=[...new Set(journeys.map(w=>w.test))];
        console.log("Focused checks:",tests.join(", "));
        return {tests,journeys};
    }
    if(trace) {
        console.log(selector+(stale?" · changed sources, historical results only":" · observed in the last full run"));
        describeTrace(trace);
        if (walks.some(w=>w.frames.some(f=>f.action===trace.action)))
            console.log("Inspect other fields and journeys separately: ./kit oracle",trace.action);
        showTriggers(report,[trace.action]);
        // An unwitnessed output can affect any action path. Keep every action check as a fallback.
        const tests=[...new Set(report.paths.filter(r=>r.action===trace.action).flatMap(r=>r.tests))];
        if(!tests.length) throw new Error("No action checks for "+trace.action);
        console.log("Action checks:",tests.join(", "));
        return {tests,action:trace.action,property:selector,views:trace.views};
    }
    const [action,step,...tail] = selector.split(".");
    const paths=report.paths.filter(r=>r.action===action && (!step || r.path.some(([k])=>k===step)));
    if (!paths.length || tail.length || step==="") {
        const observed = report.paths.filter(r => r.tests.includes(selector));
        if (observed.length) {
            const actions = [...new Set(observed.map(r => r.action))];
            throw new Error("Run ./kit test "+app+" --walk "+selector+" or focus by action with "+actions.map(a => "./kit test "+app+" "+a).join(" or ")+".");
        }
        if (tail.length && Object.hasOwn(report.bindings??{},action))
            throw Error("No property trace for "+selector+". Inspect "+report.bindings[action]+" and ./kit oracle "+action+" for action coverage only.");
        const actions = [...new Set(report.paths.map(r => r.action))].sort();
        throw new Error("No observed path for "+selector+". Choose Action or Action.Step from "+actions.join(", ")+". Run the full suite for new actions.");
    }
    const tests=[...new Set(paths.flatMap(r=>r.tests))];
    console.log(selector+(stale?" · changed sources, historical results only":" · observed in the last full run"));
    if (report.bindings?.[action]) console.log("Input:",report.bindings[action]);
    // A shared action is not evidence that every field feeds every journey.
    if (!step) for (const w of walks) for (const frame of w.frames) {
        if(frame.action===action) console.log("Walk:",w.property,"·",frame.field,"·",w.test);
    }
    showTriggers(report,[action]);
    for (const r of paths) console.log(" ",describe(r));
    for (const t of traces.filter(t=>t.action===action)) console.log("Property:",property(t));
    for (const s of sources) if(tests.includes(s.test)) console.log("Source exercised:",s.file,"·",s.test);
    console.log("Focused checks:",tests.join(", "));
    return {tests,action,step};
}

export function describe(r) {
    const steps = r.path.length ? r.path.map(([name,edge])=>name+(edge==="hit"?"":" ("+edge+")")) : ["No statement"];
    return [...steps,r.outcome].join(" → ")+" · "+r.tests.join(", ");
}

if (import.meta.main) {
    try {
        const [, , app, query] = process.argv;
        const selected = focus(app,query);
        if(selected) console.log("Run ./kit test",app,selected.property ?? selected.journeys?.[0].property ?? query);
    }
    catch (error) { console.error(error.message); process.exitCode = 1; }
}
