import {
	verifyControls,
	run,
	read,
	button,
	click,
	expect,
	request,
	send,
	assert,
} from "./lab.mjs";
await run("starter", [
	async function editorAndViewer({ open, sql }) {
		const editor = await open("Editor", "Check the packing list");
		const viewer = await open("Viewer", "Check the packing list");
		const taskId = (await read(viewer)).tasks[0].id;
		await expect(button(viewer, "Complete task")).toBeDisabled();
		await verifyControls(editor);
		await verifyControls(viewer);
		assert.equal(
			(await send(viewer, request(viewer, { Complete: taskId }))).reason,
			"ViewOnly",
		);
		await click(editor, "Complete task");
		await click(editor, "Confirm");
		await expect(button(editor, "Reopen task")).toBeEnabled();
		await verifyControls(editor);
		await expect(button(viewer, "Reopen task")).toBeDisabled({ timeout: 2500 });
		assert.equal(sql("select count(*) from receipts"), "1");
	},
	async function grantClock({ open, sql }) {
		const viewer = await open("Viewer", "Check the packing list");
		const taskId = (await read(viewer)).tasks[0].id;
		const complete = button(viewer, "Complete task");
		await expect(complete).toBeDisabled();
		sql(`insert into timed_grants(actor,target,atom,starts_at,ends_at)
			select a.id,t.id,'edit',now()+interval '1 second',now()+interval '3 seconds'
			from actors a cross join targets t where a.name='Viewer'`);
		// No more writes or page reloads at either permission boundary.
		await expect(complete).toBeEnabled({ timeout: 2500 });
		await click(viewer, "Complete task");
		await expect(button(viewer, "Confirm")).toBeEnabled();
		await expect(button(viewer, "Confirm")).toBeDisabled({ timeout: 3500 });
		assert.equal(
			(await send(viewer, request(viewer, { Complete: taskId }))).reason,
			"ViewOnly",
		);
		assert.equal(sql("select count(*) from receipts"), "0");
		sql("update sessions set expires_at=now()+interval '1 second'");
		await expect(viewer.getByRole("status")).toHaveText("No access", {
			timeout: 2500,
		});
		await expect(viewer.getByText("Check the packing list")).toHaveCount(0);
	},
]);
