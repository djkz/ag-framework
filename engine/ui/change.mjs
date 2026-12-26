// A ticket selects an observed output and names the behavior being changed.
// Source locations are leads. A passing walk is the evidence for that behavior.
import { join } from "node:path";
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { current, focus, property, resolve, declaredGraph, previous, resultGroups, showEffects, showTriggers } from "./paths.mjs";

const [app, mode, id] = process.argv.slice(2);
const appDir = existsSync(`examples/${app}/Cargo.toml`) ? `examples/${app}` : app;
const spec = "checks/changes/"+id+".json";
const saved = ".oracle/"+app+"-"+id+".plan.json";
const full = ".oracle/"+app+".paths.json";
const focused = ".oracle/"+app+".focused.json";
const read = file => JSON.parse(readFileSync(file,"utf8"));
const git = (...args) => execFileSync("git",args,{encoding:"utf8"}).trim();
const entries = await Bun.stdin.json();
const index = entries.filter(e=>!e.operation);
const views = index.filter(e=>e.function && e.file.includes("/view/"));
const callers = name => {
    if (!name) return [];
    const symbol = name.includes("::") ? "."+name.split("::").at(-1) : name;
    return views.filter(e=>e.mentions.includes(symbol));
};
// Resolve the registered operation, never the draft value it shares with
// other commands. Only a browser witness can identify a mounted control.
function suggestAction(action, draft) {
    const registrations = index.filter(e=>Object.hasOwn(e.actions??{},action));
    if (registrations.length!==1) return;
    const [registration] = registrations;
    const [type,line,generic] = registration.actions[action];
    const print = (label,e,name=e.name,at=e.line) => console.log(label,name,e.file+":"+at);
    print("Registration:",registration,registration.name+"::"+action,line);
    const model = index.filter(e=>/\/model[./]/.test(e.file));
    const declarations = model.filter(e=>!e.function && e.name===type);
    if (declarations.length!==1) return;
    print("Model:",declarations[0]);
    for (const method of entries.filter(e=>e.operation===type)) {
        print("Operation:",method);
    }
    if (generic && draft) {
        const values = model.filter(e=>!e.function && e.name===draft);
        if (values.length===1) print("Draft hint:",values[0]);
    } else {
        for (const m of model.filter(e=>e.function && e.mentions.includes(type)
            && (e.mentions.includes(".fields") || e.mentions.includes(".edit"))))
            print("Editor hint:",m);
    }
}
// Every view is defined once, in the app's views.sql or views/*.sql.
function viewSites(app) {
    const sites = new Map();
    const files = [];
    if (existsSync(app+"/views.sql")) files.push(app+"/views.sql");
    if (existsSync(app+"/views")) {
        for (const name of readdirSync(app+"/views").sort()) {
            if (name.endsWith(".sql")) files.push(app+"/views/"+name);
        }
    }
    for (const file of files) {
        readFileSync(file,"utf8").split("\n").forEach((line,i)=>{
            const view = /^\s*CREATE VIEW (\w+)/i.exec(line);
            if (view) sites.set(view[1], file+":"+(i+1));
        });
    }
    return sites;
}

// Text matches locate likely source sites. They do not certify a branch.
function sourceHints(report, effects, scope) {
    const files = new Set((report.sources??[]).map(s=>s.file));
    const storeDir = join(appDir, "src", "store");
    if (existsSync(storeDir)) {
        for (const f of readdirSync(storeDir).sort()) {
            if (f.endsWith(".rs") && f !== "db.rs") files.add(join(storeDir, f));
        }
    }
    for (const file of files) {
        if (!existsSync(file)) continue;
        const lines = readFileSync(file,"utf8").split("\n");
        for (const word of effects) {
            const i = lines.findIndex(line=>new RegExp("\\b"+word+"\\b").test(line));
            if (i>=0) console.log("Source hint:",word,file+":"+(i+1));
        }
        if (scope && file.endsWith(".sql")) {
            const i = lines.findIndex(line=>line.includes("'"+scope+"'") || line.includes('"'+scope+'"'));
            if (i>=0) console.log("Permission hint:",scope,file+":"+(i+1));
        }
    }
}

