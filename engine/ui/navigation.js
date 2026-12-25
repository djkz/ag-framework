// History owns the position of each index entry. The renderer owns its DOM.
history.scrollRestoration = "manual";
let current = location.href;
let state = history.state;
let transition;
let generation = 0;

function identify(container) {
	if (!container) return;
	for (const el of container.querySelectorAll("[data-part]")) {
		el.style.viewTransitionName = "shared-" + el.dataset.part;
	}
}

function leave() {
	return dispatchEvent(new Event("kit:before-leave", { cancelable: true })) &&
		dispatchEvent(new Event("kit:leave", { cancelable: true }));
}

// History records where a push came from. The application decides whether
// that origin is still a valid destination using the current replica.
window.kitOrigin = () => history.state?.kitFrom;

window.kitReplace = (hash) => {
	if (!hash.startsWith("#") || location.hash === hash || !leave()) return;
	history.replaceState(history.state, "", hash);
	render(false);
};

const backButton = 'button[data-back^="#"]';
const destination = (link) => link.hash || link.dataset.back;
function matchesOrigin(link, from) {
	return from === destination(link) || (from === "" && link.hasAttribute("data-default"));
}

addEventListener("click", (event) => {
	if (event.defaultPrevented || event.button !== 0 || event.metaKey ||
		event.ctrlKey || event.shiftKey || event.altKey) return;
	const link = event.target.closest('a[href^="#"],'+backButton);
	if (!link || link.target || link.hasAttribute("download")) return;
	if (link.hasAttribute("data-replace")) {
		event.preventDefault();
		return window.kitReplace(link.hash);
	} else if (link.hasAttribute("data-back")) {
		event.preventDefault();
		if (matchesOrigin(link, window.kitOrigin())) {
			return history.back();
		}
		// Deep link or invalidated origin. Use the resolved fallback.
		if (!leave()) return;
		history.replaceState(null, "", destination(link));
	} else if (link.closest("[data-identity]")?.dataset.identity === link.hash) {
		event.preventDefault();
		if (current === link.href || !leave()) return;
		history.replaceState({ ...history.state, kitY: scrollY }, "");
		history.pushState({ kitFrom: location.hash }, "", link.href);
	} else return;
	render(false);
});

function traverse(event) {
	if (current === location.href) return;
	if (!leave()) {
		// Restore the guarded detail without re-rendering its draft.
		history.pushState(state, "", current);
		return;
	}
	// A swipe already moved the cursor. If it is returning along our push,
	// honor the same live destination as the arrow, even after revocation.
	// Leave unrelated traversals, manual hashes and in-place edits alone.
	if (event.type === "popstate" && state?.kitFrom === location.hash) {
		const link = document.querySelector('a[data-back][href^="#"],'+backButton);
		if (link && !matchesOrigin(link, location.hash)) {
			history.replaceState(null, "", destination(link));
		}
	}
	render(event.hasUAVisualTransition);
}
addEventListener("popstate", traverse);
// Keep ordinary fragment links working. A POP already handled above is a no-op.
addEventListener("hashchange", traverse);

function render(native) {
	current = location.href;
	state = history.state;
	const turn = ++generation;
	transition?.skipTransition();
	// A detail can also contain links to child records. Prefer the
	// destination link when drilling in, the current header when returning.
	const entering = document.querySelector('[data-identity="' + CSS.escape(location.hash) + '"]');
	const header = entering ? null : document.querySelector("[data-current]");
	const key = header?.dataset.current || location.hash;
	const row = () =>
		document.querySelector('[data-identity="' + CSS.escape(key) + '"]');
	const source = header || entering;
	const animate = !native && source && document.startViewTransition &&
		!matchMedia("(prefers-reduced-motion: reduce)").matches;

	async function swap() {
		if (turn !== generation) return;
		dispatchEvent(new Event("kit:route"));
		// Flush the reactive render without yielding a paint at the old offset.
		await Promise.resolve();
		if (turn !== generation || !source) return;
		const destination = header ? row() : document.querySelector("[data-current]");
		window.scrollTo({ top: state?.kitY ?? 0, behavior: "instant" });
		destination?.querySelector(header ? "a" : "h1")?.focus({ preventScroll: true });
		if (animate) identify(destination);
	}
	if (!animate) return void swap();
	identify(source);
	transition = document.startViewTransition(swap);
	transition.ready.catch((error) => {
		if (error.name !== "AbortError") console.warn(error);
	});
	transition.finished.finally(() => {
		if (turn !== generation) return;
		transition = undefined;
		for (const el of document.querySelectorAll("[data-part]")) {
			el.style.removeProperty("view-transition-name");
		}
	});
}

// A live change replaces the page's inputs. Whoever is typing keeps their place.
const place = el => [
	el.tagName, el.type, el.closest("[data-item]")?.dataset.item,
	el.name || el.getAttribute("aria-label") || el.labels?.[0]?.textContent || el.id,
].join("|");
addEventListener("kit:redraw", () => {
	const el = document.activeElement;
	if (!el?.matches("input,textarea,select")) return;
	const at = place(el), selector = el.tagName.toLowerCase();
	const nth = [...document.querySelectorAll(selector)].filter(e => place(e) === at).indexOf(el);
	const text = /^(text|search|tel|url|password|textarea)$/.test(el.type);
	const marks = text && [el.selectionStart, el.selectionEnd, el.selectionDirection];
	let next;
	const restore = () => {
		const active = document.activeElement;
		if (el.isConnected || active && active !== document.body && active !== next) return;
		if (!next?.isConnected) next = [...document.querySelectorAll(selector)].filter(e => place(e) === at)[nth];
		if (!next || next.disabled) return;
		next.focus({preventScroll: true});
		// Writing the value moves the cursor to the end, so this runs again after it.
		if (marks && next.value === el.value) next.setSelectionRange(...marks);
	};
	queueMicrotask(restore);
	requestAnimationFrame(restore);
});
