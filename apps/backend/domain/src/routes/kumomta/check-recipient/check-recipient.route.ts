import { clientIp } from "@reloop/auth/middleware/client-ip";
import { domainConfig } from "@reloop/domain/domain.config";
import { ErrorResponseSchema } from "@reloop/domain/error/domain.error-response";
import { redis } from "@reloop/domain/lib/redis";
import { Elysia, t } from "elysia";
import { checkRecipientController } from "./check-recipient.controllers";
import {
	admitCheckRecipient,
	type CheckRecipientGuardOptions,
	recordCheckRecipientResult,
} from "./check-recipient.guard";

const defaultGuard: CheckRecipientGuardOptions = {
	store: redis,
	requireSecret: domainConfig.CHECK_RECIPIENT_REQUIRE_SECRET,
	maxMisses: domainConfig.CHECK_RECIPIENT_MAX_MISSES,
	windowSeconds: 60,
};

/** Factory so tests can use an in-memory counter and a stub lookup. */
export const createCheckRecipientRoute = ({
	guard = defaultGuard,
	checkRecipient = checkRecipientController,
}: {
	guard?: CheckRecipientGuardOptions;
	checkRecipient?: typeof checkRecipientController;
} = {}) =>
	new Elysia().post(
		"/check-recipient",
		async ({ body, request, server }) => {
			// Mailbox enumeration guard; see check-recipient.guard.ts.
			const caller = await admitCheckRecipient(
				guard,
				request.headers.get("x-internal-secret"),
				clientIp(request.headers, server?.requestIP(request)?.address),
			);
			const result = await checkRecipient(body.email);
			await recordCheckRecipientResult(guard, caller, result.allowed);
			return result;
		},
		{
			body: t.Object({
				email: t.String({ maxLength: 320 }),
			}),
			response: {
				200: t.Object({
					allowed: t.Boolean(),
				}),
				401: ErrorResponseSchema,
				429: ErrorResponseSchema,
				500: ErrorResponseSchema,
			},
			detail: {
				summary: "Check Inbound Recipient Mailbox",
				description:
					"Internal endpoint for the inbound KumoMTA: whether the recipient has an active mailbox or IMAP account. Callers without the internal secret are rate limited on unknown addresses.",
				hide: true,
			},
		},
	);

export const checkRecipientRoute = createCheckRecipientRoute();