// Start a new action from an existing atlas group. Follow one hop through
// a declared guard or a catalog write, never through a shared test or page.
function suggestRelation(report) {
    const results = report.results ?? [];
    const groups = resultGroups(results);
    const type = i => results[i].result?.split("::").at(-1);
    const matches = groups.filter(g=>g.relation===id || "read_"+g.relation===id || g.members.some(i=>type(i)===id));
    if (matches.length>1) throw Error("Choose a relation: "+matches.map(g=>g.relation).join(", "));
    const [group] = matches;
    const relation = group?.relation ?? id.replace(/^read_/, "");
    const read = "read_"+relation;
    const members = new Set(group?.members.map(i=>results[i].action));
    const links = [];
    const joins = new Set();
    const views = new Set([read]);
    for (const [action, {guards, reads, writes}] of Object.entries(report.dependencies ?? {})) {
        const roles = [];
        if (members.has(action)) roles.push("returns");
        if (guards.includes(read) || guards.includes(relation)) roles.push("guards");
        if (writes?.includes(relation) ?? reads.some(([table])=>table===relation)) roles.push("writes");
        for (const [table, view] of reads) {
            if (table===relation) views.add(view);
            else if (view===read) joins.add(table);
        }
        if (roles.length) links.push({action, roles});
    }
    const scope = report.relations?.map(r=>r.granted).find(pair=>pair?.[0]===relation)?.[1];
    if (!links.length && !joins.size && !scope) return false;
    console.log(relation, "·", report.declared ? "compiled plan only" : (fresh?"current":"historical")+" graph", "· direct neighbors");
    console.log("Read:",read,scope ? "· "+scope+" (check write permission separately)" : "");
    if (joins.size) console.log("Other tables feeding",read,"·",[...joins].join(", "),"· ./kit impact",app,read);
    for (const {action, roles} of links) {
        const sites = new Set((report.mounts??[]).filter(m=>m.action===action).map(m=>(m.page ? m.page+" " : "")+m.file+":"+m.line));
        console.log(" ",action,"·",roles.join(", "),report.declared ? "" : "· "+([...sites].join(", ") || "no observed mount"));
    }
    const effects = showEffects(report, links.map(l=>l.action), relation);
    for (const t of report.declared??[]) if (t.table===relation)
        console.log("Declared trigger:",t.name,"→",t.function,"→",t.destination);
    const sites = viewSites(appDir);
    for (const view of views) {
        console.log("Projection:",view,sites.get(view)??"");
        for (const p of report.probes??[]) if (p.property.split(".")[0]===view)
            console.log("  Read probe:",p.property,"→",p.page,"·",p.test);
    }
    sourceHints(report, effects, scope);
    const tests = new Set(report.paths.filter(p=>links.some(l=>l.action===p.action)).flatMap(p=>p.tests));
    if (!report.declared) console.log("Direct action walks:",[...tests].join(", ") || "none");
    if (links.length) console.log("Expand an action: ./kit change",app,"suggest",members.values().next().value ?? links[0].action);
    return true;
}
const fresh = previous(app);
if(mode==="suggest"){
    const historical=".oracle/"+app+".historical.json";
    const source=existsSync(full)?full:historical;
    const savedGraph=fresh ?? (existsSync(source) ? read(source) : null);
    const additions=index.flatMap(e=>Object.keys(e.actions??{})).filter(action=>!Object.hasOwn(savedGraph?.bindings??{},action));
    if (savedGraph && additions.length && !additions.includes(id))
        console.log("Outside the saved graph:",additions.join(", "),"· inspect with ./kit change",app,"suggest",additions[0]);
    const report=savedGraph && !additions.includes(id) ? savedGraph :
        declaredGraph(JSON.parse(execFileSync("./kit",["plan",app],{encoding:"utf8",maxBuffer:16<<20})));
    if (report.declared) console.log("Using declarations only. Run ./kit test",app,"for projections, mounts and witnesses.");
    let key;
    try { key = resolve(report,id); }
    catch (error) { console.error(error.message); process.exit(1); }
    if (report.traces?.some(t=>property(t)===key) || report.probes?.some(p=>p.property===key)) {
        focus(app,key,report);
        console.log("Run ./kit test",app,key);
        process.exit(0);
    }
    const byAction = Object.hasOwn(report.bindings??{},id);
    const walks = report.journeys.filter(w=>byAction?w.frames.some(f=>f.action===id):w.property===id);
    if(!walks.length && !byAction) {
        if (suggestRelation(report)) process.exit(0);
        const names = [...new Set((report.results??[]).map(r=>r.result.split("::").at(-1)))];
        console.error("No observed journey for "+id+". For a new action, start with its existing model or read." +
            (names.length ? " Models: "+names.join(", ") : " Run ./kit test "+app+" to refresh the graph."));
        process.exit(1);
    }
    if(!walks.length && !report.declared) console.log("No journey recorded. Inspect the action with ./kit impact",app,id);
    console.log(id+" · "+(report.declared?"compiled plan only":(fresh?"current":"historical")+" walkthrough")+" · source suggestions");
    showTriggers(report,byAction?[id]:walks.flatMap(w=>w.frames.map(f=>f.action)));
    const input = action => report.bindings?.[action]?.split("::").at(-1);
    const root = id.split(".")[0];
    if (!byAction) {
        for(const action of new Set(walks.flatMap(w=>w.frames.map(f=>f.action)))){
            const sites = callers(input(action)).map(c=>c.name);
            console.log(" ", action, input(action)??"", sites.length ? "→ "+sites.join(", ") : "");
        }
    }
    // Start at the projected type as well as the command. A calculation
    // such as Catalog::propose returns a CropPlan but lives on another type.
    const tests=new Set(walks.map(w=>w.test));
    for(const file of new Set((report.sources??[]).filter(s=>tests.has(s.test)).map(s=>s.file)))
        console.log("Source exercised:",file);
    if(byAction) {
        suggestAction(id,input(id));
        const result = report.results?.find(r=>r.action===id);
        const deps = report.dependencies?.[id];
        const rows = new Set([result?.relation,...(deps?.writes??deps?.reads.map(([table])=>table)??[])]);
        for (const row of rows) if (row && report.results?.some(r=>r.relation===row))
            console.log("Related actions: ./kit change",app,"suggest",row);
        const sites = Map.groupBy((report.mounts??[]).filter(m=>m.action===id), m=>m.file+":"+m.line);
        for(const [site, witnesses] of sites) {
            const pages = new Set(witnesses.map(w=>w.page).filter(Boolean));
            const sample = [...pages, ...new Set(witnesses.map(w=>w.test))].join(", ");
            console.log(fresh?"Observed binding:":"Historical binding:",site,"·",sample);
        }
        if(!report.declared && !sites.size) console.log("No observed binding in this walk.");
    } else for(const e of index){
        if (!e.file.includes("/model/"))continue;
        if(e.name===root) console.log("Model:",e.name,e.file+":"+e.line);
        if (e.name.split("::")[0]!==root && !(e.function && e.mentions.includes(root)))continue;
        const consumers=callers(e.name).filter(c=>!e.name.includes("::") || c.mentions.includes(root)
            || index.filter(v=>v.name.endsWith("::"+e.name.split("::").at(-1))).length===1);
        if(!consumers.length)continue;
        console.log(e.name,e.file+":"+e.line);
        for(const c of consumers)console.log("  →",c.name,c.file+":"+c.line);
    }
    for(const output of new Set(walks.map(w=>w.property))) {
        const tests = new Set(walks.filter(w=>w.property===output).map(w=>w.test));
        console.log("Run ./kit test",app,output,"·",[...tests].join(", "));
    }
    process.exit(0);
}
const ticket = read(spec);
const {goal,action,output,producer,consumers} = ticket;
const need = (ok,message) => { if(!ok) throw new Error(id+" · "+message); };
need(goal && action && output && producer && consumers?.length, "Expected goal, action, output, producer and consumers");
need(ticket.sorry===undefined || (Array.isArray(ticket.sorry) && !ticket.sorry.length), "Unresolved sorry. A ticket cannot approve its own exception.");
const planning = mode==="plan";
const addedTicket=planning && git("ls-files","--others","--exclude-standard","--",spec)===spec ? spec : undefined;
const receipt = fresh ?? (planning && existsSync(full) ? read(full) : mode==="check" && existsSync(focused) && read(focused));
need(receipt && current(app,receipt,addedTicket), "Need current evidence. Run ./kit test "+app+(mode==="check"?" "+output:""));
const walks = receipt.journeys?.filter(j=>j.property===output && j.frames.some(f=>f.action===action)) ?? [];
need(walks.length, "No observed path from "+action+" to "+output);
const tests = [...new Set(walks.map(w=>w.test))];
const unique = (items,name) => {
    need(items.length===1, name+" resolves to "+items.length+" owners");
    return items[0];
};
const origin = unique(index.filter(e=>e.name===producer),producer);
const uses = callers(producer);
const matches=(entry,name)=>entry.name===name || entry.file+"#"+entry.name===name;
const targets = consumers.map(name=>{
    const view=unique(views.filter(e=>matches(e,name)),name);
    if(!uses.includes(view)) {
        need(planning,"Missing connection "+producer+" → "+name);
        console.log("  CONNECT",producer,"→",name);
    }
    return view;
});
const files = readdirSync("checks").filter(f=>f.endsWith(".mjs")).map(f=>"checks/"+f);
const checks = tests.map(name=>unique(files.filter(f=>readFileSync(f,"utf8").includes("function "+name+"(")),name));
for (const helper of ticket.helpers??[]) {
    const owner = unique(files.filter(f=>readFileSync(f,"utf8").includes("function "+helper+"(")),helper);
    need(checks.some(file=>readFileSync(file,"utf8").includes('"./'+owner.slice(7)+'"')), "No check imports "+helper);
    checks.push(owner);
}
const nearby = views.filter(e=>!targets.includes(e) && targets.some(t=>
    (e.mentions.includes(t.name) && views.filter(v=>v.name===t.name).length===1) ||
    (t.mentions.includes(e.name) && views.filter(v=>v.name===e.name).length===1)));
