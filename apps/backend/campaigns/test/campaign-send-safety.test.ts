import { afterEach, describe, expect, mock, test } from "bun:test";
import type { ApiKeyScope } from "@reloop/db/api-key-scope";
import { campaignIdempotencyKey } from "../src/lib/campaign/claim";
import {
	assertFromInScope,
	campaignFromInScope,
} from "../src/lib/campaign/scope";
import {
	buildMailHeaders,
	INTERNAL_API_KEY_ID_HEADER,
	sendCampaignMail,
} from "../src/lib/campaign/send-mail";

const scope: ApiKeyScope = {
	restricted: true,
	entries: [
		{ domain: "allowed.com", email: null, domainDeleted: false },
		{ domain: "exact.com", email: "news@exact.com", domainDeleted: false },
		{ domain: "gone.com", email: null, domainDeleted: true },
	],
};

describe("campaign API key scope", () => {
	test("unrestricted callers may use any from address", () => {
		expect(campaignFromInScope(null, "anyone@other.com")).toBe(true);
		expect(() => assertFromInScope(null, "")).not.toThrow();
	});

	test("restricted keys are held to their domains and addresses", () => {
		expect(campaignFromInScope(scope, "hi@allowed.com")).toBe(true);
		expect(campaignFromInScope(scope, "News@Exact.com")).toBe(true);
		expect(campaignFromInScope(scope, "other@exact.com")).toBe(false);
		expect(campaignFromInScope(scope, "hi@gone.com")).toBe(false);
		expect(campaignFromInScope(scope, "hi@allowed.com@evil.com")).toBe(false);
		expect(campaignFromInScope(scope, "")).toBe(false);
	});

	test("an out-of-scope from address is a 403", () => {
		let status: number | undefined;
		try {
			assertFromInScope(scope, "boss@evil.com");
		} catch (error) {
			status = (error as { status?: number }).status;
		}
		expect(status).toBe(403);
	});
});

describe("mail request headers", () => {
	const realFetch = globalThis.fetch;
	afterEach(() => {
		globalThis.fetch = realFetch;
	});

	test("forward the launching API key and an idempotency key", () => {
		const headers = buildMailHeaders({
			organizationId: "org_1",
			userId: "usr_1",
			apiKeyId: "key_1",
			idempotencyKey: "campaign:cmp_1:crcp_1",
		});
		expect(headers[INTERNAL_API_KEY_ID_HEADER]).toBe("key_1");
		expect(INTERNAL_API_KEY_ID_HEADER).toBe("x-reloop-api-key-id");
		expect(headers["idempotency-key"]).toBe("campaign:cmp_1:crcp_1");
	});

	test("omit the key header for dashboard (session) launches", () => {
		const headers = buildMailHeaders({ organizationId: "o", userId: "u" });
		expect(headers[INTERNAL_API_KEY_ID_HEADER]).toBeUndefined();
		expect(headers["idempotency-key"]).toBeUndefined();
	});

	test("sendCampaignMail puts both headers on the wire", async () => {
		let sent: Headers | undefined;
		globalThis.fetch = mock(async (_url: unknown, init?: RequestInit) => {
			sent = new Headers(init?.headers);
			return new Response(JSON.stringify({ id: "log_1" }), { status: 200 });
		}) as unknown as typeof fetch;

		const result = await sendCampaignMail({
			organizationId: "org_1",
			userId: "usr_1",
			from: "a@allowed.com",
			to: "b@example.com",
			subject: "s",
			html: "<p>h</p>",
			text: "h",
			tags: [],
			apiKeyId: "key_1",
			idempotencyKey: "campaign:cmp_1:crcp_1",
		});
		expect(result.emailLogId).toBe("log_1");
		expect(sent?.get("x-reloop-api-key-id")).toBe("key_1");
		expect(sent?.get("idempotency-key")).toBe("campaign:cmp_1:crcp_1");
	});
});

describe("campaign idempotency key", () => {
	test("is deterministic per campaign and recipient", () => {
		expect(campaignIdempotencyKey("cmp_1", "crcp_1")).toBe(
			campaignIdempotencyKey("cmp_1", "crcp_1"),
		);
		expect(campaignIdempotencyKey("cmp_1", "crcp_1")).not.toBe(
			campaignIdempotencyKey("cmp_1", "crcp_2"),
		);
		// Mail truncates keys past 500 characters.
		expect(
			campaignIdempotencyKey("c".repeat(40), "r".repeat(40)).length,
		).toBeLessThan(500);
	});
});
