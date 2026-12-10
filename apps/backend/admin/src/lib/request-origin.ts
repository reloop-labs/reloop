/**
 * Origin checks for the admin service.
 *
 * Admin and support routes authenticate with the better-auth session cookie,
 * which is SameSite=Lax. Lax still sends the cookie on requests from any
 * *same-site* origin (every *.reloop.sh subdomain), and a body-less POST is a
 * "simple" request that skips CORS preflight. So the cookie alone does not
 * prove the request came from our console or dashboard: these helpers do.
 */

/** Methods that change state and therefore need an origin check. */
const SAFE_METHODS = new Set(["GET", "HEAD", "OPTIONS"]);

/** Path prefix of the cookie-authenticated admin and support API. */
export const PROTECTED_PATH_PREFIX = "/api/admin/v1/";

function originOf(value: string | undefined | null): string | null {
	if (!value) return null;
	try {
		const url = new URL(value.trim());
		if (url.protocol !== "https:" && url.protocol !== "http:") return null;
		return url.origin;
	} catch {
		return null;
	}
}

/**
 * The browser origins allowed to call the admin API with credentials: the
 * app's own origin (dashboard), the console's, and any extra origins listed
 * in ADMIN_ALLOWED_ORIGINS (comma-separated, full origins).
 */
export function buildAllowedOrigins(config: {
	BASE_URL: string;
	CONSOLE_BASE_URL: string;
	ADMIN_ALLOWED_ORIGINS: string;
}): ReadonlySet<string> {
	const origins = new Set<string>();
	for (const candidate of [
		config.BASE_URL,
		config.CONSOLE_BASE_URL,
		...config.ADMIN_ALLOWED_ORIGINS.split(","),
	]) {
		const origin = originOf(candidate);
		if (origin) origins.add(origin);
	}
	return origins;
}

/**
 * True when `origin` is allow-listed, or is the very host the request was
 * sent to (same-origin; a browser always sets Host to the target, so a
 * cross-site page cannot fake this match).
 */
export function isTrustedOrigin(
	origin: string | null,
	host: string | null,
	allowed: ReadonlySet<string>,
): boolean {
	const normalized = originOf(origin);
	if (!normalized) return false;
	if (allowed.has(normalized)) return true;
	return Boolean(host) && new URL(normalized).host === host?.toLowerCase();
}

export type OriginVerdict = { ok: true } | { ok: false; why: string };

/**
 * CSRF check for a state-changing request.
 *
 * - `Sec-Fetch-Site: same-origin` (or `none`, a user-typed navigation) is
 *   trusted outright; browsers set it and pages cannot override it.
 * - Otherwise a present `Origin` must be trusted (see isTrustedOrigin).
 *   `same-site` is NOT enough: that is exactly the sibling-subdomain case.
 * - A request with neither header is not from a modern browser, so there is
 *   no ambient cookie to abuse; it is let through to normal auth.
 */
export function checkRequestOrigin(
	method: string,
	headers: Headers,
	allowed: ReadonlySet<string>,
): OriginVerdict {
	if (SAFE_METHODS.has(method.toUpperCase())) return { ok: true };

	const fetchSite = headers.get("sec-fetch-site")?.toLowerCase() ?? null;
	if (fetchSite === "same-origin" || fetchSite === "none") return { ok: true };

	const origin = headers.get("origin");
	if (origin === null) {
		if (fetchSite === null) return { ok: true };
		return {
			ok: false,
			why: `A ${fetchSite} request arrived without an Origin header`,
		};
	}
	if (isTrustedOrigin(origin, headers.get("host"), allowed)) {
		return { ok: true };
	}
	return { ok: false, why: `Origin ${origin} is not allowed to call this API` };
}

/**
 * Origin check for the support WebSocket upgrade. Browsers always send
 * Origin on a WebSocket handshake and never apply CORS to it, so a missing
 * or foreign Origin is refused (cross-site WebSocket hijacking).
 */
export function checkWebSocketOrigin(
	headers: Headers,
	allowed: ReadonlySet<string>,
): OriginVerdict {
	const origin = headers.get("origin");
	if (!origin) {
		return { ok: false, why: "The WebSocket handshake had no Origin header" };
	}
	if (isTrustedOrigin(origin, headers.get("host"), allowed)) {
		return { ok: true };
	}
	return { ok: false, why: `Origin ${origin} may not open the support socket` };
}

export function isProtectedPath(pathname: string): boolean {
	return pathname.startsWith(PROTECTED_PATH_PREFIX);
}