const via = (ticket.via??[]).map(name=>unique(nearby.filter(e=>matches(e,name)),name));
const owners = [origin,...targets,...via];
const expected = [...new Set([spec,...owners.map(o=>o.file),...checks])].sort();
console.log(goal);
console.log(action+" → "+output+" · "+tests.join(", ")+(planning?" · baseline":""));
for(const e of owners) console.log("  EDIT",e.file+":"+e.line,e.name);
for(const file of checks) console.log("  TEST",file);
for(const e of new Set([...uses,...nearby].filter(e=>!owners.includes(e)))) console.log("  REVIEW",e.file+":"+e.line,e.name);
const readers=[...new Set([...uses,...targets].map(e=>e.file+"#"+e.name))].sort();
const pending = [...git("diff","--name-only","HEAD","--").split("\n"),
    ...git("ls-files","--others","--exclude-standard").split("\n")].filter(Boolean);
if(planning){
    need(pending.every(f=>f===spec),"Start with a clean baseline except for "+spec);
    need(!existsSync(saved) || read(saved).base===git("rev-parse","HEAD"),"Existing plan belongs to a prior change. Use a new ticket.");
    const base=git("rev-parse","HEAD");
    writeFileSync(saved, JSON.stringify({base,ticket,expected,tests,readers},null,2));
    console.log("Plan saved against",base.slice(0,8),"· verify with ./kit test",app,output);
} else {
    need(existsSync(saved),"No frozen plan in this checkout. Plan before editing.");
    const plan=read(saved);
    if(mode==="check" && plan.readers) need(JSON.stringify(plan.readers)===JSON.stringify(readers),
        "Direct consumers changed beyond the ticket. Review "+readers.join(", "));
    need(JSON.stringify(ticket)===JSON.stringify(plan.ticket),"Ticket changed. Review and replan.");
    need(JSON.stringify(plan.expected)===JSON.stringify(expected),"Owner set changed. Review and replan.");
    for(const test of plan.tests) need(tests.includes(test) && receipt.witnesses?.some(w=>w.test===test && w.id===id && w.count>0),
        "Missing assertions in "+test+" for "+id);
    need(git("merge-base",plan.base,"HEAD")===plan.base,"Plan belongs to another branch");
    // Compare the ticket's own change. Later tickets must retain the same
    // behavior on the current full run, without inheriting earlier edit sets.
    const landed = git("rev-list","--first-parent","--reverse",plan.base+"..HEAD","--",spec).split("\n")[0];
    if(mode==="release") need(landed && !pending.length,"Release needs a committed ticket and a clean tree");
    const changed=[...new Set([
        ...git("diff","--name-only",plan.base,landed||"HEAD","--").split("\n"),
        ...pending
    ].filter(Boolean))];
    const extra=changed.filter(f=>!expected.includes(f));
    console.log("Touched",changed.length,"· predicted",changed.filter(f=>expected.includes(f)).length);
    need(!extra.length,"Unexpected edits. Review: "+extra.join(", "));
    if(mode==="release") need(fresh && fresh.required.every(r=>r.tests.length),"Missing full-suite outcomes");
    console.log(mode==="release"?"Full suite checked":"Walk checked","·",id);
    if(mode==="check") console.log("Independent review · docs/SWARM.md#review-each-cycle · base",plan.base,"·",goal);
}
