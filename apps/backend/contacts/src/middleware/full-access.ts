import { apiError } from "@reloop/auth/middleware/api-errors";
import { t } from "elysia";

/**
 * Body for an API key restricted to some domains or addresses
 * (api_key_scope). A macro's early return skips apiErrorsPlugin's stamping,
 * so this is a complete error on its own. The Rust port
 * (contacts-rs `errors::restricted_key("access contacts")`) answers the same.
 */
export const RESTRICTED_KEY_ERROR = apiError(403, {
	message: "API key not allowed to access contacts",
	why: "This API key is restricted to specific domains or addresses, and this endpoint exposes the whole organization's audience.",
	fix: "Use an unrestricted API key or the dashboard.",
	link: "https://reloop.sh/docs/learn/api-keys",
});

/** The 403 response schema of every `fullAccess` route (OpenAPI). */
export const restrictedKeyResponse = t.Object(
	{
		code: t.Literal("forbidden"),
		message: t.Literal(RESTRICTED_KEY_ERROR.message),
		why: t.String(),
		fix: t.String(),
		link: t.String(),
	},
	{
		description:
			"API key restricted to specific domains or addresses (api_key_scope): contacts are the whole organization's audience.",
	},
);

/**
 * `fullAccess: true` on a route: authenticate like `auth`, then refuse an
 * API key restricted to some domains or addresses. Contacts are the whole
 * organization's audience, which such a key may neither read nor change.
 * Sessions, OAuth and unrestricted keys pass.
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
