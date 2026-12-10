import { htmlToText } from "@be/campaigns/lib/campaign/audience";
import {
	campaignIdempotencyKey,
	claimRecipient,
	finishRecipient,
	releaseRecipient,
	skipPendingRecipient,
} from "@be/campaigns/lib/campaign/claim";
import { maybeCompleteCampaign } from "@be/campaigns/lib/campaign/complete";
import {
	campaignMergeVars,
	interpolate,
} from "@be/campaigns/lib/campaign/interpolate";
import {
	type SendTimeSkipReason,
	sendTimeSkipReason,
} from "@be/campaigns/lib/campaign/membership";
import { sendCampaignMail } from "@be/campaigns/lib/campaign/send-mail";
import {
	appendUnsubscribeFooter,
	campaignListHeaders,
	oneClickUnsubscribeUrl,
	resolveUnsubscribeBase,
	signPreferencesToken,
	unsubscribePageUrl,
} from "@be/campaigns/lib/campaign/unsubscribe";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { mailtoUnsubscribeUrl } from "@reloop/db/unsubscribe";
import { and, eq, sql } from "drizzle-orm";
import { log } from "evlog";

export type SendRecipientResult =
	| { outcome: "sent" | "skipped" | "failed" | "ignored" | "quota_exceeded" }
	| { outcome: "rate_limited"; retryAfterSeconds?: number };

