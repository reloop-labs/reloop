import { type ApiKeyScope, loadApiKeyScope } from "@reloop/db/api-key-scope";
import { createError } from "evlog";

/**
 * API keys can be restricted to sending domains or addresses
 * (api_key_scope). Such a key must not pull the organization's entire
 * audience out through an export, so export endpoints refuse it (the same
 * rule RUST.md sets for org-wide reads). Sessions, OAuth tokens and
 * unrestricted keys are unaffected.
 */
export async function isRestrictedApiKey(
	ctx: { authType?: string | null; apiKeyId?: string | null },
	loadScope: (apiKeyId: string) => Promise<ApiKeyScope> = loadApiKeyScope,
): Promise<boolean> {
	if (ctx.authType !== "apikey" || !ctx.apiKeyId) return false;
	return (await loadScope(ctx.apiKeyId)).restricted;
}

export function restrictedKeyExportError(): Error {
	return createError({
		status: 403,
		message: "API key not allowed to export contacts",
		why: "This API key is restricted to specific domains or addresses, and contact exports contain the whole organization's audience.",
		fix: "Use an unrestricted API key or export from the dashboard.",
		link: "https://reloop.sh/docs/learn/api-keys",
	});
}

/** Throws 403 for restricted API keys. */
export async function assertExportAllowed(
	ctx: { authType?: string | null; apiKeyId?: string | null },
	loadScope?: (apiKeyId: string) => Promise<ApiKeyScope>,
): Promise<void> {
	if (await isRestrictedApiKey(ctx, loadScope)) {
		throw restrictedKeyExportError();
	}
}
