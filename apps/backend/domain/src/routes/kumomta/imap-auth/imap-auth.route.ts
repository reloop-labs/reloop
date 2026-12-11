import {
	apiKeyAllowsAddress,
	normalizeAddress,
} from "@reloop/db/api-key-scope";
import { db } from "@reloop/db/client";
import { mailbox } from "@reloop/db/schema";
import { ErrorResponseSchema } from "@reloop/domain/error/domain.error-response";
import { authMiddleware } from "@reloop/domain/middleware/auth";
import { and, eq } from "drizzle-orm";
import { Elysia, t } from "elysia";

const REFUSED = {
	message: "API key cannot open this mailbox",
	why: "The mailbox does not exist, is not active, belongs to another organization, or is outside the key's address restrictions",
	fix: "Log in with the mailbox address and an API key from the same organization that has access to it",
};

/**
 * IMAP / ManageSieve login check for Dovecot (apps/backend/dovecot). The
 * password is a Reloop API key: it must be live, belong to the organization
 * that owns an active mailbox at `email`, and its address scope must include
 * that address. Every refusal is the same 401, so the response does not
 * reveal which mailboxes exist.
 */
export const imapAuthRoute = new Elysia().use(authMiddleware).post(
	"/imap-auth",
	async ({ organizationId, apiKeyId, body, status }) => {
		const email = normalizeAddress(body.email);
		const box = await db.query.mailbox.findFirst({
			where: and(
				eq(mailbox.email, email),
				eq(mailbox.organizationId, organizationId),
				eq(mailbox.status, "active"),
			),
			columns: { id: true },
		});
		if (!box || !apiKeyId || !(await apiKeyAllowsAddress(apiKeyId, email))) {
			return status(401, REFUSED);
		}
		return { ok: true as const, mailboxId: box.id };
	},
	{
		authKey: true,
		body: t.Object({
			email: t.String({ minLength: 3, maxLength: 320 }),
		}),
		response: {
			200: t.Object({
				ok: t.Literal(true),
				mailboxId: t.String(),
			}),
			401: ErrorResponseSchema,
		},
		detail: {
			summary: "IMAP AUTH",
			description:
				"Validate an IMAP or ManageSieve login: the password is a Reloop API key that must belong to the organization owning the active mailbox `email` and whose address scope allows it. Used by the Dovecot mail store.",
			hide: true,
		},
	},
);
