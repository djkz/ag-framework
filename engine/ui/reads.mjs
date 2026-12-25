// One controlled change to a scoped replica, observed on a mounted page.
// Store the property and page only. Never write replica values into receipts.
import { isDeepStrictEqual as equal } from "node:util";

function rows(items) {
	if (!Array.isArray(items)) throw Error("Expected a replicated list");
	const index = new Map(items.map((row) => [row.id, row]));
	if (index.size !== items.length || index.has(undefined) || index.has(null))
		throw Error("Expected distinct row identities");
	return index;
}

export function changedRead(before, after) {
	const changes = [];
	for (const key of new Set([...Object.keys(before), ...Object.keys(after)])) {
		if (equal(before[key], after[key])) continue;
		const left = rows(before[key]),
			right = rows(after[key]);
		for (const id of new Set([...left.keys(), ...right.keys()])) {
			const a = left.get(id),
				b = right.get(id);
			if (!a || !b) changes.push([key, null]);
			else
				for (const field of new Set([...Object.keys(a), ...Object.keys(b)]))
					if (!equal(a[field], b[field])) changes.push([key, field]);
		}
	}
	if (changes.length !== 1)
		throw Error("Expected one isolated read change, got " + changes.length);
	const [key, field] = changes[0];
	return "read_" + key + (field ? "." + field : "");
}

export function readRoutes(property, catalog) {
	const [root, field] = property.split(".");
	const columns = catalog.bindings[root];
	const routes = catalog.routes.filter((r) => r.root === root);
	if (
		!columns?.some((c) => c.name === (field ?? "id")) ||
		!routes.length ||
		routes.some((r) => !r.wake)
	)
		throw Error("No catalog binding and live route for " + property);
	return routes.map(({ source, wake }) => ({ source, wake }));
}

export function requireReads(expected, observed) {
	const remaining = [...observed];
	for (const old of expected) {
		const at = remaining.findIndex(
			(p) =>
				p.test === old.test &&
				p.page === old.page &&
				p.property === old.property,
		);
		if (at < 0)
			throw Error("Missing live read " + old.property + " → " + old.page);
		remaining.splice(at, 1);
	}
}
