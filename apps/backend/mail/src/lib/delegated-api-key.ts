/**
 * Restricted-key scope for internal sends.
 *
 * Other services (campaigns, template test-send, ...) call the mail service
 * with the internal secret, which on its own means "system send" and skips
 * the api_key_scope check. When such a call is made on behalf of an API key,
 * the caller forwards the key's id in {@link API_KEY_ID_HEADER}; the mail
 * service then enforces that key's scope on `from` exactly as if the key had
 * called directly, so a domain-restricted key cannot reach other domains of
 * its organization through another service.
 *
 * Contract (mirror it in callers; Bun and Rust):
 *  - Only honoured on internal-secret requests. Customer requests cannot use
 *    it to change their own scope.
 *  - The key must belong to the request's organization (x-organization-id)
 *    and still be usable (not deleted, disabled or expired), otherwise 403.
 *  - No header: unchanged system send, unscoped.
 */

import { db as defaultDb } from "@reloop/db/client";
import { apikey } from "@reloop/db/schema";
import { eq } from "drizzle-orm";
import { MailErrors } from "./errors";

/** Header an internal caller uses to name the API key it acts for. */
export const API_KEY_ID_HEADER = "x-reloop-api-key-id";

export type DelegatedKeyRow = {
	organizationId: string | null;
	enabled: boolean;
	deletedAt: Date | null;
	expiresAt: Date | null;
};

export type LoadDelegatedKey = (
	apiKeyId: string,
) => Promise<DelegatedKeyRow | undefined>;

const loadKeyFromDb: LoadDelegatedKey = async (apiKeyId) => {
	const [row] = await defaultDb
		.select({
			organizationId: apikey.organizationId,
			enabled: apikey.enabled,
			deletedAt: apikey.deletedAt,
			expiresAt: apikey.expiresAt,
		})
		.from(apikey)
		.where(eq(apikey.id, apiKeyId))
		.limit(1);
	return row;
};

/**
 * Returns the API key id an internal request acts for, after checking it
 * belongs to `organizationId`, or undefined when there is none. Throws 403
 * when the header names a key the organization cannot use.
 */
export async function resolveDelegatedApiKeyId({
	headers,
	authType,
	organizationId,
	loadKey = loadKeyFromDb,
	now = new Date(),
}: {
	headers: Headers;
	authType: string;
	organizationId: string;
	loadKey?: LoadDelegatedKey;
	now?: Date;
}): Promise<string | undefined> {
	if (authType !== "internal") return undefined;
	const apiKeyId = headers.get(API_KEY_ID_HEADER)?.trim();
	if (!apiKeyId) return undefined;

	const key = await loadKey(apiKeyId);
	if (
		!key ||
		key.organizationId !== organizationId ||
		key.deletedAt !== null ||
		!key.enabled ||
		(key.expiresAt !== null && key.expiresAt <= now)
	) {
		throw MailErrors.delegatedApiKeyInvalid();
	}
	return apiKeyId;
}

/**
 * Which key's scope applies to a send: the caller's own key for API-key
 * auth, the delegated key for internal calls that named one, otherwise
 * none (session, OAuth and plain system sends are unscoped by design).
 */
export function scopedApiKeyId({
	useInternalInject,
	apiKeyId,
	delegatedApiKeyId,
}: {
	useInternalInject?: boolean;
	apiKeyId?: string;
	delegatedApiKeyId?: string;
}): string | undefined {
	return useInternalInject ? delegatedApiKeyId : apiKeyId;
}
