/**
 * /dkim-key returns a domain's DKIM private key, so only KumoMTA (which
 * holds the internal secret) may call it. An org API key alone is refused.
 */
import { describe, expect, test } from "bun:test";
import { randomBytes } from "node:crypto";
import {
	API_KEY_PREFIX,
	getApiKeyCacheKey,
	hashApiKey,
} from "@reloop/auth/apikey";
import { apiErrorsPlugin, createAuthPlugin } from "@reloop/auth/middleware";
import { domainConfig } from "@reloop/domain/domain.config";
import { createDkimKeyRoute } from "@reloop/domain/routes/kumomta/dkim-key/dkim-key.route";
import { Elysia } from "elysia";
import { evlog } from "evlog/elysia";

class MemoryRedis {
	private store = new Map<string, string>();
	async get<T>(key: string): Promise<T | undefined> {
		const raw = this.store.get(key);
		return raw === undefined ? undefined : (JSON.parse(raw) as T);
	}
	async set(key: string, value: unknown): Promise<void> {
		this.store.set(key, JSON.stringify(value));
	}
	async delete(key: string): Promise<void> {
		this.store.delete(key);
	}
}

const SECRET = domainConfig.RELOOP_INTERNAL_SECRET;
const calls: string[] = [];
const bindable: (string[] | undefined)[] = [];

async function setup() {
	const redis = new MemoryRedis();
	const apiKey = `${API_KEY_PREFIX}_${randomBytes(12).toString("base64url")}`;
	await redis.set(getApiKeyCacheKey(hashApiKey(apiKey)), {
		userId: "u_1",
		organizationId: "org_key",
		apiKeyId: "key_1",
	});
	const auth = new Elysia({ name: "auth-middleware" }).use(evlog()).use(
		createAuthPlugin({
			baseUrl: "http://127.0.0.1:1",
			redis,
			ttl: 5,
			internalSecret: SECRET,
		}),
	);
	const app = new Elysia().use(apiErrorsPlugin()).use(
		createDkimKeyRoute({
			auth,
			getDkimKey: async ({ organizationId, bindableIps }) => {
				calls.push(organizationId);
				bindable.push(bindableIps);
				return {
					selector: "reloop",
					privateKey: "-----BEGIN PRIVATE KEY-----",
					smtpProviderId: null,
					egress: { pool: "shared", address: null, hostname: null },
				};
			},
		}),
	);
	const call = (headers: Record<string, string>, body: object = {}) =>
		app.handle(
			new Request("http://localhost/dkim-key", {
				method: "POST",
				headers: { "content-type": "application/json", ...headers },
				body: JSON.stringify({ domainName: "example.com", ...body }),
			}),
		);
	return { apiKey, call };
}

describe("POST /dkim-key auth", () => {
	test("an org API key alone cannot read the private key", async () => {
		calls.length = 0;
		const { apiKey, call } = await setup();
		const res = await call({ "x-api-key": apiKey });
		expect(res.status).toBe(401);
		expect(await res.text()).not.toContain("PRIVATE KEY");
		expect(calls).toEqual([]);
	});

	test("an API key with a wrong internal secret is refused", async () => {
		calls.length = 0;
		const { apiKey, call } = await setup();
		const res = await call({
			"x-api-key": apiKey,
			"x-internal-secret": `${SECRET}x`,
		});
		expect(res.status).toBe(401);
		expect(calls).toEqual([]);
	});

	test("internal secret with org headers (mail-service inject) works", async () => {
		calls.length = 0;
		const { call } = await setup();
		const res = await call({
			"x-internal-secret": SECRET,
			"x-organization-id": "org_internal",
			"x-user-id": "system",
		});
		expect(res.status).toBe(200);
		expect(calls).toEqual(["org_internal"]);
	});

	test("internal secret plus the customer's API key (SMTP AUTH) scopes to the key's org", async () => {
		calls.length = 0;
		const { apiKey, call } = await setup();
		const res = await call({
			"x-internal-secret": SECRET,
			"x-api-key": apiKey,
		});
		expect(res.status).toBe(200);
		expect(calls).toEqual(["org_key"]);
	});

	test("passes on the bindable IPs, telling none apart from unknown", async () => {
		bindable.length = 0;
		const { call } = await setup();
		const headers = {
			"x-internal-secret": SECRET,
			"x-organization-id": "org_internal",
			"x-user-id": "system",
		};
		await call(headers, { bindableIps: "203.0.113.7,203.0.113.8" });
		await call(headers, { bindableIps: "" });
		await call(headers);
		expect(bindable).toEqual([["203.0.113.7", "203.0.113.8"], [], undefined]);
	});
});
