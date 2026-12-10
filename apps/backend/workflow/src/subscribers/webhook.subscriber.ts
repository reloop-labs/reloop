import { dispatchWebhookEvent } from "@be/workflow/lib/webhook-dispatcher";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { WEBHOOK_DISPATCHER_QUEUE_GROUP } from "@reloop/webhook-delivery";
import {
	buildApiKeyWebhookData,
	buildContactGroupWebhookData,
	buildContactWebhookData,
	buildDomainWebhookData,
	buildEmailWebhookData,
	buildInboundEmailWebhookData,
	type EmailWebhookData,
	statusForEmailWebhookType,
} from "@reloop/webhook-events";
import { eq } from "drizzle-orm";
import { log } from "evlog";

function emailDataFromLog(
	email: typeof schema.emailLog.$inferSelect,
	options?: {
		error?: EmailWebhookData["error"];
		/** Override status so we don't race the logs Kumo subscriber. */
		status?: string;
		url?: string;
	},
): EmailWebhookData {
	return buildEmailWebhookData({
		emailId: email.id,
		from: email.fromEmail,
		to: email.toEmails,
		subject: email.subject ?? null,
		status: options?.status ?? email.status,
		error: options?.error,
		url: options?.url,
	});
}

/*
 * Bus payloads name an organization, but anything that can publish on NATS
 * could name any organization. Webhooks deliver to the organization that owns
 * the referenced row, so it is checked against the database before dispatch
 * and a mismatch is dropped.
 */

function logOrgMismatch(event: string, id: string, claimed: string): void {
	log.warn({
		message: "Bus event organization doesn't own the referenced row — dropped",
		event,
		id,
		claimedOrganizationId: claimed,
	});
}

/** The email log an email event refers to, if it belongs to that org. */
export async function emailLogForEvent(
	event: string,
	emailLogId: string,
	organizationId: string,
): Promise<typeof schema.emailLog.$inferSelect | null> {
	const email = await db.query.emailLog.findFirst({
		where: eq(schema.emailLog.id, emailLogId),
	});
	if (!email) {
		log.warn({
			message: "Email log not found for webhook dispatch",
			event,
			emailLogId,
		});
		return null;
	}
	if (email.organizationId !== organizationId) {
		logOrgMismatch(event, emailLogId, organizationId);
		return null;
	}
	return email;
}

/** Webhook data for a domain event; null unless the org owns the domain. */
export async function domainDataFromBus(
	event: string,
	payload: { domainId: string; domain: string; organizationId: string },
): Promise<ReturnType<typeof buildDomainWebhookData> | null> {
	// Domains are soft-deleted, so the row outlives domain.delete too.
	const row = await db.query.domain.findFirst({
		where: eq(schema.domain.id, payload.domainId),
		columns: { id: true, domain: true, status: true, organizationId: true },
	});
	if (!row || row.organizationId !== payload.organizationId) {
		logOrgMismatch(event, payload.domainId, payload.organizationId);
		return null;
	}
	return buildDomainWebhookData({
		id: row.id,
		name: row.domain,
		status: row.status ?? null,
	});
}

/**
 * Org check for rows that may be hard-deleted before the event arrives
 * (contacts, groups, API keys): a row owned by another org is a mismatch;
 * a missing row is only accepted for the delete event itself.
 */
export async function ownedByOrg(
	kind: "contact" | "group" | "apikey",
	id: string,
	organizationId: string,
	opts: { isDelete: boolean },
): Promise<boolean> {
	const table =
		kind === "contact"
			? schema.contact
			: kind === "group"
				? schema.group
				: schema.apikey;
	const [row] = await db
		.select({ organizationId: table.organizationId })
		.from(table)
		.where(eq(table.id, id))
		.limit(1);
	const ok = row ? row.organizationId === organizationId : opts.isDelete;
	if (!ok) logOrgMismatch(kind, id, organizationId);
	return ok;
}

