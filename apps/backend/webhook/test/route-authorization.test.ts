/**
 * Route-level checks: members and restricted API keys can't sign, send,
 * trigger, replay or reveal; get never returns the plaintext secret.
 * Auth, the database and the bus are faked so no services are needed.
 */
import { afterAll, describe, expect, mock, spyOn, test } from "bun:test";
import { bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import { Elysia } from "elysia";

type Actor = {
	authType: string;
	userId: string;
	organizationId: string;
	apiKeyId?: string;
};

// Auth: the actor comes from a test header instead of a session/API key.
mock.module("@reloop/webhook/middleware/auth", () => ({
	authMiddleware: new Elysia({ name: "auth-middleware" }).macro({
		auth: {
			resolve({ request }: { request: Request }) {
				return JSON.parse(request.headers.get("x-test-actor") ?? "{}") as Actor;
			},
		},
	}),
}));

const ROLES: Record<string, string> = { u_admin: "admin", u_member: "member" };
const storedWebhook = {
	id: "wh_1",
	name: "Hook",
	url: "https://example.com/hook",
	secret: "whsec_plaintext_legacy_value",
	status: "active",
	customHeaders: null,
	rateLimitEnabled: true,
	maxRequestsPerMinute: 60,
	maxRetries: 7,
	retryBackoffMultiplier: 2,
	filteringOptions: null,
	lastTriggeredAt: null,
	successCount: 0,
	failureCount: 0,
	consecutiveFailures: 0,
	subscriptions: [],
	user: null,
	createdAt: new Date(0),
	updatedAt: new Date(0),
	deletedAt: null,
};
// Spy on the real (lazy, unconnected) client rather than mocking the module:
// mock.module would leak into the other test files in this process.
const memberFind = spyOn(db.query.member, "findFirst").mockImplementation(
	(async () => ({
		role: ROLES[currentUserId] ?? "member",
	})) as unknown as typeof db.query.member.findFirst,
);
const webhookFind = spyOn(db.query.webhook, "findFirst").mockImplementation(
	(async () => storedWebhook) as unknown as typeof db.query.webhook.findFirst,
);
const realScope = await import("@reloop/db/api-key-scope");
mock.module("@reloop/db/api-key-scope", () => ({
	...realScope,
	loadApiKeyScope: async (id: string) => ({
		restricted: id === "key_restricted",
		entries: [],
	}),
}));

let currentUserId = "";
const publish = spyOn(bus, "publish").mockResolvedValue(undefined);
afterAll(() => {
	publish.mockRestore();
	memberFind.mockRestore();
	webhookFind.mockRestore();
});

const { webhookRoutes } = await import("../src/routes/webhook/webhook.routes");
const { retryWebhookDeliveryRoute } = await import(
	"../src/routes/webhook/retry-webhook-delivery/retry-webhook-delivery.route"
);
const app = new Elysia({ prefix: "/api/webhook" })
	.use(webhookRoutes)
	.use(retryWebhookDeliveryRoute);

const member: Actor = {
	authType: "session",
	userId: "u_member",
	organizationId: "org_1",
};
const restrictedKey: Actor = {
	authType: "apikey",
	userId: "u_admin",
	organizationId: "org_1",
	apiKeyId: "key_restricted",
};
const admin: Actor = {
	authType: "session",
	userId: "u_admin",
	organizationId: "org_1",
};

function call(actor: Actor, method: string, path: string, body?: unknown) {
	currentUserId = actor.userId;
	return app.handle(
		new Request(`http://localhost/api/webhook${path}`, {
			method,
			headers: {
				"x-test-actor": JSON.stringify(actor),
				"content-type": "application/json",
			},
			body: body === undefined ? undefined : JSON.stringify(body),
		}),
	);
}

const testEvent = { webhookId: "wh_1", event: "email.sent", payload: {} };
const forbidden: Array<[string, string, unknown?]> = [
	["POST", "/v1/trigger", { event: "email.sent", payload: {} }],
	["POST", "/v1/sign-test-event", testEvent],
	["POST", "/v1/send-test-event", testEvent],
	["POST", "/deliveries/whde_1/retry"],
	["GET", "/v1/wh_1/secret"],
	["POST", "/v1/wh_1/rotate-secret"],
	["PATCH", "/v1/wh_1", { secret: "whsec_attacker_chosen" }],
];

describe("privileged webhook routes", () => {
	for (const [method, path, body] of forbidden) {
		test(`${method} ${path} is 403 for members and restricted keys`, async () => {
			expect((await call(member, method, path, body)).status).toBe(403);
			expect((await call(restrictedKey, method, path, body)).status).toBe(403);
		});
	}

	test("admins can trigger", async () => {
		publish.mockClear();
		const res = await call(admin, "POST", "/v1/trigger", {
			event: "email.sent",
			payload: {},
		});
		expect(res.status).toBe(200);
		expect(publish).toHaveBeenCalled();
	});

	test("admins get a signed test event marked as a test", async () => {
		const res = await call(admin, "POST", "/v1/sign-test-event", testEvent);
		expect(res.status).toBe(200);
		const json = (await res.json()) as {
			body: { test?: boolean; id: string };
			headers: Record<string, string>;
		};
		expect(json.body.test).toBe(true);
		expect(json.body.id.startsWith("whev_test_")).toBe(true);
		expect(json.headers["Reloop-Test"]).toBe("true");
	});
});

describe("get webhook", () => {
	test("never returns the plaintext secret, even to admins", async () => {
		for (const actor of [member, admin]) {
			const res = await call(actor, "GET", "/v1/wh_1");
			expect(res.status).toBe(200);
			const json = (await res.json()) as { secret: string };
			expect(json.secret).not.toBe(storedWebhook.secret);
			expect(json.secret).toContain("••••");
		}
	});
});
