import { createAuthPlugin } from "@reloop/auth/middleware";
import { apiError } from "@reloop/auth/middleware/api-errors";
import { loadApiKeyScope } from "@reloop/db/api-key-scope";
import { Elysia } from "elysia";
import { evlog } from "evlog/elysia";
import { workflowConfig } from "../workflow.config";

if (workflowConfig.NODE_ENV !== "production") {
	process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
}

/**
 * Body for a restricted key. A macro's early return skips apiErrorsPlugin's
 * stamping, so this is a complete error on its own.
 */
export const RESTRICTED_KEY_ERROR = apiError(403, {
	message: "This API key can't use automations",
	why: "The key is restricted to certain sending domains or addresses. Automations and events send from, and read, every domain in the organization, so they need an unrestricted key.",
	fix: "Use an API key without domain or address restrictions, or manage automations from the dashboard.",
	link: "https://reloop.sh/docs/api-keys",
});

/** True when the key has api_key_scope rows (a restricted key). */
export async function isRestrictedApiKey(apiKeyId: string): Promise<boolean> {
	return (await loadApiKeyScope(apiKeyId)).restricted;
}

/**
 * `fullAccess: true` on a route: authenticate like `auth`, then refuse a
 * restricted API key. Sessions, internal calls and unrestricted keys pass.
 * Every workflow route uses it, because an automation can send from any org
 * domain and enrollments expose every email's content.
 */
export function fullAccessMacro(
	isRestricted: (apiKeyId: string) => Promise<boolean>,
) {
	return {
		fullAccess: {
			auth: true,
			async beforeHandle({
				apiKeyId,
				status,
			}: {
				apiKeyId?: string;
				status: (code: 403, body: typeof RESTRICTED_KEY_ERROR) => unknown;
			}) {
				if (apiKeyId && (await isRestricted(apiKeyId))) {
					return status(403, RESTRICTED_KEY_ERROR);
				}
			},
		},
	} as const;
}

export const authMiddleware = new Elysia({ name: "auth-middleware" })
	.use(evlog())
	.use(
		createAuthPlugin({
			baseUrl: workflowConfig.BASE_URL,
			redisUrl: workflowConfig.REDIS_URL,
			ttl: 5,
			internalSecret: workflowConfig.RELOOP_INTERNAL_SECRET,
		}),
	)
	.macro(fullAccessMacro(isRestrictedApiKey));
