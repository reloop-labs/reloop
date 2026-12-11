import { describe, expect, test } from "bun:test";
import { Elysia } from "elysia";
import { requireUserAgentPlugin } from "../src/middleware/require-user-agent";

const app = new Elysia()
	.use(requireUserAgentPlugin())
	.post("/api/contacts/v1/preferences/one-click/:token", () => "ok")
	.post("/api/contacts/v1/preferences/update", () => "ok");

async function post(path: string, userAgent?: string): Promise<number> {
	const headers: Record<string, string> = {};
	if (userAgent !== undefined) headers["user-agent"] = userAgent;
	const res = await app.handle(
		new Request(`http://localhost${path}`, { method: "POST", headers }),
	);
	return res.status;
}

describe("requireUserAgentPlugin", () => {
	test("rejects API requests without a User-Agent", async () => {
		expect(await post("/api/contacts/v1/preferences/update")).toBe(400);
		expect(await post("/api/contacts/v1/preferences/update", "  ")).toBe(400);
	});

	test("accepts API requests with a User-Agent", async () => {
		expect(await post("/api/contacts/v1/preferences/update", "App/1.0")).toBe(
			200,
		);
	});

	test("one-click unsubscribe works without a User-Agent (RFC 8058)", async () => {
		expect(await post("/api/contacts/v1/preferences/one-click/abc.def")).toBe(
			200,
		);
	});
});
