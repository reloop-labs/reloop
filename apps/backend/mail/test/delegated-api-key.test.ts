import { describe, expect, test } from "bun:test";
import type { ApiKeyScope } from "@reloop/db/api-key-scope";
import {
	API_KEY_ID_HEADER,
	type DelegatedKeyRow,
	resolveDelegatedApiKeyId,
	scopedApiKeyId,
} from "../src/lib/delegated-api-key";
import { checkApiKeyScope_step1b } from "../src/routes/mail/send-email/steps/step-1b-check-key-scope";

const ORG = "org_campaigns";
const KEY = "key_restricted";

const activeKey: DelegatedKeyRow = {
	organizationId: ORG,
	enabled: true,
	deletedAt: null,
	expiresAt: null,
};

// The key may only send from news.acme.com.
const restrictedScope: ApiKeyScope = {
	restricted: true,
	entries: [{ domain: "news.acme.com", email: null, domainDeleted: false }],
};

function headersWith(keyId?: string): Headers {
	const headers = new Headers();
	if (keyId) headers.set(API_KEY_ID_HEADER, keyId);
	return headers;
}

/** Same path the send pipeline takes: auth resolves, controller checks scope. */
async function internalSend({
	from,
	key = activeKey,
	organizationId = ORG,
}: {
	from: string;
	key?: DelegatedKeyRow | undefined;
	organizationId?: string;
}): Promise<void> {
	const delegatedApiKeyId = await resolveDelegatedApiKeyId({
		headers: headersWith(KEY),
		authType: "internal",
		organizationId,
		loadKey: async (id) => (id === KEY ? key : undefined),
	});
	const scopeKeyId = scopedApiKeyId({
		useInternalInject: true,
		apiKeyId: undefined,
		delegatedApiKeyId,
	});
	if (scopeKeyId) {
		await checkApiKeyScope_step1b({
			apiKeyId: scopeKeyId,
			from,
			loadScope: async () => restrictedScope,
		});
	}
}

describe("internal sends on behalf of a restricted API key", () => {
	test("header name is the shared contract", () => {
		expect(API_KEY_ID_HEADER).toBe("x-reloop-api-key-id");
	});

	test("allowed: From on a domain the key may use", async () => {
		await expect(
			internalSend({ from: "Acme <hello@news.acme.com>" }),
		).resolves.toBeUndefined();
	});

	test("denied: From on another org domain is 403", async () => {
		const error = await internalSend({ from: "ceo@acme.com" }).catch(
			(e: unknown) => e as { status?: number; message?: string; why?: string },
		);
		expect(error).toMatchObject({
			status: 403,
			message: "API key is not allowed to send from this address",
		});
	});

	test("wrong org: a key from another organization is 403", async () => {
		const error = await internalSend({
			from: "hello@news.acme.com",
			key: { ...activeKey, organizationId: "org_other" },
		}).catch((e: unknown) => e as { status?: number; message?: string });
		expect(error).toMatchObject({
			status: 403,
			message: "API key is not allowed to send for this organization",
		});
	});

	test("unknown, deleted, disabled or expired keys are 403", async () => {
		const now = new Date("2026-12-01T00:00:00Z");
		for (const key of [
			undefined,
			{ ...activeKey, deletedAt: now },
			{ ...activeKey, enabled: false },
			{ ...activeKey, expiresAt: now },
		]) {
			await expect(
				resolveDelegatedApiKeyId({
					headers: headersWith(KEY),
					authType: "internal",
					organizationId: ORG,
					loadKey: async () => key,
					now,
				}),
			).rejects.toMatchObject({ status: 403 });
		}
	});

	test("no header: unchanged system send, no key lookup", async () => {
		let looked = false;
		const id = await resolveDelegatedApiKeyId({
			headers: headersWith(),
			authType: "internal",
			organizationId: ORG,
			loadKey: async () => {
				looked = true;
				return activeKey;
			},
		});
		expect(id).toBeUndefined();
		expect(looked).toBe(false);
		expect(scopedApiKeyId({ useInternalInject: true })).toBeUndefined();
	});

	test("header is ignored unless the request used the internal secret", async () => {
		for (const authType of ["apikey", "session", "oauth"]) {
			const id = await resolveDelegatedApiKeyId({
				headers: headersWith(KEY),
				authType,
				organizationId: ORG,
				loadKey: async () => activeKey,
			});
			expect(id).toBeUndefined();
		}
	});

	test("direct API-key sends still use the caller's own key", () => {
		expect(
			scopedApiKeyId({
				useInternalInject: false,
				apiKeyId: "key_caller",
				delegatedApiKeyId: undefined,
			}),
		).toBe("key_caller");
	});
});
