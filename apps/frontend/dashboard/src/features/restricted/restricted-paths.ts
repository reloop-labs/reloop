/** Route of the full restricted screen (with the support chat). */
export const RESTRICTED_PATH = "/restricted";

/** Exact routes a restricted workspace can still open. */
const ALLOWED_EXACT = new Set<string>([
	"/help",
	RESTRICTED_PATH,
	"/settings/profile",
]);

/** Routes allowed together with everything below them. */
const ALLOWED_PREFIXES = ["/settings/billing"] as const;

/**
 * Strips the `/dashboard` base path, query, hash and trailing slashes so
 * `/dashboard/settings/billing/` and `/settings/billing` compare equal.
 */
export function normalizeDashboardPath(pathname: string | null): string {
	const raw = (pathname ?? "/").split(/[?#]/)[0] ?? "/";
	const withoutBase = raw.replace(/^\/dashboard(?=\/|$)/, "");
	const trimmed = withoutBase.replace(/\/+$/, "");
	return trimmed === "" ? "/" : trimmed;
}

/** True when a restricted workspace may still use this route. */
export function isAllowedWhileRestricted(pathname: string | null): boolean {
	const path = normalizeDashboardPath(pathname);
	if (ALLOWED_EXACT.has(path)) return true;
	return ALLOWED_PREFIXES.some(
		(prefix) => path === prefix || path.startsWith(`${prefix}/`),
	);
}
