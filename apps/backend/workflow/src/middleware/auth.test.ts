import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { Elysia } from "elysia";
import { fullAccessMacro, RESTRICTED_KEY_ERROR } from "./auth";

/** Stand-in for createAuthPlugin's `auth` macro: the key comes from a header. */
const stubAuth = new Elysia({ name: "stub-auth" }).macro({
	auth: {
		async resolve({ request }) {
			const apiKeyId = request.headers.get("x-key-id");
			return {
				organizationId: "org_1",
				...(apiKeyId ? { apiKeyId } : {}),
			};
		},
	},
});

const app = new Elysia()
	.use(stubAuth)
	.macro(fullAccessMacro(async (id) => id === "key_restricted"))
	.get("/automations", () => "ok", { auth: true, fullAccess: true });

const call = (keyId?: string) =>
	app.handle(
		new Request("http://localhost/automations", {
			headers: keyId ? { "x-key-id": keyId } : {},
		}),
	);

describe("fullAccess", () => {
	test("refuses a restricted API key with 403", async () => {
		const res = await call("key_restricted");
		expect(res.status).toBe(403);
		expect(await res.json()).toMatchObject({
			message: RESTRICTED_KEY_ERROR.message,
		});
	});

	test("lets sessions and unrestricted keys through", async () => {
		expect((await call()).status).toBe(200);
		expect((await call("key_full")).status).toBe(200);
	});

	test("every workflow route opts in", () => {
		const routesDir = join(import.meta.dir, "../routes");
		const files = (readdirSync(routesDir, { recursive: true }) as string[])
			.filter((f) => f.endsWith(".route.ts"))
			.map((f) => join(routesDir, f));
		const authed = files.filter((f) =>
			readFileSync(f, "utf8").includes("auth: true"),
		);
		expect(authed.length).toBeGreaterThan(0);
		const missing = authed.filter(
			(f) => !readFileSync(f, "utf8").includes("fullAccess: true"),
		);
		expect(missing).toEqual([]);
	});
});
