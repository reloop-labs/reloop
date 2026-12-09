import { cron } from "@elysiajs/cron";
import { db } from "@reloop/db/client";
import { organization, orgSendingBlock } from "@reloop/db/schema";
import { and, eq, gt, isNull, like, notExists, sql } from "drizzle-orm";
import { log } from "evlog";

/** Prefix of the reason reputation.subscriber writes when it pauses a domain. */
export const AUTO_REPUTATION_REASON_PREFIX = "Sending paused for ";

/**
 * reputation.subscriber flags the org as suspect when it pauses a domain, but
 * the pause itself expires on its own. Clear the flag once no pause is active
 * so the admin badge doesn't outlive the cooldown. Only flags the subscriber
 * set are cleared; manual flags (other reason or category) are left alone.
 */
export async function clearExpiredReputationSuspects(
	now: Date = new Date(),
): Promise<string[]> {
	const cleared = await db
		.update(organization)
		.set({
			isSuspect: false,
			suspectReason: null,
			suspectSeverity: null,
			suspectCategory: null,
			suspectUpdatedAt: now,
			updatedAt: now,
		})
		.where(
			and(
				eq(organization.isSuspect, true),
				eq(organization.suspectCategory, "reputation"),
				like(organization.suspectReason, `${AUTO_REPUTATION_REASON_PREFIX}%`),
				notExists(
					db
						.select({ one: sql`1` })
						.from(orgSendingBlock)
						.where(
							and(
								eq(orgSendingBlock.organizationId, organization.id),
								isNull(orgSendingBlock.releasedAt),
								gt(orgSendingBlock.expiresAt, now),
							),
						),
				),
			),
		)
		.returning({ id: organization.id });

	return cleared.map((row) => row.id);
}

export const clearReputationSuspectsCron = cron({
	name: "clear-reputation-suspects",
	pattern: "*/5 * * * *",
	async run() {
		try {
			const ids = await clearExpiredReputationSuspects();
			if (ids.length > 0) {
				log.info({
					organizationIds: ids,
					message: `Cleared reputation suspect flag on ${ids.length} org(s) after cooldown`,
				});
			}
		} catch (error) {
			log.error({
				error: error instanceof Error ? error.message : String(error),
				message: "Failed to clear expired reputation suspect flags",
			});
		}
	},
});
