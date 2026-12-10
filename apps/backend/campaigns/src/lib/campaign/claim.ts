import { MAIL_SEND_TIMEOUT_MS } from "@be/campaigns/lib/campaign/send-mail";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, eq, lt, or, sql } from "drizzle-orm";

/**
 * Recipient state transitions for the send loop. Every write is conditional
 * on the current status so two workers (a stalled BullMQ job picked up again,
 * a resume racing a batch) and a cancel can never both act on one recipient.
 *
 *   pending ──claim──▶ sending ──finish──▶ sent | failed
 *      ▲                  │
 *      └──release (429/402, mail rejected before sending)
 */

/**
 * A row stays `sending` only while one HTTP call to mail is in flight, which
 * is capped at MAIL_SEND_TIMEOUT_MS. Anything older than this was left behind
 * by a crashed worker. Even then a resend is safe: it carries the same
 * Idempotency-Key, so mail replays the original send instead of re-sending.
 */
export const SENDING_STALE_MS = Math.max(10 * 60_000, MAIL_SEND_TIMEOUT_MS * 5);

/** Same key for every attempt at one recipient; mail dedupes per organization. */
export function campaignIdempotencyKey(
	campaignId: string,
	recipientId: string,
): string {
	return `campaign:${campaignId}:${recipientId}`;
}

/**
 * pending → sending, only while the campaign itself is still `sending`.
 * Returns false when another worker claimed it, cancel skipped it, or the
 * campaign stopped; the caller must then not send.
 */
export async function claimRecipient(recipientId: string): Promise<boolean> {
	const claimed = await db
		.update(schema.campaignRecipient)
		.set({ status: "sending", updatedAt: new Date() })
		.where(
			and(
				eq(schema.campaignRecipient.id, recipientId),
				eq(schema.campaignRecipient.status, "pending"),
				sql`exists (
					select 1 from ${schema.campaign}
					where ${schema.campaign.id} = ${schema.campaignRecipient.campaignId}
						and ${schema.campaign.status} = 'sending'
						and ${schema.campaign.deletedAt} is null
				)`,
			),
		)
		.returning({ id: schema.campaignRecipient.id });
	return claimed.length > 0;
}

/** sending → sent | failed. Returns false when the row was no longer ours. */
export async function finishRecipient(
	recipientId: string,
	values:
		| { status: "sent"; emailLogId: string | null }
		| { status: "failed"; error: string },
): Promise<boolean> {
	const updated = await db
		.update(schema.campaignRecipient)
		.set({ ...values, updatedAt: new Date() })
		.where(
			and(
				eq(schema.campaignRecipient.id, recipientId),
				eq(schema.campaignRecipient.status, "sending"),
			),
		)
		.returning({ id: schema.campaignRecipient.id });
	return updated.length > 0;
}

/** sending → pending when mail refused before sending (rate limit, quota). */
export async function releaseRecipient(
	recipientId: string,
	error: string,
): Promise<void> {
	await db
		.update(schema.campaignRecipient)
		.set({ status: "pending", error, updatedAt: new Date() })
		.where(
			and(
				eq(schema.campaignRecipient.id, recipientId),
				eq(schema.campaignRecipient.status, "sending"),
			),
		);
}

/** pending → skipped (send-time suppression / unsubscribe / left the list). */
export async function skipPendingRecipient(
	recipientId: string,
	reason: "unsubscribed" | "blocked" | "suppressed",
): Promise<boolean> {
	const updated = await db
		.update(schema.campaignRecipient)
		.set({ status: "skipped", skipReason: reason, updatedAt: new Date() })
		.where(
			and(
				eq(schema.campaignRecipient.id, recipientId),
				eq(schema.campaignRecipient.status, "pending"),
			),
		)
		.returning({ id: schema.campaignRecipient.id });
	return updated.length > 0;
}

/**
 * Put recipients a crashed worker left in `sending` back to `pending`.
 * Only rows untouched for SENDING_STALE_MS: a fresh `sending` row may belong
 * to a send still in flight on another worker (e.g. a BullMQ job whose lock
 * expired while it was busy), and resetting it would send twice.
 */
export async function reclaimStaleSending(
	campaignId: string,
	now: Date = new Date(),
): Promise<number> {
	const cutoff = new Date(now.getTime() - SENDING_STALE_MS);
	const rows = await db
		.update(schema.campaignRecipient)
		.set({ status: "pending", updatedAt: now })
		.where(
			and(
				eq(schema.campaignRecipient.campaignId, campaignId),
				eq(schema.campaignRecipient.status, "sending"),
				lt(schema.campaignRecipient.updatedAt, cutoff),
			),
		)
		.returning({ id: schema.campaignRecipient.id });
	return rows.length;
}

/**
 * On cancel: skip everything not yet handed to mail. In-flight rows (fresh
 * `sending`) are left to finish so they are recorded as what they really
 * were (sent or failed); stale ones are skipped since no worker owns them.
 */
export async function skipUnsentForCancel(
	campaignId: string,
	now: Date = new Date(),
): Promise<number> {
	const cutoff = new Date(now.getTime() - SENDING_STALE_MS);
	const rows = await db
		.update(schema.campaignRecipient)
		.set({ status: "skipped", skipReason: "cancelled", updatedAt: now })
		.where(
			and(
				eq(schema.campaignRecipient.campaignId, campaignId),
				or(
					eq(schema.campaignRecipient.status, "pending"),
					and(
						eq(schema.campaignRecipient.status, "sending"),
						lt(schema.campaignRecipient.updatedAt, cutoff),
					),
				),
			),
		)
		.returning({ id: schema.campaignRecipient.id });
	return rows.length;
}
