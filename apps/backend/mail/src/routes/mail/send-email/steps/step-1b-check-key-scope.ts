import { MailErrors } from "@reloop/be-mail/lib/errors";
import {
	type ApiKeyScope,
	loadApiKeyScope,
	scopeAllowsAddress,
} from "@reloop/db/api-key-scope";

/** Bare address from `"Name <a@b.com>"` or `a@b.com`. */
export function bareFromAddress(from: string): string {
	const angle = from.match(/<([^>]+)>/);
	return (angle?.[1] ?? from).trim().toLowerCase();
}

/**
 * Keys with address restrictions (api_key_scope) may only send from the
 * domains or addresses they list. Unrestricted keys pass. Applies to the
 * caller's own key and to the key an internal service sends for
 * (x-reloop-api-key-id, see lib/delegated-api-key.ts).
 */
export async function checkApiKeyScope_step1b({
	apiKeyId,
	from,
	loadScope = loadApiKeyScope,
}: {
	apiKeyId: string;
	from: string;
	/** Test seam; production reads api_key_scope. */
	loadScope?: (apiKeyId: string) => Promise<ApiKeyScope>;
}): Promise<void> {
	const address = bareFromAddress(from);
	if (!scopeAllowsAddress(await loadScope(apiKeyId), address)) {
		throw MailErrors.apiKeyAddressNotAllowed(address);
	}
}
