/**
 * CSRF / cross-site WebSocket defence for the cookie-authenticated admin API.
 * Before: CORS reflected any origin with credentials and nothing checked
 * Origin, so a page on any *.reloop.sh subdomain could POST admin actions.
 */
import { describe, expect, test } from "bun:test";
import {
	buildAllowedOrigins,
	checkRequestOrigin,
	checkWebSocketOrigin,
	isTrustedOrigin,
} from "@reloop/admin/lib/request-origin";
import { originGuard } from "@reloop/admin/middleware/origin-guard";
import { Elysia } from "elysia";

const allowed = buildAllowedOrigins({
	BASE_URL: "https://reloop.sh",
	CONSOLE_BASE_URL: "https://console.reloop.sh/",
	ADMIN_ALLOWED_ORIGINS:
		" https://admin.example.com , not a url,javascript:alert(1)",
});

function headers(init: Record<string, string>): Headers {
	return new Headers({ host: "reloop.sh", ...init });
}

describe("buildAllowedOrigins", () => {
	test("keeps only well-formed http(s) origins", () => {
		expect([...allowed].sort()).toEqual([
			"https://admin.example.com",
			"https://console.reloop.sh",
			"https://reloop.sh",
		]);
	});
});

describe("checkRequestOrigin (state-changing requests)", () => {
	test("allows safe methods from anywhere", () => {
		const h = headers({ origin: "https://evil.example" });
		expect(checkRequestOrigin("GET", h, allowed).ok).toBe(true);
		expect(checkRequestOrigin("OPTIONS", h, allowed).ok).toBe(true);
	});

	test("allows same-origin fetches", () => {
		const h = headers({
			"sec-fetch-site": "same-origin",
			origin: "https://reloop.sh",
		});
		expect(checkRequestOrigin("POST", h, allowed).ok).toBe(true);
	});

	test("allows the console origin", () => {
		const h = headers({
			"sec-fetch-site": "same-site",
			origin: "https://console.reloop.sh",
		});
		expect(checkRequestOrigin("PATCH", h, allowed).ok).toBe(true);
	});

	test("blocks a sibling subdomain even though SameSite=Lax sends the cookie", () => {
		const h = headers({
			"sec-fetch-site": "same-site",
			origin: "https://user-content.reloop.sh",
		});
		expect(checkRequestOrigin("POST", h, allowed).ok).toBe(false);
	});

	test("blocks a cross-site origin and a null origin", () => {
		expect(
			checkRequestOrigin(
				"DELETE",
				headers({ origin: "https://evil.example" }),
				allowed,
			).ok,
		).toBe(false);
		expect(
			checkRequestOrigin("POST", headers({ origin: "null" }), allowed).ok,
		).toBe(false);
	});

	test("blocks a cross-site fetch with no Origin", () => {
		const h = headers({ "sec-fetch-site": "cross-site" });
		expect(checkRequestOrigin("POST", h, allowed).ok).toBe(false);
	});

	test("lets non-browser clients (no Origin, no Sec-Fetch-Site) reach auth", () => {
		expect(checkRequestOrigin("POST", headers({}), allowed).ok).toBe(true);
	});

	test("treats a matching Host as same-origin", () => {
		expect(
			isTrustedOrigin("http://localhost:8024", "localhost:8024", allowed),
		).toBe(true);
		expect(isTrustedOrigin("https://evil.example", "reloop.sh", allowed)).toBe(
			false,
		);
	});
});

describe("checkWebSocketOrigin", () => {
	test("requires an allowed Origin on the handshake", () => {
		expect(
			checkWebSocketOrigin(headers({ origin: "https://reloop.sh" }), allowed)
				.ok,
		).toBe(true);
		expect(
			checkWebSocketOrigin(headers({ origin: "https://evil.example" }), allowed)
				.ok,
		).toBe(false);
		expect(checkWebSocketOrigin(headers({}), allowed).ok).toBe(false);
	});
});

describe("originGuard plugin", () => {
	const app = new Elysia({ prefix: "/api/admin" })
		.use(originGuard(allowed))
		.post("/v1/suppressions/c1/remove", () => ({ ok: true }))
		.get("/v1/overview", () => ({ ok: true }))
		.post("/startup-applications", () => ({ ok: true }));

	const call = (path: string, method: string, init: Record<string, string>) =>
		app.handle(
			new Request(`https://reloop.sh/api/admin${path}`, {
				method,
				headers: { host: "reloop.sh", ...init },
			}),
		);

	test("rejects a forged admin POST with an ApiError body", async () => {
		const res = await call("/v1/suppressions/c1/remove", "POST", {
			origin: "https://evil.reloop.sh",
			"sec-fetch-site": "same-site",
		});
		expect(res.status).toBe(403);
		const body = (await res.json()) as { message: string; why: string };
		expect(body.message).toBe("Cross-site request blocked");
		expect(body.why).toContain("evil.reloop.sh");
	});

	test("passes the console's POST and any GET", async () => {
		const post = await call("/v1/suppressions/c1/remove", "POST", {
			origin: "https://console.reloop.sh",
		});
		expect(post.status).toBe(200);
		const get = await call("/v1/overview", "GET", {
			origin: "https://evil.example",
		});
		expect(get.status).toBe(200);
	});

	test("leaves public routes alone", async () => {
		const res = await call("/startup-applications", "POST", {
			origin: "https://evil.example",
		});
		expect(res.status).toBe(200);
	});
});
