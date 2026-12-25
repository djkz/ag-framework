import type { MountedForm } from "./client";

// Read Leptos' native rendering. This is a semantic record, not an accessibility tree.
function decode(value: string) {
	return value.replace(
		/&(amp|lt|gt|quot|apos|#x27|#39);/gi,
		(_, token: string) => {
			switch (token.toLowerCase()) {
				case "amp":
					return "&";
				case "lt":
					return "<";
				case "gt":
					return ">";
				case "quot":
					return '"';
				default:
					return "'";
			}
		},
	);
}
export function inspect<C>(form: MountedForm<C>) {
	if (!form.html) throw Error("No shared template for " + form.action);
	const issues: string[] = [];
	const fields: {
		name: string;
		label: string;
		type: string;
		mode: string;
		placeholder: string;
		disabled: boolean;
	}[] = [];
	const actions: {
		label: string;
		kind: string;
		disabled: boolean;
		href?: string;
	}[] = [];
	const copy: string[] = [];
	let textarea: { name: string; value: string } | undefined;
	let label = "",
		alert = "",
		formCount = 0;
	// Fieldsets disable descendants except controls in their first legend.
	const groups: {
		disabled: boolean;
		seenLegend: boolean;
		inLegend: boolean;
	}[] = [];
	const inherited = () =>
		groups.some((group) => group.disabled && !group.inLegend);
	const rendered = new HTMLRewriter()
		.on("fieldset", {
			element(e) {
				groups.push({
					disabled: e.hasAttribute("disabled"),
					seenLegend: false,
					inLegend: false,
				});
				e.onEndTag(() => {
					groups.pop();
				});
			},
		})
		.on("fieldset > legend", {
			element(e) {
				const group = groups.at(-1);
				if (!group || group.seenLegend) return;
				group.seenLegend = group.inLegend = true;
				e.onEndTag(() => {
					group.inLegend = false;
				});
			},
		})
		.on("form", {
			element() {
				formCount++;
			},
		})
		.on("form label", {
			element() {
				label = "";
			},
			text(t) {
				label += t.text;
			},
		})
		.on("form input, form select, form textarea", {
			element(e) {
				const name = e.getAttribute("data-field") ?? "";
				const disabled = e.hasAttribute("disabled") || inherited();
				const expected = form.fields.find((f) => f.name === name);
				const text = decode(e.getAttribute("aria-label") ?? label.trim());
				const value = decode(e.getAttribute("value") ?? "");
				if (!expected)
					issues.push("unexpected input " + (name || text || e.tagName));
				else {
					if (fields.some((f) => f.name === name))
						issues.push("duplicate " + name);
					if (disabled && form.phase !== "blocked")
						issues.push("disabled " + name);
					if (text !== expected.label) issues.push("wrong label " + name);
					if (e.tagName === "textarea") {
						textarea = { name, value: "" };
						e.onEndTag(() => {
							if (decode(textarea?.value ?? "") !== form.values[name])
								issues.push("wrong value " + name);
							textarea = undefined;
						});
					} else if (value !== form.values[name])
						issues.push("wrong value " + name);
				}
				fields.push({
					name,
					label: text,
					type: e.getAttribute("type") ?? e.tagName,
					mode: e.getAttribute("inputmode") ?? "",
					placeholder: decode(e.getAttribute("placeholder") ?? ""),
					disabled,
				});
				label = "";
			},
		})
		.on("form textarea", {
			text(t) {
				if (textarea) textarea.value += t.text;
			},
		})
		.on("form button, form a", {
			element(e) {
				const href = e.getAttribute("href");
				actions.push({
					label: "",
					kind:
						e.tagName === "a" ? "link" : (e.getAttribute("type") ?? "submit"),
					disabled:
						e.tagName === "button" &&
						(e.hasAttribute("disabled") || inherited()),
					...(href ? { href: decode(href) } : {}),
				});
			},
			text(t) {
				actions[actions.length - 1]!.label += decode(t.text);
			},
		})
		.on('form [role="alert"]', {
			text(t) {
				alert += t.text;
			},
		})
		.on("form", {
			text(t) {
				if (textarea) return;
				const text = decode(t.text.trim());
				if (text) copy.push(text);
			},
		})
		.transform(form.html);
	if (!rendered || formCount !== 1) issues.push("expected one form");
	for (const f of form.fields)
		if (!fields.some((item) => item.name === f.name))
			issues.push("missing " + f.name);
	const submits = actions.filter((a) => a.kind === "submit");
	if (submits.length !== 1 || submits[0]!.disabled === form.can_submit)
		issues.push("submit disagrees with Save decision");
	if (decode(alert.trim()) !== (form.hint ?? "")) issues.push("wrong refusal");
	return {
		action: form.action,
		phase: form.phase,
		fields,
		actions,
		copy,
		issues,
	};
}

/** Produce a review candidate for one stable editor. Never write the accepted file. */
export function record<C>(start: MountedForm<C>, ...edits: MountedForm<C>[]) {
	const base = inspect(start);
	if (start.phase !== "clean") throw Error("Start from a newly opened form");
	let previous = start.values;
	const steps = [start, ...edits].map((frame) => {
		if (
			frame.subject !== start.subject ||
			frame.action !== start.action ||
			JSON.stringify(frame.initial) !== JSON.stringify(start.initial)
		)
			throw Error("A walk needs one editor revision");
		const tree = inspect(frame);
		if (tree.issues.length) throw Error(tree.issues.join(", "));
		if (JSON.stringify(tree.fields) !== JSON.stringify(base.fields))
			throw Error("Record a separate case when the field set changes");
		const copy = [...tree.copy];
		for (const text of base.copy) {
			const index = copy.indexOf(text);
			if (index < 0)
				throw Error("Record a separate case when the base copy changes");
			copy.splice(index, 1);
		}
		const changes = Object.entries(frame.values).filter(
			([key, value]) => previous[key] !== value,
		);
		previous = frame.values;
		return {
			...(changes.length ? { enter: Object.fromEntries(changes) } : {}),
			phase: frame.phase,
			save: frame.can_submit,
			...(copy.length ? { copy } : {}),
		};
	});
	return {
		action: start.action,
		fields: base.fields.map((f) => [
			f.name,
			f.type,
			f.mode,
			f.placeholder,
			f.disabled,
		]),
		copy: base.copy,
		steps,
	};
}
