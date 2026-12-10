import { CampaignErrors } from "@be/campaigns/error/campaign.error";
import {
	type ApiKeyScope,
	loadApiKeyScope,
	normalizeAddress,
	scopeAllowsAddress,
} from "@reloop/db/api-key-scope";
import * as schema from "@reloop/db/schema";
import { or, type SQL, sql } from "drizzle-orm";

/**
 * API key scope for campaigns.
 *
 * A key with api_key_scope rows may only use the listed domains/addresses.
 * Campaign mail reaches the mail service with the internal secret, so mail's
 * own scope check only runs when we forward the key id (see send-mail.ts).
 * We also check here, at request time, so a restricted key gets a 403 up front
 * and cannot see or manage campaigns sent from outside its scope.
 *
 * Session, internal and unrestricted-key callers get `null` (no restriction).
 */
export async function loadCallerScope(
	apiKeyId: string | undefined,
): Promise<ApiKeyScope | null> {
	if (!apiKeyId) return null;
	const scope = await loadApiKeyScope(apiKeyId);
	return scope.restricted ? scope : null;
}

/** Pure check: null scope (unrestricted) always passes. */
export function campaignFromInScope(
	scope: ApiKeyScope | null,
	fromEmail: string,
): boolean {
	if (!scope) return true;
	return scopeAllowsAddress(scope, fromEmail);
}

/** Throws 403 when a restricted key uses a from address outside its scope. */
export function assertFromInScope(
	scope: ApiKeyScope | null,
	fromEmail: string,
): void {
	if (!campaignFromInScope(scope, fromEmail)) {
		throw CampaignErrors.fromOutOfScope(normalizeAddress(fromEmail));
	}
}

/**
 * SQL filter matching `scopeAllowsAddress` for the campaign list, so a
 * restricted key only lists campaigns sent from addresses it covers.
 * Domain match is on the text after the last "@", like the pure check.
 */
export function campaignScopeFilter(
	scope: ApiKeyScope | null,
): SQL | undefined {
	if (!scope) return undefined;
	const from = sql`lower(trim(${schema.campaign.fromEmail}))`;
	const fromDomain = sql`substring(${from} from '@([^@]*)$')`;
	const clauses: SQL[] = [];
	for (const entry of scope.entries) {
		if (entry.domainDeleted) continue;
		clauses.push(
			entry.email === null
				? sql`${fromDomain} = ${entry.domain}`
				: sql`(${from} = ${entry.email} and ${fromDomain} = ${entry.domain})`,
		);
	}
	// Restricted but nothing usable (every scoped domain deleted): match nothing.
	if (clauses.length === 0) return sql`false`;
	return or(...clauses) ?? sql`false`;
}
