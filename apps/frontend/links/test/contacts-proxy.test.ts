import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import * as nextHeaders from "next/headers";

const visitor = { "x-forwarded-for": "198.51.100.1, 203.0.113.9" };
// `headers` only works inside a Next.js request.
const realNextHeaders = { ...nextHeaders };
mock.module("next/headers", () => ({
	...realNextHeaders,
	headers: async () => new Headers(visitor),
}));
const { POST: oneClick } = await import(
	"@reloop/links/app/api/contacts/v1/preferences/one-click/[token]/route"
);
const { POST: update } = await import(
	"@reloop/links/app/api/contacts/v1/preferences/update/route"
);
const { fetchPreferencesData } = await import(
	"@reloop/links/lib/preferences-data"
);
const { postMainListUnsubscribe } = await import(
	"@reloop/links/lib/preferences-unsubscribe"
);

const realFetch = globalThis.fetch;
let sent = new Headers();

beforeEach(() => {
	sent = new Headers();
	globalThis.fetch = (async (_url: unknown, init?: RequestInit) => {
		sent = new Headers(init?.headers);
		return Response.json({ success: true });
	}) as typeof fetch;
});
afterEach(() => {
	globalThis.fetch = realFetch;
});

const post = () =>
	new Request("https://link.example.com/", {
		method: "POST",
		headers: visitor,
		body: "List-Unsubscribe=One-Click",
	});

// The contacts service limits requests per address.
for (const [name, call] of [
	[
		"one-click unsubscribe",
		() => oneClick(post(), { params: Promise.resolve({ token: "t" }) }),
	],
	["preference update", () => update(post())],
	["opening a preferences page", () => fetchPreferencesData("t")],
	["unsubscribing on the page", () => postMainListUnsubscribe("t")],
] as const) {
	test(`${name} passes on the visitor's address`, async () => {
		await call();
		expect(sent.get("x-forwarded-for")).toBe("198.51.100.1, 203.0.113.9");
	});
}
