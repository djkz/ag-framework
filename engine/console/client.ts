import { inspect, record } from "./inspect";
/** Local C1 client. Run scripts on this side of the boundary. */
export class Refusal extends Error {
	constructor(
		readonly reason: string,
		hint: string,
	) {
		super(reason + " · " + hint);
	}
}

type SignIn = {
	port: number;
	username: string;
	password: string;
	target?: string;
};
type Snapshot<M> = { session: string; model: M };
type Offer = {
	label: string;
	refusal: string | null;
	presentation: "enabled" | "disabled" | "hidden";
	blocked: boolean;
};
type Preview = {
	hint?: string;
	offer: Offer;
	observed?: { path: string; changes: string[] }[];
};
export type MountedForm<C> = {
	subject: string;
	action: string;
	initial: C;
	command: C;
	fields: { name: string; label: string; value: string }[];
	values: Record<string, string>;
	phase: "clean" | "invalid" | "ready" | "blocked";
	hint: string | null;
	blocked: boolean;
	can_submit: boolean;
	html: string | null;
};
type Answer = { id: string; status: string; reason?: string; receipt?: string };

export async function connect<Model, Command>(
	credentials: SignIn,
	transport: (input: URL, init: RequestInit) => Promise<Response> = fetch,
) {
	const base = new URL("http://127.0.0.1:" + credentials.port);
	const login = await fetch(new URL("/login", base), {
		method: "POST",
		redirect: "manual",
		body: new URLSearchParams({
			username: credentials.username,
			password: credentials.password,
		}),
	});
	const cookie = login.headers.get("set-cookie")?.split(";")[0];
	const location = login.headers.get("location");
	if (
		login.status !== 303 ||
		!cookie ||
		!location ||
		!/^\/p\/[\w-]+\/$/.test(location)
	)
		throw new Refusal("Login", "Check local demo username and password");
	const root = new URL(location, base);
	async function request<T>(
		path: string,
		body?: object,
		prefer = "",
	): Promise<T> {
		const response = await transport(new URL(path, root), {
			redirect: "error",
			method: body ? "POST" : "GET",
			headers: { cookie: cookie!, prefer, "content-type": "application/json" },
			body: body ? JSON.stringify(body) : undefined,
			signal: AbortSignal.timeout(10000),
		});
		if (response.status === 403 || response.status === 401)
			throw new Refusal(
				"Forbidden",
				"Sign in again or check the workspace grant",
			);
		if (response.status === 409)
			throw new Refusal("Stale", "Reopen the form against current values");
		if (response.status === 422 || response.status === 400)
			throw new Refusal("Invalid input", (await response.text()).slice(0, 300));
		if (!response.ok) throw Error("HTTP " + response.status);
		return response.json() as Promise<T>;
	}
	const menu = await request<{
		targets: [string, string][];
		schema: {
			$defs?: Record<string, Record<string, unknown>>;
			oneOf?: Record<string, unknown>[];
			anyOf?: Record<string, unknown>[];
		} | null;
	}>("console");
	const expandActions = (node: Record<string, unknown> | undefined): string[] => {
		const ref = typeof node?.$ref === "string" && node.$ref.startsWith("#/$defs/")
			? menu.schema?.$defs?.[node.$ref.slice("#/$defs/".length)]
			: node;
		if (!ref) return [];
		const variants = ref.oneOf ?? ref.anyOf;
		if (Array.isArray(variants))
			return variants.flatMap((v) => expandActions(v as Record<string, unknown>));
		if (Array.isArray(ref.required)) return ref.required as string[];
		return typeof ref.const === "string" ? [ref.const] : [];
	};
	const selected = credentials.target
		? menu.targets.find(([id]) => id === credentials.target)
		: menu.targets.length === 1
			? menu.targets[0]
			: undefined;
	if (!selected) {
		await fetch(new URL("logout", root), {
			method: "POST",
			headers: { cookie },
			redirect: "manual",
		});
		throw new Refusal("Select a workspace", JSON.stringify(menu.targets));
	}
	const [target, title] = selected;
	const snapshot = () => request<Snapshot<Model>>(target + "/state");
	const { session } = await snapshot();
	type Intent = { id: string; command: Command };
	let pending: Intent | undefined;
	let sending = false;
	const plans = new Map<string, Intent>();
	async function send(intent: Intent) {
		if (sending) throw Error("Wait for the outstanding write");
		sending = true;
		pending = intent;
		try {
			const answer = await request<Answer>(
				target + "/state",
				{ session, target, intent },
				"return=minimal",
			);
			if (
				answer.id !== intent.id ||
				!["committed", "rejected", "forbidden", "conflict"].includes(
					answer.status,
				)
			)
				throw Error("Unrecognized receipt");
			pending = undefined;
			plans.delete(intent.id);
			if (answer.status !== "committed")
				throw new Refusal(
					answer.reason ?? answer.status,
					"Read current state and preview a corrected command",
				);
			return answer;
		} catch (error) {
			if (error instanceof Refusal) {
				pending = undefined;
				plans.delete(intent.id);
				throw error;
			}
			throw Error(
				"Delivery uncertain · retry() resends the same request " + intent.id,
				{ cause: error },
			);
		} finally {
			sending = false;
		}
	}
	const forms = (subject: string) =>
		request<MountedForm<Command>[]>(target + "/form", { subject });
	const app = Object.freeze({
		forms,
		inspect,
		record,
		async previewForm(form: MountedForm<Command>) {
			if (pending)
				throw new Refusal("Pending", "Resolve the outstanding write");
			const current = await app.edit(form, {});
			if (!current.can_submit)
				throw new Refusal("Save disabled", current.hint ?? current.phase);
			if (current.html !== null) {
				const { issues } = inspect(current);
				if (issues.length)
					throw new Refusal("Invalid template", issues.join(", "));
			}
			return app.preview(current.command);
		},
		async form(action: string, subject: string) {
			const matches = (await forms(subject)).filter((f) => f.action === action);
			if (matches.length !== 1)
				throw new Refusal(
					"Unavailable",
					"No unique console editor. Check app.forms(subject) for supported, permitted bindings",
				);
			return matches[0]!;
		},
		edit(form: MountedForm<Command>, patch: Record<string, string>) {
			return request<MountedForm<Command>>(target + "/form", {
				subject: form.subject,
				edit: {
					action: form.action,
					initial: form.initial,
					values: { ...form.values, ...patch },
				},
			});
		},
		title,
		target,
		schema: menu.schema,
		actions: menu.schema ? expandActions(menu.schema as Record<string, unknown>) : [],
		async read() {
			return (await snapshot()).model;
		},
		async preview(command: Command) {
			// Keep the exact normalized JSON that passed preview, independent of script mutations.
			const frozen: Command = JSON.parse(JSON.stringify(command));
			const { offer, hint } = await request<Preview>(
				target + "/preview",
				Object(frozen),
			);
			if (offer.presentation !== "enabled")
				throw new Refusal(
					offer.refusal ?? "Unavailable",
					hint ?? "Use explain(command) or read() before retrying",
				);
			const id = crypto.randomUUID();
			if (plans.size >= 64) plans.delete(plans.keys().next().value!);
			plans.set(id, { id, command: frozen });
			return { id, command: structuredClone(frozen), offer };
		},
		explain(command: Command) {
			return request<Preview>(target + "/preview", Object(command), "explain");
		},
		async commit(id: string) {
			if (pending) throw Error("Resolve the outstanding write with retry()");
			const intent = plans.get(id);
			if (!intent) throw Error("Preview required in this session");
			return send(intent);
		},
		async retry() {
			if (!pending) throw Error("No uncertain write");
			return send(pending);
		},
		outstanding() {
			return pending?.id;
		},
	});
	return {
		app,
		async logout() {
			plans.clear();
			await fetch(new URL("logout", root), {
				method: "POST",
				headers: { cookie },
				redirect: "manual",
			});
		},
	};
}
