import { adminConfig } from "@reloop/admin/admin.config";
import {
	buildAllowedOrigins,
	checkRequestOrigin,
	isProtectedPath,
} from "@reloop/admin/lib/request-origin";
import { apiError } from "@reloop/auth/middleware";
import { Elysia } from "elysia";

/** Origins allowed to call the admin API with the session cookie. */
export const adminAllowedOrigins = buildAllowedOrigins(adminConfig);

function pathnameOf(url: string): string {
	try {
		return new URL(url).pathname;
	} catch {
		return url;
	}
}

/**
 * Rejects state-changing requests to the cookie-authenticated admin and
 * support API unless they come from the console or dashboard origin (CSRF
 * defence; see lib/request-origin.ts). Runs on request, before auth, so a
 * forged request never reaches a handler. Public routes are left alone.
 */
export function originGuard(
	allowed: ReadonlySet<string> = adminAllowedOrigins,
) {
	return new Elysia({
		name: "admin-origin-guard",
		seed: [...allowed],
	}).onRequest(({ request }) => {
		if (!isProtectedPath(pathnameOf(request.url))) return;
		const verdict = checkRequestOrigin(
			request.method,
			request.headers,
			allowed,
		);
		if (verdict.ok) return;
		return new Response(
			JSON.stringify(
				apiError(403, {
					message: "Cross-site request blocked",
					why: verdict.why,
					fix: "Call the admin API from the Reloop console or dashboard",
				}),
			),
			{ status: 403, headers: { "content-type": "application/json" } },
		);
	});
}
