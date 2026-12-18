import { execFileSync, spawnSync } from "node:child_process";
import { assert, button, click, expect, read, request, send } from "./lab.mjs";

export async function resident({ open, sql }) {
	const alice = await open("Alice");
	const reserve = async () => {
		const drill = (await read(alice)).stock.find(s => s.name === "Drill");
		const answer = await send(alice, request(alice, {Reserve: drill.id}));
		assert.equal(answer.status, "committed");
		return answer.receipt;
	};
	const first = await reserve();
	const staff = await open("Staff", "Customers");
	const nav = staff.getByRole("navigation", {name:"Views"});
	const select = async name => {
		await nav.getByRole("link",{name,exact:true}).click({timeout:2500});
		await expect(nav.getByRole("link",{name,exact:true})).toHaveAttribute("aria-current","page");
	};
	const area = name => staff.getByRole("region",{name,exact:true});
	const current = name => area(name).getByRole("button",{name:/Release Drill · Alice/});
	const root = await read(staff);
	const report = JSON.parse(execFileSync("target/debug/drill",["--oracle"],{input:JSON.stringify(root)}));
	assert.deepEqual(report.navigation,["Customers","Inventory","Equipment history","All views"]);
	const requests = [];
	const track = r => requests.push(r.method()+" "+r.url());
	staff.on("request",track);
	await select("Inventory");
	await select("Equipment history");
	await select("Customers");
	await select("All views");
	staff.off("request",track);
	assert.deepEqual(requests,[]);
	for(const name of ["Customers","Inventory","Equipment history"]){
		await expect(current(name)).toHaveCount(1);
		const offers = report.views.find(v => v.title === name).controls;
		const release = offers.find(c=>c.command.Release===first);
		assert.equal(release.target,alice.target);
		assert.equal(release.offer.presentation,"enabled");
	}
	await current("Equipment history").click();
	await click(staff,"Cancel");
	assert.equal(sql("select count(*) from receipts"),"1");
	for(const [i, source] of ["Equipment history","Inventory","Customers"].entries()){
		if(i>0) await reserve();
		await expect(area("Customers")).toContainText("1 current");
		await current(source).click();
		await click(staff,"Confirm");
		for(const name of ["Customers","Inventory","Equipment history"]){
			await expect(current(name)).toHaveCount(0);
			await expect(area(name)).toContainText("Released");
		}
		await expect(area("Customers")).toContainText("0 current · "+(i+1)+" past");
		await expect(area("Inventory")).toContainText("1 available");
		await expect(button(alice,"Reserve Drill")).toBeEnabled();
	}
	assert.equal(sql("select count(*) from receipts"),"6");
	const broken = structuredClone(root);
	broken.workspaces.find(w=>w.target===alice.target).model.reservations=[];
	const probe = spawnSync("target/debug/drill",["--oracle"],{input:JSON.stringify(broken), encoding:"utf8"});
	assert.notEqual(probe.status,0);
	assert.match(probe.stderr,/incomplete/i);
	await reserve();
	await expect(current("Customers")).toHaveCount(1);
	await current("Inventory").click();
	// An incomplete queue must never become a claim of zero current bookings.
	sql("alter view read_reservations rename to complete_history; create view read_reservations as select * from complete_history where not active; update targets set title=title");
	await expect(staff.getByRole("status")).toContainText("Incomplete");
	await expect(button(staff,"Confirm")).toHaveCount(0);
	await expect(staff.getByRole("main")).not.toContainText("Alice");
	sql("create or replace view read_reservations as select * from complete_history; update targets set title=title");
	await expect(current("Customers")).toHaveCount(1);
	await expect(button(staff,"Confirm")).toHaveCount(0);
	sql("delete from access where actor=(select id from actors where name='Staff') and target=(select id from targets where title='Downtown')");
	await expect(area("Customers")).not.toContainText("Alice");
	await expect(area("Equipment history")).not.toContainText("Downtown");
	await expect(area("Inventory")).not.toContainText("Downtown");
}
