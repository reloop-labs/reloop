import type { AuthContext } from "@reloop/auth/middleware";

/** What the download endpoint does for a caller. */
export type ExportDownloadAccess = "allow" | "login" | "forbidden";

/**
 * An export belongs to an organization: only its members may download it,
 * so a forwarded or leaked link is useless on its own.
 *
 * - No credentials: sign in first.
 * - Session: allowed while the user is a member of the export's organization.
 *   Membership is checked directly; the session's active organization is not
 *   trusted on its own.
 * - API key / OAuth / internal: allowed when bound to that organization.
 */
export async function decideExportDownloadAccess(params: {
	ctx: AuthContext | null;
	organizationId: string;
	isMember: (userId: string, organizationId: string) => Promise<boolean>;
	/** True for an API key restricted to domains/addresses (api_key_scope). */
	isRestrictedKey?: (apiKeyId: string) => Promise<boolean>;
}): Promise<ExportDownloadAccess> {
	const { ctx, organizationId, isMember, isRestrictedKey } = params;
	if (!ctx) return "login";
	if (ctx.authType === "session") {
		return (await isMember(ctx.userId, organizationId)) ? "allow" : "forbidden";
	}
	if (ctx.organizationId !== organizationId) return "forbidden";
	// A key restricted to some sending domains must not download the
	// organization's whole audience.
	if (
		ctx.authType === "apikey" &&
		ctx.apiKeyId &&
		isRestrictedKey &&
		(await isRestrictedKey(ctx.apiKeyId))
	) {
		return "forbidden";
	}
	return "allow";
}

/** Browsers are sent to sign in; API clients get a JSON 401. */
export function wantsHtml(accept: string | null): boolean {
	return Boolean(accept?.includes("text/html"));
}

/**
 * Dashboard login that comes back to `returnTo` (a same-origin path such as
 * `/api/contacts/export/download?token=...`) once signed in.
 */
export function loginRedirectLocation(returnTo: string): string {
	return `/dashboard/login?redirectTo=${encodeURIComponent(returnTo)}`;
}