export async function sendCampaignRecipient(
	recipientId: string,
	options: { apiKeyId?: string | null } = {},
): Promise<SendRecipientResult> {
	const recipient = await db.query.campaignRecipient.findFirst({
		where: eq(schema.campaignRecipient.id, recipientId),
	});
	if (!recipient) return { outcome: "ignored" };
	// Only `pending` rows are ours to send. `sending` belongs to another worker
	// (or is stale and reclaimed by the batch loop); the rest are final.
	if (recipient.status !== "pending") {
		if (recipient.status !== "sending") {
			await maybeCompleteCampaign(recipient.campaignId);
		}
		return { outcome: "ignored" };
	}

	const campaign = await db.query.campaign.findFirst({
		where: eq(schema.campaign.id, recipient.campaignId),
	});
	if (!campaign || campaign.status !== "sending" || campaign.deletedAt) {
		return { outcome: "ignored" };
	}

	const skip = await sendTimeSkipReason(campaign, recipient);
	if (skip) {
		await markSkipped(recipient.id, campaign.id, skip);
		await maybeCompleteCampaign(campaign.id);
		return { outcome: "skipped" };
	}

	// Atomic claim: a concurrent worker or a cancel may have changed the row
	// since we read it. Never send unless this update is the one that won.
	if (!(await claimRecipient(recipient.id))) {
		return { outcome: "ignored" };
	}

	const contact = recipient.contactId
		? await db.query.contact.findFirst({
				where: and(
					eq(schema.contact.id, recipient.contactId),
					eq(schema.contact.organizationId, campaign.organizationId),
				),
			})
		: null;

	// Per-recipient unsubscribe URLs. Only contacts on the main list carry a
	// signed token; CSV recipients without a contactId get a mailto link to
	// the sender so their unsubscribe link is never empty.
	// The base is the sender's tracking domain when enabled, else the Reloop
	// links host, so the unsubscribe domain matches the sender family.
	let unsubscribeUrl: string | null = null;
	let oneClickUrl: string | null = null;
	if (contact) {
		const token = await signPreferencesToken({
			contactId: contact.id,
			organizationId: campaign.organizationId,
		});
		const base = await resolveUnsubscribeBase({
			organizationId: campaign.organizationId,
			from: campaign.fromEmail,
		});
		unsubscribeUrl = unsubscribePageUrl(token, base);
		oneClickUrl = oneClickUnsubscribeUrl(token, base);
	}
	unsubscribeUrl ??= mailtoUnsubscribeUrl({
		from: campaign.fromEmail,
		replyTo: campaign.replyTo,
	});

	const vars = campaignMergeVars({
		email: recipient.email,
		firstName: contact?.firstName,
		lastName: contact?.lastName,
		properties: ((contact as any)?.properties as Record<string, any>) ?? null,
		unsubscribeUrl,
	});
	const subject = interpolate(campaign.subject, vars);
	// Auto-append the unsubscribe footer when the content has none, so every
	// campaign carries a working main-list unsubscribe link.
	const htmlWithFooter = unsubscribeUrl
		? appendUnsubscribeFooter(campaign.contentHtml, unsubscribeUrl)
		: campaign.contentHtml;
	const html = interpolate(htmlWithFooter, vars, { html: true });
	const text = htmlToText(html) || subject;
	const from = campaign.fromName
		? `${campaign.fromName} <${campaign.fromEmail}>`
		: campaign.fromEmail;

	const headers = campaignListHeaders({
		oneClickUrl,
		from: campaign.fromEmail,
		replyTo: campaign.replyTo,
		campaignId: campaign.id,
	});

	try {
		const result = await sendCampaignMail({
			organizationId: campaign.organizationId,
			userId: campaign.userId,
			from,
			to: recipient.email,
			subject,
			html,
			text,
			replyTo: campaign.replyTo,
			tags: [{ name: "campaign", value: campaign.id }],
			templateId: campaign.contentHtml ? null : campaign.templateId,
			headers: Object.keys(headers).length > 0 ? headers : undefined,
			apiKeyId: options.apiKeyId,
			idempotencyKey: campaignIdempotencyKey(campaign.id, recipient.id),
		});

		const recorded = await finishRecipient(recipient.id, {
			status: "sent",
			emailLogId: result.emailLogId ?? null,
		});
		// Not ours any more (should not happen once claimed): don't double count.
		if (!recorded) return { outcome: "ignored" };

		await db
			.update(schema.campaign)
			.set({
				sentCount: sql`${schema.campaign.sentCount} + 1`,
				// A send went through, so any earlier quota/rate-limit pause is over.
				lastError: null,
				updatedAt: new Date(),
			})
			.where(eq(schema.campaign.id, campaign.id));
	} catch (error) {
		const message = error instanceof Error ? error.message : String(error);
		const status = (error as { status?: number }).status;
		log.error({
			message: "Campaign recipient send failed",
			recipientId: recipient.id,
			campaignId: campaign.id,
			error: message,
			status,
		});

		if (status === 429 || status === 402) {
			// Mail refused before sending, so the recipient can go back to the queue.
			await releaseRecipient(recipient.id, message);
			await db
				.update(schema.campaign)
				.set({ lastError: message, updatedAt: new Date() })
				.where(eq(schema.campaign.id, campaign.id));
			if (status === 402) return { outcome: "quota_exceeded" };
			return {
				outcome: "rate_limited",
				retryAfterSeconds: (error as { retryAfterSeconds?: number })
					.retryAfterSeconds,
			};
		}

		if (
			!(await finishRecipient(recipient.id, {
				status: "failed",
				error: message,
			}))
		) {
			return { outcome: "ignored" };
		}
		await db
			.update(schema.campaign)
			.set({
				failedCount: sql`${schema.campaign.failedCount} + 1`,
				lastError: message,
				updatedAt: new Date(),
			})
			.where(eq(schema.campaign.id, campaign.id));
		await maybeCompleteCampaign(campaign.id);
		return { outcome: "failed" };
	}

	await maybeCompleteCampaign(campaign.id);
	return { outcome: "sent" };
}

async function markSkipped(
	recipientId: string,
	campaignId: string,
	reason: SendTimeSkipReason,
) {
	// Guarded: only count the skip if the row was still pending.
	if (!(await skipPendingRecipient(recipientId, reason))) return;
	await db
		.update(schema.campaign)
		.set({
			skippedCount: sql`${schema.campaign.skippedCount} + 1`,
			updatedAt: new Date(),
		})
		.where(eq(schema.campaign.id, campaignId));
}
