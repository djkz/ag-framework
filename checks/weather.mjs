// Deterministic upstream. Both implementations must perform the same HTTP read.
import { assert, click, expect } from "./lab.mjs";
import { chromium } from "playwright";
const calls = [];
let bad = false,
	delay = false,
	release;
const waiting = new Promise((resolve) => {
	release = resolve;
});
const fixture = Bun.serve({
	hostname: "127.0.0.1",
	port: 0,
	async fetch(req) {
		const url = new URL(req.url);
		calls.push(url.pathname + url.search);
		const latitude = Number(url.searchParams.get("latitude"));
		const longitude = Number(url.searchParams.get("longitude"));
		if (delay && latitude === 47.61) await waiting;
		const current = {
			temperature_2m: latitude === 47.61 ? 22 : 3,
			apparent_temperature: 18,
			relative_humidity_2m: bad ? 106 : 53,
			wind_speed_10m: 7,
			weather_code: 0,
			is_day: 1,
		};
		return Response.json({ latitude, longitude, current });
	},
});
const child = Bun.spawn(["target/debug/weather"], {
	env: { ...process.env, PORT: "0", WEATHER_TEST_PORT: String(fixture.port) },
	stdout: "pipe",
	stderr: "inherit",
});
let browser;
try {
	const { value } = await child.stdout.getReader().read();
	const origin = new TextDecoder().decode(value).trim();
	browser = await chromium.launch({ args: ["--enable-unsafe-swiftshader"] });
	const page = await browser.newPage({
		viewport: { width: 390, height: 844 },
		reducedMotion: "reduce",
	});
	const errors = [];
	page.on("pageerror", (e) => errors.push(e.message));
	page.on("console", (m) => {
		if (m.text().includes("Sky shader")) errors.push(m.text());
	});
	await page.goto(origin);
	const degrees = page.locator(".temperature");
	const status = page.locator(".status");
	await expect(degrees).toHaveText("22°");
	await expect(page.locator("canvas")).toHaveClass("ready");
	const shot = async (name) => {
		if (process.env.WEATHER_SHOTS)
			await page.screenshot({
				path: process.env.WEATHER_SHOTS + "/" + name + ".jpg",
				quality: 90,
			});
	};
	await shot("initial");
	await click(page, "TypeScript");
	await expect.poll(() => calls.length).toBe(2);
	await expect(status).toHaveText("Live conditions");
	assert.equal(calls[0], calls[1]);
	assert.match(calls[0], /^\/v1\/forecast\?/);
	bad = true;
	await click(page, "Refresh live weather");
	await expect(status).toContainText("Last reading");
	await expect(degrees).toHaveText("22°");
	await click(page, "Rust");
	await expect(status).toContainText("Unavailable");
	await expect(degrees).toHaveText("–°");
	bad = false;
	delay = true;
	const late = page.waitForResponse((res) =>
		res.url().includes("city=Seattle"),
	);
	await click(page, "Refresh live weather");
	await expect.poll(() => calls.length).toBe(5);
	await page.getByLabel("City").selectOption("London");
	await expect(degrees).toHaveText("3°");
	release();
	await (await late).finished();
	await page.evaluate(
		() =>
			new Promise((resolve) =>
				requestAnimationFrame(() => requestAnimationFrame(resolve)),
			),
	);
	await expect(degrees).toHaveText("3°");
	const skyFrame = async () =>
		Bun.hash(
			await page.screenshot({
				clip: { x: 20, y: 402, width: 150, height: 94 },
			}),
		);
	const frames = new Set();
	for (const name of ["Snow", "Rain", "Cloudy", "Clear"]) {
		await click(page, name);
		await expect(status).toHaveText("Sample conditions");
		await expect(page.locator(".summary")).toHaveText(name);
		await page.waitForTimeout(100);
		// Sample only the unobstructed sky, outside all changing text.
		const still = await skyFrame();
		frames.add(still);
		if (name === "Rain") {
			assert.equal(await skyFrame(), still, "Reduced motion freezes the rain");
			await page.emulateMedia({ reducedMotion: "no-preference" });
			await expect.poll(skyFrame).not.toBe(still);
			await page.emulateMedia({ reducedMotion: "reduce" });
			await expect.poll(skyFrame).toBe(still);
		}
		await shot(name);
	}
	assert.equal(frames.size, 4);
	assert.equal(calls.length, 6);
	await page.setViewportSize({ width: 1200, height: 800 });
	await click(page, "Live");
	await expect(degrees).toHaveText("3°");
	await shot("desktop");
	assert.deepEqual(errors, []);
	console.log(
		"PASS Rust ↔ TypeScript · stale refresh · rejected response · late city · four sample skies",
	);
} finally {
	release();
	await browser?.close();
	child.kill();
	fixture.stop(true);
}
