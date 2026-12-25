// The host survives a trapped WASM instance. Only closed interaction names
// cross this boundary. Never collect DOM text, URLs, event data or exceptions.
const key = "c1:crash";
const events = [];
let failed = false;
let page;
let dialog;
function record(event) {
	if (failed) return;
	if (events.length === 10) events.shift();
	events.push(event);
}
window.kitRecord = (event, detail, from, signal, to) => {
	if (event === "Delivery")
		record({ Delivery: { action: detail, from, signal, to } });
	else if (event === "Page") {
		if (page !== detail) record({ Page: detail });
		page = detail;
	} else record(event);
};
addEventListener(
	"click",
	(e) => {
		if (e.target.closest?.("button,[role=button]")) record("Button");
		else if (e.target.closest?.("a")) record("Link");
	},
	true,
);
// One entry per edit, never one per keystroke.
let editing;
addEventListener(
	"input",
	(e) => {
		if (editing !== e.target) record("Edit");
		editing = e.target;
	},
	true,
);
addEventListener(
	"focusout",
	() => {
		editing = undefined;
	},
	true,
);
addEventListener("submit", () => record("Submit"), true);

function forget() {
	dialog?.remove();
	dialog = undefined;
	events.length = 0;
	page = editing = undefined;
	try {
		sessionStorage.removeItem(key);
	} catch {}
}
addEventListener("kit:revoked", forget);
document.querySelector("#kit-logout")?.addEventListener("submit", forget);

function fault(kind, site = null) {
	if (failed) return; // Preserve the panic before the secondary trap.
	failed = true;
	const crash = { version: 1, kind, site, page, events };
	const report = JSON.stringify({ crash });
	try {
		sessionStorage.setItem(key, report);
	} catch {}
	dialog = document.createElement("dialog");
	dialog.setAttribute("aria-label", "Application error");
	const restart = document.createElement("button");
	restart.textContent = "Reload";
	restart.onclick = () => location.reload();
	const download = document.createElement("a");
	download.download = "crash.json";
	download.href =
		"data:application/json;charset=utf-8," + encodeURIComponent(report);
	download.textContent = "Download trace";
	const message = document.createElement("p");
	message.textContent =
		"Something went wrong. Reloading may discard unsaved edits.";
	dialog.append(message, restart, " ", download);
	document.body.append(dialog);
	dialog.showModal();
}
window.kitPanic = (site) => fault("Panic", site);
addEventListener("error", (e) => {
	if (e instanceof ErrorEvent && e.target === window && !cancelled(e.error))
		fault("Exception");
});
function cancelled(error) {
	return error instanceof DOMException && error.name === "AbortError";
}
addEventListener("unhandledrejection", (e) => {
	if (!cancelled(e.reason)) fault("Rejection");
});