export async function initWebhookSubscribers() {
	const queue = { queue: WEBHOOK_DISPATCHER_QUEUE_GROUP };

	// Manual / test triggers from be-webhook control plane
	await bus.subscribe(
		BusEvent.WEBHOOK_TRIGGERED,
		async (payload) => {
			log.info({
				message: "Received webhook.triggered (manual/test)",
				event: payload.event,
				organizationId: payload.organizationId,
			});

			if (!payload.organizationId) {
				log.warn({
					message: "webhook.triggered missing organizationId — skipped",
					event: payload.event,
				});
				return;
			}

			await dispatchWebhookEvent({
				type: payload.event,
				data: payload.payload ?? {},
				organizationId: payload.organizationId,
				source: "manual",
				userId: payload.userId,
			});
		},
		queue,
	);

	// ── Domain lifecycle ─────────────────────────────────────────────────
	await bus.subscribe(
		BusEvent.DOMAIN_CREATED,
		async (payload) => {
			const data = await domainDataFromBus("domain.create", payload);
			if (!data) return;
			await dispatchWebhookEvent({
				type: "domain.create",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "domain",
				idempotencyKey: `${payload.organizationId}:domain.create:${payload.domainId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.DOMAIN_UPDATED,
		async (payload) => {
			const data = await domainDataFromBus("domain.update", payload);
			if (!data) return;
			await dispatchWebhookEvent({
				type: "domain.update",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "domain",
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.DOMAIN_DELETED,
		async (payload) => {
			const data = await domainDataFromBus("domain.delete", payload);
			if (!data) return;
			await dispatchWebhookEvent({
				type: "domain.delete",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "domain",
				idempotencyKey: `${payload.organizationId}:domain.delete:${payload.domainId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.DOMAIN_UNDELETED,
		async (payload) => {
			const data = await domainDataFromBus("domain.undelete", payload);
			if (!data) return;
			await dispatchWebhookEvent({
				type: "domain.undelete",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "domain",
				idempotencyKey: `${payload.organizationId}:domain.undelete:${payload.domainId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.DOMAIN_VERIFIED,
		async (payload) => {
			const data = await domainDataFromBus("domain.verify", payload);
			if (!data) return;
			// Verification always lands the domain in active when the event fires.
			const verified = buildDomainWebhookData({
				id: data.id,
				name: data.name,
				status: data.status ?? "active",
			});
			await dispatchWebhookEvent({
				type: "domain.verify",
				data: verified as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "domain",
				idempotencyKey: `${payload.organizationId}:domain.verify:${payload.domainId}`,
			});
		},
		queue,
	);

	// ── API key lifecycle ────────────────────────────────────────────────
	await bus.subscribe(
		BusEvent.API_KEY_CREATED,
		async (payload) => {
			if (
				!(await ownedByOrg(
					"apikey",
					payload.api_key_id,
					payload.organizationId,
					{
						isDelete: false,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "api-key.create",
				data: buildApiKeyWebhookData({
					apiKeyId: payload.api_key_id,
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "api-key",
				idempotencyKey: `${payload.organizationId}:api-key.create:${payload.api_key_id}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.API_KEY_UPDATED,
		async (payload) => {
			if (
				!(await ownedByOrg(
					"apikey",
					payload.api_key_id,
					payload.organizationId,
					{
						isDelete: false,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "api-key.update",
				data: buildApiKeyWebhookData({
					apiKeyId: payload.api_key_id,
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "api-key",
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.API_KEY_DELETED,
		async (payload) => {
			if (
				!(await ownedByOrg(
					"apikey",
					payload.api_key_id,
					payload.organizationId,
					{
						isDelete: true,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "api-key.delete",
				data: buildApiKeyWebhookData({
					apiKeyId: payload.api_key_id,
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "api-key",
				idempotencyKey: `${payload.organizationId}:api-key.delete:${payload.api_key_id}`,
			});
		},
		queue,
	);

	// Soft revoke (disable) → api-key.revoke
	await bus.subscribe(
		BusEvent.API_KEY_DISABLED,
		async (payload) => {
			if (
				!(await ownedByOrg(
					"apikey",
					payload.api_key_id,
					payload.organizationId,
					{
						isDelete: false,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "api-key.revoke",
				data: buildApiKeyWebhookData({
					apiKeyId: payload.api_key_id,
					status: "disabled",
					action: "revoked",
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "api-key",
				idempotencyKey: `${payload.organizationId}:api-key.revoke:${payload.api_key_id}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.API_KEY_ENABLED,
		async (payload) => {
			if (
				!(await ownedByOrg(
					"apikey",
					payload.api_key_id,
					payload.organizationId,
					{
						isDelete: false,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "api-key.update",
				data: buildApiKeyWebhookData({
					apiKeyId: payload.api_key_id,
					status: "enabled",
					action: "enabled",
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "api-key",
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.API_KEY_ROTATED,
		async (payload) => {
			if (
				!(await ownedByOrg(
					"apikey",
					payload.api_key_id,
					payload.organizationId,
					{
						isDelete: false,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "api-key.update",
				data: buildApiKeyWebhookData({
					apiKeyId: payload.api_key_id,
					action: "rotated",
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "api-key",
			});
		},
		queue,
	);

	// ── Contact lifecycle ────────────────────────────────────────────────
	async function dispatchContactLifecycle(
		type: string,
		payload: {
			organizationId: string;
			contactId: string;
			email: string;
			firstName?: string | null;
			lastName?: string | null;
			status: string;
		},
		idempotent: boolean,
	) {
		const owned = await ownedByOrg(
			"contact",
			payload.contactId,
			payload.organizationId,
			{ isDelete: type === "contact.delete" },
		);
		if (!owned) return;
		await dispatchWebhookEvent({
			type,
			data: buildContactWebhookData({
				id: payload.contactId,
				email: payload.email,
				firstName: payload.firstName,
				lastName: payload.lastName,
				status: payload.status,
			}) as unknown as Record<string, unknown>,
			organizationId: payload.organizationId,
			source: "contact",
			idempotencyKey: idempotent
				? `${payload.organizationId}:${type}:${payload.contactId}`
				: undefined,
		});
	}

	await bus.subscribe(
		BusEvent.CONTACT_CREATED,
		async (payload) => {
			await dispatchContactLifecycle("contact.create", payload, true);
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.CONTACT_UPDATED,
		async (payload) => {
			await dispatchContactLifecycle("contact.update", payload, false);
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.CONTACT_DELETED,
		async (payload) => {
			await dispatchContactLifecycle("contact.delete", payload, true);
		},
		queue,
	);

	// Status transitions can repeat (re-subscribe, re-block).
	await bus.subscribe(
		BusEvent.CONTACT_SUBSCRIBED,
		async (payload) => {
			await dispatchContactLifecycle("contact.subscribed", payload, false);
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.CONTACT_UNSUBSCRIBED,
		async (payload) => {
			await dispatchContactLifecycle("contact.unsubscribed", payload, false);
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.CONTACT_BLOCKED,
		async (payload) => {
			await dispatchContactLifecycle("contact.blocked", payload, false);
		},
		queue,
	);

	// Auto-created contacts (from outbound send) → contact.create when brand-new
	await bus.subscribe(
		BusEvent.CONTACT_AUTO_CREATED,
		async (payload) => {
			if (!payload.created) return;
			if (
				!(await ownedByOrg(
					"contact",
					payload.contactId,
					payload.organizationId,
					{
						isDelete: false,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "contact.create",
				data: buildContactWebhookData({
					id: payload.contactId,
					email: payload.email,
					status: "subscribed",
					source: "auto",
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "contact",
				idempotencyKey: `${payload.organizationId}:contact.create:${payload.contactId}`,
			});
		},
		queue,
	);

	// Deliverability suppressions → contact.blocked when contact was suppressed
	await bus.subscribe(
		BusEvent.CONTACT_DELIVERABILITY_UPDATED,
		async (payload) => {
			if (!payload.suppressed) return;
			if (
				!(await ownedByOrg(
					"contact",
					payload.contactId,
					payload.organizationId,
					{
						isDelete: false,
					},
				))
			)
				return;
			await dispatchWebhookEvent({
				type: "contact.blocked",
				data: buildContactWebhookData({
					id: payload.contactId,
					email: payload.email,
					status: "blocked",
					deliverability: payload.deliverability,
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "contact",
				idempotencyKey: `${payload.organizationId}:contact.blocked:${payload.contactId}:${payload.emailLogId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.CONTACT_GROUP_CREATED,
		async (payload) => {
			if (
				!(await ownedByOrg("group", payload.groupId, payload.organizationId, {
					isDelete: false,
				}))
			)
				return;
			await dispatchWebhookEvent({
				type: "contact.group.create",
				data: buildContactGroupWebhookData({
					id: payload.groupId,
					name: payload.name,
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "contact",
				idempotencyKey: `${payload.organizationId}:contact.group.create:${payload.groupId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.CONTACT_GROUP_UPDATED,
		async (payload) => {
			if (
				!(await ownedByOrg("group", payload.groupId, payload.organizationId, {
					isDelete: false,
				}))
			)
				return;
			await dispatchWebhookEvent({
				type: "contact.group.update",
				data: buildContactGroupWebhookData({
					id: payload.groupId,
					name: payload.name,
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "contact",
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.CONTACT_GROUP_DELETED,
		async (payload) => {
			if (
				!(await ownedByOrg("group", payload.groupId, payload.organizationId, {
					isDelete: true,
				}))
			)
				return;
			await dispatchWebhookEvent({
				type: "contact.group.delete",
				data: buildContactGroupWebhookData({
					id: payload.groupId,
					name: payload.name,
				}) as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "contact",
				idempotencyKey: `${payload.organizationId}:contact.group.delete:${payload.groupId}`,
			});
		},
		queue,
	);

	// ── Email lifecycle ──────────────────────────────────────────────────
	await bus.subscribe(
		BusEvent.EMAIL_SENT,
		async (payload) => {
			log.info({
				message: "Received email.sent — dispatching webhooks",
				emailLogId: payload.emailLogId,
				organizationId: payload.organizationId,
			});

			const email = await emailLogForEvent(
				"email.sent",
				payload.emailLogId,
				payload.organizationId,
			);
			if (!email) return;

			const data = emailDataFromLog(email, { status: "sent" });
			await dispatchWebhookEvent({
				type: "email.sent",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "email",
				idempotencyKey: `${payload.organizationId}:email.sent:${email.id}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.EMAIL_SCHEDULED,
		async (payload) => {
			log.info({
				message: "Received email.scheduled — dispatching webhooks",
				emailLogId: payload.emailLogId,
				organizationId: payload.organizationId,
				scheduledAt: payload.scheduledAt,
			});

			const email = await emailLogForEvent(
				"email.scheduled",
				payload.emailLogId,
				payload.organizationId,
			);
			if (!email) return;

			const data = emailDataFromLog(email, {
				status: "scheduled",
			});
			// scheduled_at is part of the public contract for this event only.
			const withSchedule = {
				...data,
				scheduled_at: payload.scheduledAt,
			};
			await dispatchWebhookEvent({
				type: "email.scheduled",
				data: withSchedule as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "email",
				idempotencyKey: `${payload.organizationId}:email.scheduled:${email.id}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.EMAIL_OPENED,
		async (payload) => {
			const email = await emailLogForEvent(
				"email.opened",
				payload.emailLogId,
				payload.organizationId,
			);
			if (!email) return;

			const data = emailDataFromLog(email);
			await dispatchWebhookEvent({
				type: "email.opened",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "tracking",
				idempotencyKey: `${payload.organizationId}:email.opened:${payload.emailEventId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.EMAIL_CLICKED,
		async (payload) => {
			const email = await emailLogForEvent(
				"email.clicked",
				payload.emailLogId,
				payload.organizationId,
			);
			if (!email) return;

			const data = emailDataFromLog(email, { url: payload.url });
			await dispatchWebhookEvent({
				type: "email.clicked",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "tracking",
				idempotencyKey: `${payload.organizationId}:email.clicked:${payload.emailEventId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.EMAIL_FAILED,
		async (payload) => {
			const email = await emailLogForEvent(
				"email.failed",
				payload.emailLogId,
				payload.organizationId,
			);
			if (!email) return;

			const data = emailDataFromLog(email, {
				status: "failed",
				error: { message: payload.errorMessage },
			});
			await dispatchWebhookEvent({
				type: "email.failed",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "email",
				idempotencyKey: `${payload.organizationId}:email.failed:${email.id}`,
			});
		},
		queue,
	);

	// Inbound mailbox receive → email.received
	await bus.subscribe(
		BusEvent.INBOUND_EMAIL_RECEIVED,
		async (payload) => {
			const data = buildInboundEmailWebhookData({
				emailId: payload.inboundEmailId,
				mailboxId: payload.mailboxId,
				from: payload.fromEmail,
				fromName: payload.fromName,
				to: payload.toEmails,
				cc: payload.ccEmails,
				subject: payload.subject,
				threadId: payload.threadId,
				hasAttachments: payload.hasAttachments,
				isSpam: payload.isSpam,
				messageId: payload.messageId,
			});
			await dispatchWebhookEvent({
				type: "email.received",
				data: data as unknown as Record<string, unknown>,
				organizationId: payload.organizationId,
				source: "inbox",
				idempotencyKey: `${payload.organizationId}:email.received:${payload.inboundEmailId}`,
			});
		},
		queue,
	);

	await bus.subscribe(
		BusEvent.KUMOMTA_EVENT,
		async (event) => {
			let webhookType: string | null = null;
			if (event.type === "Delivery") {
				webhookType = "email.delivered";
			} else if (
				event.type === "Bounce" ||
				event.type === "AdminBounce" ||
				event.type === "OOB"
			) {
				webhookType = "email.bounced";
			} else if (event.type === "TransientFailure") {
				webhookType = "email.delivery_delayed";
			} else if (event.type === "Feedback") {
				webhookType = "email.complained";
			} else if (event.type === "Expiration") {
				webhookType = "email.failed";
			}

			if (!webhookType) return;

			let emailLogId =
				event.headers?.["X-Email-Log-ID"] || event.meta?.["X-Email-Log-ID"];

			if (!emailLogId || typeof emailLogId !== "string") {
				const logEntry = await db.query.emailLog.findFirst({
					where: eq(schema.emailLog.providerMessageId, event.id),
					columns: { id: true },
				});
				if (logEntry) emailLogId = logEntry.id;
			}

			if (!emailLogId || typeof emailLogId !== "string") return;

			const email = await db.query.emailLog.findFirst({
				where: eq(schema.emailLog.id, emailLogId),
			});

			if (!email?.organizationId) return;

			log.info({
				message: `KumoMTA ${event.type} → ${webhookType}`,
				emailLogId,
				organizationId: email.organizationId,
			});

			let error: EmailWebhookData["error"] | undefined;
			if (
				webhookType === "email.bounced" ||
				webhookType === "email.complained" ||
				webhookType === "email.delivery_delayed" ||
				webhookType === "email.failed"
			) {
				error = {
					code: event.response?.code,
					message:
						event.response?.content ||
						event.bounce_classification ||
						(webhookType === "email.failed"
							? "Message expired"
							: "Delivery failed"),
				};
			}

			const data = emailDataFromLog(email, {
				error,
				status: statusForEmailWebhookType(webhookType),
			});
			const sourceKey = `${email.organizationId}:${webhookType}:${email.id}:${event.type}:${event.id}`;

			await dispatchWebhookEvent({
				type: webhookType,
				data: data as unknown as Record<string, unknown>,
				organizationId: email.organizationId,
				source: "kumomta",
				idempotencyKey: sourceKey,
			});
		},
		queue,
	);
}
