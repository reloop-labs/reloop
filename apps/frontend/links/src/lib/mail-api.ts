import { getSiteUrl } from "@reloop/links/lib/site";

/**
 * Upstream mail service base for Next.js tracking *proxies*.
 *
 * Custom hosts hit this app; the API routes forward to the real mail service.
 * Prefer INTERNAL_MAIL_API_URL in deploy (e.g. http://mail:8015/api/mail).
 */
export function getMailApiBaseUrl(): string {
	const internal = process.env.INTERNAL_MAIL_API_URL?.replace(/\/+$/, "");
	if (internal) return internal;

	const publicMail = process.env.PUBLIC_MAIL_API_URL?.replace(/\/+$/, "");
	if (publicMail) return publicMail;

	if (process.env.NODE_ENV === "production") {
		return "https://reloop.sh/api/mail";
	}

	return "http://localhost:8015/api/mail";
}

/** Public tracking paths on this app (via NEXT_PUBLIC_URL). */
export function getPublicTrackOpenUrl(token: string): string {
	return `${getSiteUrl()}/api/mail/v1/track/open/${encodeURIComponent(token)}`;
}

export function getMailTrackClickUrl(token: string): string {
	return `${getMailApiBaseUrl()}/v1/track/click/${encodeURIComponent(token)}`;
}

export function getMailTrackOpenUrl(token: string): string {
	return `${getMailApiBaseUrl()}/v1/track/open/${encodeURIComponent(token)}`;
}

/**
 * Who the visitor is. The mail service records it, tells people from scanners
 * by it, and limits requests per address. `x-forwarded-for` is passed on as
 * our proxy wrote it, because this app adds no address of its own.
 */
export function visitorHeaders(request: Request): Record<string, string> {
	const forwardedFor = request.headers.get("x-forwarded-for");
	return {
		// The mail service rejects requests without one. Browsers always send it.
		"User-Agent":
			request.headers.get("user-agent")?.trim() || "ReloopLinks/1.0 (bot)",
		...(forwardedFor && { "X-Forwarded-For": forwardedFor }),
	};
}

export async function resolveClickDestination(
	token: string,
	request: Request,
): Promise<string | null> {
	let destination: string | null = null;

	try {
		const res = await fetch(getMailTrackClickUrl(token), {
			method: "GET",
			redirect: "manual",
			cache: "no-store",
			headers: {
				...visitorHeaders(request),
				Accept: "text/html,application/xhtml+xml,*/*",
			},
		});

		const isRedirect = res.status >= 300 && res.status < 400;
		if (res.ok || isRedirect) {
			const location = res.headers.get("location");
			if (location) {
				destination = location;
			}
		}
	} catch {
		return null;
	}

	return destination;
}
