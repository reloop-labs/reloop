import { describe, expect, test } from "bun:test";
import { apiErrorsPlugin } from "@reloop/auth/middleware";
import { domainConfig } from "@reloop/domain/domain.config";
import { createSharedIpsRoute } from "@reloop/domain/routes/kumomta/shared-ips/shared-ips.route";
import { Elysia } from "elysia";

const ip = { address: "203.0.113.7", hostname: "mx1.example" };
const app = new Elysia()
	.use(apiErrorsPlugin())
	.use(createSharedIpsRoute({ listSharedIps: async () => [ip] }));

const call = (headers: Record<string, string>) =>
	app.handle(new Request("http://localhost/shared-ips", { headers }));

describe("GET /shared-ips", () => {
	test("lists shared IPs for KumoMTA", async () => {
		const res = await call({
			"x-internal-secret": domainConfig.RELOOP_INTERNAL_SECRET,
		});
		expect(res.status).toBe(200);
		expect(await res.json()).toEqual({ items: [ip] });
	});

	test("refuses callers without the internal secret", async () => {
		expect((await call({})).status).toBe(401);
		expect((await call({ "x-internal-secret": "wrong" })).status).toBe(401);
	});
});
