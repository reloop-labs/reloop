import { skipReasonForContact } from "@be/campaigns/lib/campaign/audience";
import { db } from "@reloop/db/client";
import type { Campaign } from "@reloop/db/schema";
import * as schema from "@reloop/db/schema";
import { and, eq, isNull } from "drizzle-orm";

export type SendTimeSkipReason = "unsubscribed" | "blocked" | "suppressed";

/**
 * Re-check, right before sending, everything the audience snapshot checked.
 * A campaign can run for hours (40 recipients a minute) after its snapshot,
 * so someone who unsubscribed, left the group/channel, was deleted or got
 * suppressed in the meantime must not be emailed.
 */
export async function sendTimeSkipReason(
	campaign: Pick<
		Campaign,
		"organizationId" | "audienceType" | "audienceTargetId"
	>,
	recipient: { email: string; contactId: string | null },
): Promise<SendTimeSkipReason | null> {
	const organizationId = campaign.organizationId;

	// Contact state by address, org-scoped. Blocks and auto-suppression apply
	// even to a soft-deleted contact (the address stays undeliverable); an
	// unsubscribe applies whenever a live contact exists, which also covers a
	// CSV recipient who became an unsubscribed contact after the snapshot.
	const byEmail = await db
		.select({
			id: schema.contact.id,
			status: schema.contact.status,
			suppressionReason: schema.contact.suppressionReason,
			deletedAt: schema.contact.deletedAt,
		})
		.from(schema.contact)
		.where(
			and(
				eq(schema.contact.organizationId, organizationId),
				eq(schema.contact.email, recipient.email.trim().toLowerCase()),
			),
		)
		.limit(8);
	if (byEmail.some((c) => c.status === "blocked")) return "blocked";
	if (byEmail.some((c) => c.suppressionReason)) return "suppressed";
	for (const contact of byEmail) {
		if (contact.deletedAt) continue;
		const reason = skipReasonForContact(contact);
		if (reason) return reason;
	}

	if (campaign.audienceType === "csv") return null;

	// List audiences (all / group / channel) only ever email contacts. The
	// contact_id FK is ON DELETE SET NULL, so a missing id means the contact
	// was hard-deleted after the snapshot.
	const contactId = recipient.contactId;
	if (!contactId) return "unsubscribed";
	const contact = await db.query.contact.findFirst({
		where: and(
			eq(schema.contact.id, contactId),
			eq(schema.contact.organizationId, organizationId),
		),
		columns: { status: true, suppressionReason: true, deletedAt: true },
	});
	if (!contact) return "unsubscribed";
	const contactReason = skipReasonForContact(contact);
	if (contactReason) return contactReason;

	if (campaign.audienceType === "group") {
		if (!campaign.audienceTargetId) return "unsubscribed";
		const [member] = await db
			.select({ id: schema.contactGroup.id })
			.from(schema.contactGroup)
			.innerJoin(schema.group, eq(schema.group.id, schema.contactGroup.groupId))
			.where(
				and(
					eq(schema.contactGroup.contactId, contactId),
					eq(schema.contactGroup.groupId, campaign.audienceTargetId),
					eq(schema.contactGroup.organizationId, organizationId),
					isNull(schema.contactGroup.deletedAt),
					eq(schema.group.organizationId, organizationId),
					isNull(schema.group.deletedAt),
				),
			)
			.limit(1);
		return member ? null : "unsubscribed";
	}

	if (campaign.audienceType === "channel") {
		if (!campaign.audienceTargetId) return "unsubscribed";
		const [subscription] = await db
			.select({ id: schema.channelSubscription.id })
			.from(schema.channelSubscription)
			.innerJoin(
				schema.channel,
				eq(schema.channel.id, schema.channelSubscription.channelId),
			)
			.where(
				and(
					eq(schema.channelSubscription.contactId, contactId),
					eq(schema.channelSubscription.channelId, campaign.audienceTargetId),
					eq(schema.channelSubscription.organizationId, organizationId),
					eq(schema.channelSubscription.status, "enrolled"),
					isNull(schema.channelSubscription.deletedAt),
					eq(schema.channel.organizationId, organizationId),
					isNull(schema.channel.deletedAt),
				),
			)
			.limit(1);
		return subscription ? null : "unsubscribed";
	}

	return null;
}
