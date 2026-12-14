import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import { GET as trackClick } from "@reloop/links/app/api/mail/v1/track/click/[token]/route";
import { GET as trackOpen } from "@reloop/links/app/api/mail/v1/track/open/[token]/route";
import { GET as redirect } from "@reloop/links/app/redirect/[token]/route";

const realFetch = globalThis.fetch;
let sent = new Headers();

beforeEach(() => {
	globalThis.fetch = (async (_url: unknown, init?: RequestInit) => {
		sent = new Headers(init?.headers);
		return new Response(null, {
			status: 302,
			headers: { location: "https://example.com/page" },
		});
	}) as typeof fetch;
});
afterEach(() => {
	globalThis.fetch = realFetch;
});

const context = { params: Promise.resolve({ token: "token" }) };
const visit = (headers: Record<string, string>) =>
	new Request("https://link.example.com/redirect/token", { headers });

for (const [name, handler] of [
	["redirect", redirect],
	["click", trackClick],
	["open", trackOpen],
] as const) {
	describe(`${name} proxy`, () => {
		test("tells the mail service who the visitor is", async () => {
			await handler(
				visit({
					"user-agent": "Mozilla/5.0 Firefox/140.0",
					"x-forwarded-for": "198.51.100.1, 203.0.113.9",
				}),
				context,
			);
			expect(sent.get("user-agent")).toBe("Mozilla/5.0 Firefox/140.0");
			expect(sent.get("x-forwarded-for")).toBe("198.51.100.1, 203.0.113.9");
		});

		test("doesn't pass on cookies or credentials", async () => {
			await handler(
				visit({ "user-agent": "x", cookie: "a=b", authorization: "c" }),
				context,
			);
			expect(sent.has("cookie")).toBe(false);
			expect(sent.has("authorization")).toBe(false);
		});

		test("marks a visitor without a user agent as a bot", async () => {
			await handler(visit({}), context);
			expect(sent.get("user-agent")).toBe("ReloopLinks/1.0 (bot)");
			expect(sent.has("x-forwarded-for")).toBe(false);
		});
	});
}
