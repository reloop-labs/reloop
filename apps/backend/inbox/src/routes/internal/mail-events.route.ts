import { timingSafeEqual } from "node:crypto";
import { inboxConfig } from "@reloop/be-inbox/inbox.config";
import { handleMailEvents } from "@reloop/be-inbox/lib/mailstore/events";
import { MailModel } from "@reloop/be-inbox/model/mail.model";
import { Elysia, t } from "elysia";
import { log } from "evlog";

function secretMatches(given: string | undefined): boolean {
	const expected = Buffer.from(inboxConfig.RELOOP_INTERNAL_SECRET);
	const actual = Buffer.from(given ?? "");
	return (
		expected.length > 0 &&
		actual.length === expected.length &&
		timingSafeEqual(actual, expected)
	);
}

const mailEvent = t.Object(
	{
		type: t.String({ maxLength: 64 }),
		mailbox: t.Optional(t.String({ maxLength: 512 })),
		uid: t.Optional(t.Number()),
		uid_validity: t.Optional(t.Number()),
		message_id: t.Optional(t.String({ maxLength: 1000 })),
		flags: t.Optional(t.Array(t.String({ maxLength: 128 }), { maxItems: 64 })),
		keywords: t.Optional(
			t.Array(t.String({ maxLength: 128 }), { maxItems: 256 }),
		),
	},
	// Dovecot also sends from, subject, snippet and more; they are not used here.
	{ additionalProperties: true },
);

/**
 * Mailbox change events from Dovecot (apps/backend/dovecot/conf/reloop-events.lua).
 * Internal: authenticated with the shared internal secret, not listed in the
 * public API reference.
 */
export const mailEventsRoute = new Elysia().post(
	"/internal/mail-events",
	async ({ body, headers, status }) => {
		if (!secretMatches(headers["x-internal-secret"])) {
			return status(401, {
				message: "Unauthorized",
				why: "Missing or invalid internal secret",
				fix: "Send x-internal-secret",
			});
		}
		try {
			await handleMailEvents(body);
		} catch (err) {
			// Dovecot does not retry; log and move on so mail operations never wait.
			log.error(
				"inbox",
				`Mail event handling failed for ${body.user}: ${String(err)}`,
			);
		}
		return status(204, undefined);
	},
	{
		body: t.Object({
			user: t.String({ maxLength: 320 }),
			events: t.Array(mailEvent, { maxItems: 1000 }),
		}),
		response: {
			204: t.Undefined(),
			401: MailModel.ErrorResponseSchema,
		},
		detail: {
			summary: "Mail store events",
			description:
				"Internal endpoint Dovecot posts mailbox changes to (deliveries, flag changes, moves, deletes). Authenticated with the internal secret.",
			hide: true,
		},
	},
);
