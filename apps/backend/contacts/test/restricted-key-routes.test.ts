import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import {
	fullAccessMacro,
	RESTRICTED_KEY_ERROR,
	restrictedKeyResponse,
} from "@be/contacts/middleware/full-access";
import { Elysia } from "elysia";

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
	.get("/list", () => ({ ok: true }), {
		auth: true,
		fullAccess: true,
		response: { 403: restrictedKeyResponse },
	});

const call = (keyId?: string) =>
	app.handle(
		new Request("http://localhost/list", {
			headers: keyId ? { "x-key-id": keyId } : {},
		}),
	);

describe("fullAccess", () => {
	test("refuses a restricted API key with the shared 403", async () => {
		const res = await call("key_restricted");
		expect(res.status).toBe(403);
		expect(await res.json()).toEqual(RESTRICTED_KEY_ERROR);
	});

	test("lets sessions and unrestricted keys through", async () => {
		expect((await call()).status).toBe(200);
		expect((await call("key_full")).status).toBe(200);
	});

	test("the error matches the Rust port word for word", () => {
		// contacts-rs: errors::restricted_key("access contacts").
		expect(RESTRICTED_KEY_ERROR).toEqual({
			code: "forbidden",
			message: "API key not allowed to access contacts",
			why: "This API key is restricted to specific domains or addresses, and this endpoint exposes the whole organization's audience.",
			fix: "Use an unrestricted API key or the dashboard.",
			link: "https://reloop.sh/docs/learn/api-keys",
		});
	});
});

/** Routes a restricted key may still use: they read definitions only. */
const DEFINITION_READS = [
	"property/list-properties/list-properties.route.ts",
	"group/list-groups/list-groups.route.ts",
	"group/get-group/get-group.route.ts",
	"channel/list-channels/list-channels.route.ts",
	"channel/get-channel/get-channel.route.ts",
];

/** Routes owned by the export and preference flows, with their own checks. */
const OTHER_GUARDS = ["export-contacts/", "preferences/", "landing/"];

describe("restricted keys on the CRUD routes", () => {
	const routesDir = join(import.meta.dir, "../src/routes");
	const files = (readdirSync(routesDir, { recursive: true }) as string[])
		.filter((f) => f.endsWith(".route.ts"))
		.filter((f) => !OTHER_GUARDS.some((prefix) => f.includes(prefix)))
		.filter((f) => !f.startsWith("subscription/"));

	test("every audience route opts in and documents the 403", () => {
		const audience = files.filter((f) => !DEFINITION_READS.includes(f));
		expect(audience.length).toBe(21);
		const missing = audience.filter((f) => {
			const source = readFileSync(join(routesDir, f), "utf8");
			return (
				!source.includes("fullAccess: true") ||
				!source.includes("403: restrictedKeyResponse")
			);
		});
		expect(missing).toEqual([]);
	});

	test("preference tokens can't be minted by restricted keys", () => {
		const source = readFileSync(
			join(routesDir, "preferences/generate-token/generate-token.route.ts"),
			"utf8",
		);
		expect(source).toContain("fullAccess: true");
		expect(source).toContain("403: restrictedKeyResponse");
	});

	test("definition reads stay open to restricted keys", () => {
		for (const f of DEFINITION_READS) {
			expect(readFileSync(join(routesDir, f), "utf8")).not.toContain(
				"fullAccess: true",
			);
		}
	});
});

describe("contacts OpenAPI", () => {
	test("documents the restricted-key 403", async () => {
		const { openapi } = await import("@elysiajs/openapi");
		const { contactRoutesV1 } = await import(
			"@be/contacts/routes/contact/contact.routes"
		);
		const { groupRoutes } = await import(
			"@be/contacts/routes/group/group.routes"
		);
		const doc = new Elysia({ prefix: "/api/contacts" })
			.use(openapi())
			.use(contactRoutesV1)
			.use(groupRoutes);
		const res = await doc.handle(
			new Request("http://localhost/api/contacts/openapi/json"),
		);
		const paths = (
			(await res.json()) as {
				paths: Record<
					string,
					Record<string, { responses: Record<string, unknown> }>
				>;
			}
		).paths;
		expect(paths["/api/contacts/v1/list"]?.get?.responses["403"]).toBeDefined();
		expect(
			paths["/api/contacts/v1/groups/{group_id}/contacts"]?.get?.responses[
				"403"
			],
		).toBeDefined();
	});
});
