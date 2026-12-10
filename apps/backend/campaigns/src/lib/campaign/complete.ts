import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, count, eq, inArray, sql } from "drizzle-orm";

export async function maybeCompleteCampaign(campaignId: string): Promise<void> {
	const [counts] = await db
		.select({
			total: count(),
			remaining: sql<number>`count(*) filter (where ${inArray(
				schema.campaignRecipient.status,
				["pending", "sending"],
			)})`,
		})
		.from(schema.campaignRecipient)
		.where(eq(schema.campaignRecipient.campaignId, campaignId));

	// No snapshot yet (start job still pending or lost): nothing to complete.
	if (Number(counts?.total ?? 0) === 0) return;
	if (Number(counts?.remaining ?? 0) > 0) return;

	await db
		.update(schema.campaign)
		.set({
			status: "sent",
			sentAt: new Date(),
			updatedAt: new Date(),
		})
		.where(
			and(
				eq(schema.campaign.id, campaignId),
				eq(schema.campaign.status, "sending"),
			),
		);
}
