import {
	checkRateLimit,
	RATE_LIMIT_TIERS,
	rateLimitPlugin,
} from "@be/tools/middleware/rate-limit";
import { toolsConfig } from "@be/tools/tools.config";
import { requestClientIp } from "@be/tools/utils/client-ip";
import { Elysia, t } from "elysia";
import {
	createDeliverabilityTestSession,
	getDeliverabilityTestSession,
	processInboundTesterEmail,
	tokensMatch,
} from "./deliverability-test.controllers";

// Shipped as the documented default; anyone can send it, so it grants nothing.
const PUBLIC_DEFAULT_SECRET = "reloop_internal_secret_default_123";

/**
 * True when the caller is another Reloop service (the inbox forwards tester
 * mail here) holding RELOOP_INTERNAL_SECRET. Compared in constant time.
 */
export function isInternalCaller(headers: Headers): boolean {
	const expected = toolsConfig.RELOOP_INTERNAL_SECRET;
	if (!expected) return false;
	if (
		expected === PUBLIC_DEFAULT_SECRET &&
		toolsConfig.NODE_ENV === "production"
	) {
		return false;
	}
	const given = headers.get("x-internal-secret");
	return given !== null && tokensMatch(given, expected);
}

const injectError = t.Object({
	message: t.String(),
	why: t.String(),
	fix: t.String(),
});

export const deliverabilityTestRoute = new Elysia()
	.use(rateLimitPlugin)
	.post(
		"/deliverability-test",
		async ({ server, request }) => {
			const clientIp = requestClientIp(request, server, "127.0.0.1");
			return await createDeliverabilityTestSession(clientIp);
		},
		{
			detail: {
				summary: "Create inbox test",
				description:
					"Generates a unique ephemeral email address (e.g. test-a1b2c3@mailtest.reloop.sh) to send a test email from your mail server or ESP.",
				tags: ["Tools", "Deliverability"],
			},
			response: {
				200: t.Object({
					token: t.String(),
					address: t.String(),
					expiresAt: t.String(),
					pollUrl: t.String(),
				}),
				429: t.Object({
					message: t.String(),
					why: t.String(),
					fix: t.String(),
				}),
			},
		},
	)
	.get(
		"/deliverability-test/:token",
		async ({ params: { token } }) => {
			return await getDeliverabilityTestSession(token);
		},
		{
			params: t.Object({
				token: t.String({
					description:
						"The unique session token returned when the test address was created.",
					maxLength: 320,
				}),
			}),
			pollRateLimit: true,
			detail: {
				summary: "Inbox test report",
				description:
					"Poll for test results. Returns 'pending' while waiting for the email to arrive, or 'received' with the complete 0–10 score and diagnostic breakdown once ingested.",
				tags: ["Tools", "Deliverability"],
			},
		},
	)
	.post(
		"/deliverability-test/inject",
		async ({ body, request, server, status, set }) => {
			// Anonymous callers are allowed (it only ever completes a session
			// whose 128-bit token the message names) but limited per IP and to
			// 1 MB; the inbox service, holding the internal secret, is not.
			if (!isInternalCaller(request.headers)) {
				if (body.rawMime.length > toolsConfig.constants.maxInjectBytes) {
					return status(413, {
						message: "Message too large",
						why: `Anonymous injection accepts up to ${toolsConfig.constants.maxInjectBytes / 1024 / 1024} MB of MIME.`,
						fix: "Send the test email to the tester address instead.",
					});
				}
				const ip = requestClientIp(request, server, "unknown");
				const limit = await checkRateLimit(ip, RATE_LIMIT_TIERS.inject);
				if (limit.limited) {
					set.headers["retry-after"] = String(limit.retryAfter);
					return status(429, {
						message: "Too many requests",
						why: `This endpoint allows ${RATE_LIMIT_TIERS.inject.max} messages per ${RATE_LIMIT_TIERS.inject.windowSeconds}s from one IP address.`,
						fix: `Wait ${limit.retryAfter} second(s) before retrying.`,
					});
				}
			}
			return await processInboundTesterEmail(body.rawMime);
		},
		{
			// Rejected by content-length before the body is read or parsed.
			beforeHandle({ request, status }) {
				const max = isInternalCaller(request.headers)
					? toolsConfig.constants.maxInternalInjectBytes
					: toolsConfig.constants.maxInjectBytes;
				const declared = Number(request.headers.get("content-length"));
				if (Number.isFinite(declared) && declared > max + 1024) {
					return status(413, {
						message: "Message too large",
						why: `This endpoint accepts up to ${Math.round(max / 1024 / 1024)} MB.`,
						fix: "Send the test email to the tester address instead.",
					});
				}
			},
			body: t.Object({
				rawMime: t.String({
					description: "Raw RFC 822 MIME message string to analyze directly.",
					maxLength: toolsConfig.constants.maxInternalInjectBytes,
				}),
			}),
			response: {
				200: t.Object({
					success: t.Boolean(),
					token: t.Optional(t.String()),
					error: t.Optional(t.String()),
				}),
				413: injectError,
				429: injectError,
			},
			detail: {
				summary: "Ingest test email",
				description:
					"Analyze raw MIME addressed to an active deliverability test address and complete that session's report. Anonymous callers are limited per IP and to 1 MB.",
				tags: ["Tools", "Deliverability"],
			},
		},
	);
