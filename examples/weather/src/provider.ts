// One request on stdin, one response on stdout. The host supplies the URL.
const { url }: { url: string } = await Bun.stdin.json();
const response = await fetch(url, {
	redirect: "error",
	signal: AbortSignal.timeout(7500),
});
if (response.status !== 200) throw Error("Weather unavailable");
await Bun.write(Bun.stdout, response);
