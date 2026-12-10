import { campaignsConfig } from "@be/campaigns/campaigns.config";
import { CampaignErrors } from "@be/campaigns/error/campaign.error";
import {
	htmlToText,
	normalizeCsvEmails,
} from "@be/campaigns/lib/campaign/audience";
import { skipUnsentForCancel } from "@be/campaigns/lib/campaign/claim";
import {
	resumeCampaignSend,
	scheduleCampaignStart,
} from "@be/campaigns/lib/campaign/dispatch";
import {
	campaignMergeVars,
	interpolate,
} from "@be/campaigns/lib/campaign/interpolate";
import { assertVerifiedFromDomain } from "@be/campaigns/lib/campaign/resolve-audience";
import {
	assertFromInScope,
	campaignFromInScope,
	campaignScopeFilter,
	loadCallerScope,
} from "@be/campaigns/lib/campaign/scope";
import { sendCampaignMail } from "@be/campaigns/lib/campaign/send-mail";
import { previewAudienceCount } from "@be/campaigns/lib/campaign/snapshot";
import {
	type CampaignStatus,
	canCancel,
	canDelete,
	canEdit,
	canResume,
	canSchedule,
	canSend,
} from "@be/campaigns/lib/campaign/status";
import {
	cancelCampaignJobs,
	enqueueCampaignStart,
} from "@be/campaigns/queues/campaign.queue";
import {
	toCampaignResponse,
	toRecipientResponse,
} from "@be/campaigns/routes/campaign/campaign.mappers";
import type { ApiKeyScope } from "@reloop/db/api-key-scope";
import { db } from "@reloop/db/client";
import {
	afterCursor,
	cursorOrderBy,
	decodeCursor,
	toCursorPage,
} from "@reloop/db/pagination";
import * as schema from "@reloop/db/schema";
import {
	and,
	desc,
	eq,
	exists,
	ilike,
	inArray,
	isNotNull,
	isNull,
	ne,
	or,
	type SQL,
	sql,
} from "drizzle-orm";
import { createError } from "evlog";

/** Statuses in which a campaign can still be edited or (re)scheduled. */
const EDITABLE_STATUSES: CampaignStatus[] = ["draft", "scheduled"];

/**
 * Load a campaign in the caller's organization. A restricted API key only
 * sees campaigns whose from address is inside its scope; others look like
 * they don't exist (404), so the key can't read their content or recipients.
 */
async function requireCampaign(
	id: string,
	organizationId: string,
	scope: ApiKeyScope | null = null,
) {
	const row = await db.query.campaign.findFirst({
		where: and(
			eq(schema.campaign.id, id),
			eq(schema.campaign.organizationId, organizationId),
			isNull(schema.campaign.deletedAt),
		),
	});
	if (!row || !campaignFromInScope(scope, row.fromEmail)) {
		throw CampaignErrors.notFound(id);
	}
	return row;
}

/** Org-scoped so another organization's template name never leaks. */
async function templateNameFor(
	templateId: string | null | undefined,
	organizationId: string,
) {
	if (!templateId) return undefined;
	const tmpl = await db.query.template.findFirst({
		where: and(
			eq(schema.template.id, templateId),
			eq(schema.template.organizationId, organizationId),
		),
		columns: { name: true },
	});
	return tmpl?.name;
}

/** A campaign may only reference a template of its own organization. */
async function assertTemplateInOrg(
	templateId: string | null | undefined,
	organizationId: string,
) {
	if (!templateId) return;
	if ((await templateNameFor(templateId, organizationId)) === undefined) {
		throw createError({
			status: 400,
			message: "Template not found",
			why: `Template "${templateId}" does not exist in this organization.`,
			fix: "Pass the id of a template from this organization, or omit templateId.",
		});
	}
}

export async function createCampaignController(params: {
	apiKeyId?: string;
	organizationId: string;
	userId: string;
	body: {
		name: string;
		subject?: string;
		previewText?: string;
		fromName?: string;
		fromEmail?: string;
		replyTo?: string;
		audienceType: "all" | "group" | "channel" | "csv";
		audienceTargetId?: string;
		audienceTargetName?: string;
		templateId?: string;
		content?: unknown[];
		contentHtml?: string;
		csvEmails?: string[];
		scheduledAt?: string;
		sendImmediately?: boolean;
	};
}) {
	const { organizationId, userId, body } = params;
	const sendImmediately = Boolean(body.sendImmediately);
	if (!body.name.trim()) throw CampaignErrors.nameRequired();
	// Subject + From may be empty on drafts — enforced at send/schedule time.
	const subject = body.subject?.trim() ?? "";
	const fromName = body.fromName?.trim() ?? "";
	const fromEmail = body.fromEmail?.trim() ?? "";
	// A restricted key may only create campaigns it is allowed to send, even
	// as drafts, since it can only see campaigns inside its scope.
	const scope = await loadCallerScope(params.apiKeyId);
	assertFromInScope(scope, fromEmail);
	await assertTemplateInOrg(body.templateId, organizationId);
	if (sendImmediately || body.scheduledAt) {
		if (!subject) throw CampaignErrors.subjectRequired();
		await assertVerifiedFromDomain(organizationId, fromEmail);
	}

	const csvEmails = normalizeCsvEmails(body.csvEmails ?? []);
	if (body.audienceType === "csv" && csvEmails.length === 0) {
		throw CampaignErrors.invalidAudience("CSV audience has no valid emails.");
	}
	if (
		(body.audienceType === "group" || body.audienceType === "channel") &&
		!body.audienceTargetId
	) {
		throw CampaignErrors.invalidAudience(
			`A ${body.audienceType} id is required.`,
		);
	}

	let scheduledAt: Date | undefined;
	if (body.scheduledAt && !sendImmediately) {
		scheduledAt = new Date(body.scheduledAt);
		if (
			Number.isNaN(scheduledAt.getTime()) ||
			scheduledAt.getTime() <= Date.now()
		) {
			throw CampaignErrors.invalidSchedule();
		}
	}

	const [created] = await db
		.insert(schema.campaign)
		.values({
			organizationId,
			userId,
			name: body.name.trim(),
			subject,
			previewText: body.previewText?.trim() || null,
			fromName,
			fromEmail,
			replyTo: body.replyTo?.trim() || null,
			audienceType: body.audienceType,
			audienceTargetId: body.audienceTargetId || null,
			audienceTargetName: body.audienceTargetName || null,
			csvEmails,
			templateId: body.templateId || null,
			content: body.content ?? [],
			contentHtml: body.contentHtml ?? "",
			status: sendImmediately ? "sending" : scheduledAt ? "scheduled" : "draft",
			scheduledAt: scheduledAt ?? null,
		})
		.returning();

	if (!created) throw CampaignErrors.notFound("unknown");

	if (sendImmediately) {
		await enqueueCampaignStart({
			campaignId: created.id,
			organizationId,
			apiKeyId: params.apiKeyId,
		});
	} else if (scheduledAt) {
		const row = await requireCampaign(created.id, organizationId);
		await previewAudienceCount(row);
		await scheduleCampaignStart({
			campaignId: created.id,
			organizationId,
			scheduledAt,
			apiKeyId: params.apiKeyId,
		});
	}

	const fresh = await requireCampaign(created.id, organizationId);
	return toCampaignResponse(
		fresh,
		await templateNameFor(fresh.templateId, organizationId),
	);
}

export async function listCampaignsController(params: {
	apiKeyId?: string;
	organizationId: string;
	page?: number;
	limit?: number;
	search?: string;
	/** One status or a comma-separated list. */
	status?: string;
	cursor?: string;
}) {
	const page = Math.max(1, params.page ?? 1);
	const limit = Math.min(
		params.limit ?? campaignsConfig.constants.defaultPageSize,
		campaignsConfig.constants.maxPageSize,
	);
	// With a cursor, pagination is keyset-based and `page` is ignored.
	const position = params.cursor ? decodeCursor(params.cursor) : null;
	const offset = position ? 0 : (page - 1) * limit;
	const filters: SQL[] = [
		eq(schema.campaign.organizationId, params.organizationId),
		isNull(schema.campaign.deletedAt),
	];
	const scopeFilter = campaignScopeFilter(
		await loadCallerScope(params.apiKeyId),
	);
	if (scopeFilter) filters.push(scopeFilter);
	const statuses = [
		...new Set(params.status?.split(",").filter(Boolean) ?? []),
	] as CampaignStatus[];
	if (statuses.length > 0) {
		filters.push(inArray(schema.campaign.status, statuses));
	}
	if (params.search?.trim()) {
		const q = `%${params.search.trim().replace(/[%_\\]/g, "\\$&")}%`;
		const searchMatch = or(
			ilike(schema.campaign.name, q),
			ilike(schema.campaign.subject, q),
			ilike(schema.campaign.audienceTargetName, q),
		);
		if (searchMatch) filters.push(searchMatch);
	}

	const where = and(...filters);
	const [rows, totalRow] = await Promise.all([
		db
			.select()
			.from(schema.campaign)
			.where(
				position ? and(where, afterCursor(schema.campaign, position)) : where,
			)
			.orderBy(...cursorOrderBy(schema.campaign))
			.limit(limit + 1)
			.offset(offset),
		db
			.select({ value: sql<number>`count(*)` })
			.from(schema.campaign)
			.where(where),
	]);

	const { items, hasMore, nextCursor } = toCursorPage(rows, limit);

	return {
		campaigns: items.map((row) => toCampaignResponse(row)),
		total: Number(totalRow[0]?.value ?? 0),
		page,
		limit,
		hasMore,
		nextCursor,
	};
}

export async function getCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
}) {
	const row = await requireCampaign(
		params.id,
		params.organizationId,
		await loadCallerScope(params.apiKeyId),
	);
	return toCampaignResponse(
		row,
		await templateNameFor(row.templateId, params.organizationId),
	);
}

export async function updateCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
	body: {
		name?: string;
		subject?: string;
		previewText?: string;
		fromName?: string;
		fromEmail?: string;
		replyTo?: string;
		audienceType?: "all" | "group" | "channel" | "csv";
		audienceTargetId?: string;
		audienceTargetName?: string;
		templateId?: string;
		content?: unknown[];
		contentHtml?: string;
		csvEmails?: string[];
	};
}) {
	const scope = await loadCallerScope(params.apiKeyId);
	const row = await requireCampaign(params.id, params.organizationId, scope);
	if (!canEdit(row.status)) throw CampaignErrors.notDraft(row.id);
	if (params.body.fromEmail != null) {
		assertFromInScope(scope, params.body.fromEmail);
	}
	if (params.body.fromEmail) {
		await assertVerifiedFromDomain(
			params.organizationId,
			params.body.fromEmail,
		);
	}
	await assertTemplateInOrg(params.body.templateId, params.organizationId);

	const [updated] = await db
		.update(schema.campaign)
		.set({
			...(params.body.name != null ? { name: params.body.name.trim() } : {}),
			...(params.body.subject != null
				? { subject: params.body.subject.trim() }
				: {}),
			...(params.body.previewText !== undefined
				? { previewText: params.body.previewText.trim() || null }
				: {}),
			...(params.body.fromName != null
				? { fromName: params.body.fromName.trim() }
				: {}),
			...(params.body.fromEmail != null
				? { fromEmail: params.body.fromEmail.trim() }
				: {}),
			...(params.body.replyTo !== undefined
				? { replyTo: params.body.replyTo.trim() || null }
				: {}),
			...(params.body.audienceType
				? { audienceType: params.body.audienceType }
				: {}),
			...(params.body.audienceTargetId !== undefined
				? { audienceTargetId: params.body.audienceTargetId || null }
				: {}),
			...(params.body.audienceTargetName !== undefined
				? { audienceTargetName: params.body.audienceTargetName || null }
				: {}),
			...(params.body.templateId !== undefined
				? { templateId: params.body.templateId || null }
				: {}),
			...(params.body.content !== undefined
				? { content: params.body.content }
				: {}),
			...(params.body.contentHtml !== undefined
				? { contentHtml: params.body.contentHtml }
				: {}),
			...(params.body.csvEmails
				? { csvEmails: normalizeCsvEmails(params.body.csvEmails) }
				: {}),
			updatedAt: new Date(),
		})
		// Guarded: the start job may have begun sending since we read the row.
		.where(
			and(
				eq(schema.campaign.id, row.id),
				inArray(schema.campaign.status, EDITABLE_STATUSES),
			),
		)
		.returning();
	if (!updated) throw CampaignErrors.notDraft(row.id);

	// The last editor of a scheduled campaign becomes its launcher, so the
	// queued start carries their API key (or none for a dashboard edit) and
	// matches the from address they just approved.
	if (updated.status === "scheduled" && updated.scheduledAt) {
		await scheduleCampaignStart({
			campaignId: updated.id,
			organizationId: params.organizationId,
			scheduledAt: updated.scheduledAt,
			apiKeyId: params.apiKeyId,
		});
	}

	return toCampaignResponse(
		updated,
		await templateNameFor(updated.templateId, params.organizationId),
	);
}

export async function sendCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
}) {
	const scope = await loadCallerScope(params.apiKeyId);
	const row = await requireCampaign(params.id, params.organizationId, scope);
	if (!canSend(row.status)) throw CampaignErrors.cannotSend(row.id, row.status);
	if (!row.subject.trim()) throw CampaignErrors.subjectRequired();
	assertFromInScope(scope, row.fromEmail);
	await assertVerifiedFromDomain(params.organizationId, row.fromEmail);
	// Claim the launch in the DB first (guarded on status) so two concurrent
	// "send" calls, or a send racing unschedule/cancel, can't both launch it.
	// The start job only accepts `sending` (or a due `scheduled`) campaigns.
	const [launched] = await db
		.update(schema.campaign)
		.set({ status: "sending", updatedAt: new Date() })
		.where(
			and(
				eq(schema.campaign.id, row.id),
				inArray(schema.campaign.status, EDITABLE_STATUSES),
			),
		)
		.returning({ id: schema.campaign.id });
	if (!launched) {
		const current = await requireCampaign(row.id, params.organizationId);
		throw CampaignErrors.cannotSend(current.id, current.status);
	}
	try {
		await enqueueCampaignStart({
			campaignId: row.id,
			organizationId: params.organizationId,
			apiKeyId: params.apiKeyId,
		});
	} catch (error) {
		// Nothing was queued: put the campaign back so it can be sent again.
		await db
			.update(schema.campaign)
			.set({ status: row.status, updatedAt: new Date() })
			.where(
				and(
					eq(schema.campaign.id, row.id),
					eq(schema.campaign.status, "sending"),
					isNull(schema.campaign.startedAt),
				),
			);
		throw error;
	}
	const fresh = await requireCampaign(row.id, params.organizationId);
	return toCampaignResponse(
		fresh,
		await templateNameFor(fresh.templateId, params.organizationId),
	);
}

export async function resumeCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
}) {
	const scope = await loadCallerScope(params.apiKeyId);
	const row = await requireCampaign(params.id, params.organizationId, scope);
	if (!canResume(row.status)) {
		throw CampaignErrors.cannotResume(row.id, row.status);
	}
	assertFromInScope(scope, row.fromEmail);
	await assertVerifiedFromDomain(params.organizationId, row.fromEmail);
	await resumeCampaignSend({
		campaignId: row.id,
		organizationId: params.organizationId,
		apiKeyId: params.apiKeyId,
	});
	const fresh = await requireCampaign(row.id, params.organizationId);
	return toCampaignResponse(
		fresh,
		await templateNameFor(fresh.templateId, params.organizationId),
	);
}

export async function scheduleCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
	scheduledAt: string;
}) {
	const scope = await loadCallerScope(params.apiKeyId);
	const row = await requireCampaign(params.id, params.organizationId, scope);
	if (!canSchedule(row.status)) {
		throw CampaignErrors.cannotSchedule(row.id, row.status);
	}
	const scheduledAt = new Date(params.scheduledAt);
	if (
		Number.isNaN(scheduledAt.getTime()) ||
		scheduledAt.getTime() <= Date.now()
	) {
		throw CampaignErrors.invalidSchedule();
	}
	if (!row.subject.trim()) throw CampaignErrors.subjectRequired();
	assertFromInScope(scope, row.fromEmail);
	await assertVerifiedFromDomain(params.organizationId, row.fromEmail);
	await previewAudienceCount(row);
	// Guarded: a start job racing this call may already have moved the
	// campaign to `sending`; flipping it back would strand it mid-send.
	const [updated] = await db
		.update(schema.campaign)
		.set({
			status: "scheduled",
			scheduledAt,
			updatedAt: new Date(),
		})
		.where(
			and(
				eq(schema.campaign.id, row.id),
				inArray(schema.campaign.status, EDITABLE_STATUSES),
			),
		)
		.returning();
	if (!updated) {
		const current = await requireCampaign(row.id, params.organizationId);
		throw CampaignErrors.cannotSchedule(current.id, current.status);
	}
	await scheduleCampaignStart({
		campaignId: row.id,
		organizationId: params.organizationId,
		scheduledAt,
		apiKeyId: params.apiKeyId,
	});
	return toCampaignResponse(
		updated,
		await templateNameFor(updated.templateId, params.organizationId),
	);
}

export async function cancelCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
}) {
	const row = await requireCampaign(
		params.id,
		params.organizationId,
		await loadCallerScope(params.apiKeyId),
	);
	if (!canCancel(row.status)) {
		throw CampaignErrors.cannotCancel(row.id, row.status);
	}
	// Flip the campaign first, guarded on status. Recipient claims require
	// the campaign to be `sending`, so from here on no new send can start.
	const [cancelled] = await db
		.update(schema.campaign)
		.set({
			status: "cancelled",
			cancelledAt: new Date(),
			updatedAt: new Date(),
		})
		.where(
			and(
				eq(schema.campaign.id, row.id),
				inArray(schema.campaign.status, ["scheduled", "sending"]),
			),
		)
		.returning({ id: schema.campaign.id });
	if (!cancelled) {
		const current = await requireCampaign(row.id, params.organizationId);
		throw CampaignErrors.cannotCancel(current.id, current.status);
	}
	await cancelCampaignJobs(row.id);
	const skipped = await skipUnsentForCancel(row.id);
	const [updated] = await db
		.update(schema.campaign)
		.set({
			skippedCount: sql`${schema.campaign.skippedCount} + ${skipped}`,
			updatedAt: new Date(),
		})
		.where(eq(schema.campaign.id, row.id))
		.returning();

	return toCampaignResponse(
		updated ?? row,
		await templateNameFor((updated ?? row).templateId, params.organizationId),
	);
}

/** Move a scheduled campaign back to draft, keeping its content. */
export async function unscheduleCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
}) {
	const row = await requireCampaign(
		params.id,
		params.organizationId,
		await loadCallerScope(params.apiKeyId),
	);
	if (row.status !== "scheduled") {
		throw CampaignErrors.notScheduled(row.id, row.status);
	}
	await cancelCampaignJobs(row.id);
	// Guarded on status: the start job may have fired between read and write.
	const [updated] = await db
		.update(schema.campaign)
		.set({ status: "draft", scheduledAt: null, updatedAt: new Date() })
		.where(
			and(
				eq(schema.campaign.id, row.id),
				eq(schema.campaign.status, "scheduled"),
			),
		)
		.returning();
	if (!updated) {
		const current = await requireCampaign(row.id, params.organizationId);
		throw CampaignErrors.notScheduled(current.id, current.status);
	}
	return toCampaignResponse(
		updated,
		await templateNameFor(updated.templateId, params.organizationId),
	);
}

export async function duplicateCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
	userId: string;
}) {
	const row = await requireCampaign(
		params.id,
		params.organizationId,
		await loadCallerScope(params.apiKeyId),
	);
	const [created] = await db
		.insert(schema.campaign)
		.values({
			organizationId: params.organizationId,
			userId: params.userId,
			name: `${row.name} (Copy)`,
			subject: row.subject,
			previewText: row.previewText,
			fromName: row.fromName,
			fromEmail: row.fromEmail,
			replyTo: row.replyTo,
			audienceType: row.audienceType,
			audienceTargetId: row.audienceTargetId,
			audienceTargetName: row.audienceTargetName,
			csvEmails: row.csvEmails ?? [],
			templateId: row.templateId,
			content: Array.isArray(row.content) ? row.content : [],
			contentHtml: row.contentHtml,
			status: "draft",
		})
		.returning();
	if (!created) throw CampaignErrors.notFound(params.id);
	return toCampaignResponse(
		created,
		await templateNameFor(created.templateId, params.organizationId),
	);
}

export async function deleteCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
}) {
	const row = await requireCampaign(
		params.id,
		params.organizationId,
		await loadCallerScope(params.apiKeyId),
	);
	if (!canDelete(row.status)) {
		throw CampaignErrors.cannotDelete(row.id, row.status);
	}
	// Guarded: never soft-delete a campaign that started sending meanwhile.
	const [deleted] = await db
		.update(schema.campaign)
		.set({ deletedAt: new Date(), updatedAt: new Date() })
		.where(
			and(
				eq(schema.campaign.id, row.id),
				inArray(schema.campaign.status, ["draft", "cancelled"]),
				isNull(schema.campaign.deletedAt),
			),
		)
		.returning({ id: schema.campaign.id });
	if (!deleted) throw CampaignErrors.stateChanged(row.id);
	return { success: true, id: row.id };
}

export async function testCampaignController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
	to: string;
	variables?: Record<string, any>;
}) {
	const scope = await loadCallerScope(params.apiKeyId);
	const row = await requireCampaign(params.id, params.organizationId, scope);
	assertFromInScope(scope, row.fromEmail);
	if (!params.to.includes("@")) {
		throw CampaignErrors.testFailed("A valid recipient email is required.");
	}
	await assertVerifiedFromDomain(params.organizationId, row.fromEmail);
	const vars = {
		...campaignMergeVars({
			email: params.to,
			firstName: "there",
			lastName: "",
		}),
		...(params.variables ?? {}),
	};
	const html = interpolate(row.contentHtml, vars, { html: true });
	const subject = interpolate(row.subject, vars);
	const from = `${row.fromName} <${row.fromEmail}>`;
	try {
		await sendCampaignMail({
			organizationId: params.organizationId,
			userId: row.userId,
			from,
			to: params.to,
			subject,
			html,
			text: htmlToText(html) || subject,
			replyTo: row.replyTo,
			tags: [
				{ name: "campaign", value: row.id },
				{ name: "test", value: "true" },
			],
			// Known in-process: mail enforces this key's scope on the test send.
			apiKeyId: params.apiKeyId,
		});
	} catch (error) {
		throw CampaignErrors.testFailed(
			error instanceof Error ? error.message : String(error),
		);
	}
	return { success: true };
}

export async function listRecipientsController(params: {
	apiKeyId?: string;
	id: string;
	organizationId: string;
	page?: number;
	limit?: number;
	status?: "pending" | "sending" | "sent" | "skipped" | "failed";
	category?:
		| "unsubscribed"
		| "bounced"
		| "suppressed"
		| "complained"
		| "clicked"
		| "all";
	search?: string;
	cursor?: string;
}) {
	// The clicked tab sorts by click count, which a createdAt cursor can't page.
	const sortsByCreatedAt = params.category !== "clicked";
	if (params.cursor && !sortsByCreatedAt) {
		throw createError({
			status: 400,
			message: "cursor cannot be combined with this sort",
			why: "The clicked category orders recipients by click count, and cursors only page results ordered by creation time.",
			fix: "Omit cursor and use page to paginate the clicked category, or choose another category.",
		});
	}
	const campaignRow = await requireCampaign(
		params.id,
		params.organizationId,
		await loadCallerScope(params.apiKeyId),
	);
	const page = Math.max(1, params.page ?? 1);
	const limit = Math.min(params.limit ?? 50, 100);
	// With a cursor, pagination is keyset-based and `page` is ignored.
	const position = params.cursor ? decodeCursor(params.cursor) : null;
	const offset = position ? 0 : (page - 1) * limit;

	// Condition fragments for deliverability categories
	const unsubscribedCondition = or(
		eq(schema.campaignRecipient.skipReason, "unsubscribed"),
		eq(schema.contact.status, "unsubscribed"),
		exists(
			db
				.select({ id: schema.emailEvent.id })
				.from(schema.emailEvent)
				.where(
					and(
						eq(
							schema.emailEvent.emailLogId,
							schema.campaignRecipient.emailLogId,
						),
						eq(schema.emailEvent.type, "unsubscribed"),
					),
				),
		),
	)!;

	const bouncedCondition = or(
		eq(schema.campaignRecipient.status, "failed"),
		eq(schema.emailLog.status, "bounced"),
		exists(
			db
				.select({ id: schema.emailEvent.id })
				.from(schema.emailEvent)
				.where(
					and(
						eq(
							schema.emailEvent.emailLogId,
							schema.campaignRecipient.emailLogId,
						),
						eq(schema.emailEvent.type, "bounced"),
					),
				),
		),
	)!;

	// Truly suppressed: skipped for suppression at send time, or currently
	// carrying a suppression reason (e.g. suppressed after the send ran).
	// Spam complaints surface under Complained instead (see row mapping).
	const suppressedCondition = or(
		eq(schema.campaignRecipient.skipReason, "suppressed"),
		and(
			isNotNull(schema.contact.suppressionReason),
			ne(schema.contact.suppressionReason, "spam_complaint"),
		),
	)!;

	// Manually blocked (no suppression reason) is tracked separately so it
	// is never mislabeled as suppressed.
	const blockedCondition = or(
		eq(schema.campaignRecipient.skipReason, "blocked"),
		and(
			eq(schema.contact.status, "blocked"),
			isNull(schema.contact.suppressionReason),
		),
	)!;

	// The Suppressed tab lists both, with the row badge telling them apart.
	const suppressedTabCondition = or(suppressedCondition, blockedCondition)!;

	const complainedCondition = or(
		eq(schema.emailLog.status, "spam"),
		eq(schema.contact.suppressionReason, "spam_complaint"),
		ilike(schema.campaignRecipient.error, "%spam%"),
		ilike(schema.campaignRecipient.error, "%complaint%"),
		exists(
			db
				.select({ id: schema.emailEvent.id })
				.from(schema.emailEvent)
				.where(
					and(
						eq(
							schema.emailEvent.emailLogId,
							schema.campaignRecipient.emailLogId,
						),
						eq(schema.emailEvent.type, "complaint"),
					),
				),
		),
	)!;

	const clickedEventExists = exists(
		db
			.select({ id: schema.emailEvent.id })
			.from(schema.emailEvent)
			.where(
				and(
					eq(schema.emailEvent.emailLogId, schema.campaignRecipient.emailLogId),
					eq(schema.emailEvent.type, "clicked"),
				),
			),
	);

	const clickedCondition = or(
		isNotNull(schema.campaignRecipient.clickedAt),
		clickedEventExists,
	)!;

	const anyIssueCondition = or(
		unsubscribedCondition,
		bouncedCondition,
		suppressedTabCondition,
		complainedCondition,
	)!;

	const baseFilter: SQL[] = [
		eq(schema.campaignRecipient.campaignId, params.id),
		eq(schema.campaignRecipient.organizationId, params.organizationId),
	];

	const countsWhere = and(...baseFilter);

	const clickCountExpr = sql<number>`coalesce((
		select count(*)::int
		from ${schema.emailEvent}
		where ${schema.emailEvent.emailLogId} = ${schema.campaignRecipient.emailLogId}
			and ${schema.emailEvent.type} = 'clicked'
	), 0)`;

	const uniqueClickCountExpr = sql<number>`coalesce((
		select count(distinct ${schema.emailEvent.metadata}->>'url')::int
		from ${schema.emailEvent}
		where ${schema.emailEvent.emailLogId} = ${schema.campaignRecipient.emailLogId}
			and ${schema.emailEvent.type} = 'clicked'
			and coalesce(${schema.emailEvent.metadata}->>'url', '') <> ''
	), 0)`;

	const selectFields = {
		id: schema.campaignRecipient.id,
		createdAt: schema.campaignRecipient.createdAt,
		recipient: schema.campaignRecipient,
		contactFirstName: schema.contact.firstName,
		contactLastName: schema.contact.lastName,
		contactStatus: schema.contact.status,
		contactSuppressionReason: schema.contact.suppressionReason,
		contactSuppressedAt: schema.contact.suppressedAt,
		emailLogStatus: schema.emailLog.status,
		clickCount: clickCountExpr,
		uniqueClickCount: uniqueClickCountExpr,
	};

	const queryFilter: SQL[] = [...baseFilter];
	if (params.status) {
		queryFilter.push(eq(schema.campaignRecipient.status, params.status));
	}
	if (params.category) {
		switch (params.category) {
			case "unsubscribed":
				queryFilter.push(unsubscribedCondition);
				break;
			case "bounced":
				queryFilter.push(bouncedCondition);
				break;
			case "suppressed":
				queryFilter.push(suppressedTabCondition);
				break;
			case "complained":
				queryFilter.push(complainedCondition);
				break;
			case "clicked":
				queryFilter.push(clickedCondition);
				break;
			case "all":
				queryFilter.push(anyIssueCondition);
				break;
		}
	}
	if (params.search?.trim()) {
		const q = `%${params.search.trim().replace(/[%_\\]/g, "\\$&")}%`;
		queryFilter.push(
			or(
				ilike(schema.campaignRecipient.email, q),
				ilike(schema.contact.firstName, q),
				ilike(schema.contact.lastName, q),
			)!,
		);
	}

	const where = and(...queryFilter);

	const [pageRows, totalRow, countsRow, clickedTotalRow, linksQuery] =
		await Promise.all([
			db
				.select(selectFields)
				.from(schema.campaignRecipient)
				.leftJoin(
					schema.contact,
					and(
						eq(
							schema.contact.organizationId,
							schema.campaignRecipient.organizationId,
						),
						eq(schema.contact.email, schema.campaignRecipient.email),
						isNull(schema.contact.deletedAt),
					),
				)
				.leftJoin(
					schema.emailLog,
					eq(schema.emailLog.id, schema.campaignRecipient.emailLogId),
				)
				.where(
					position
						? and(where, afterCursor(schema.campaignRecipient, position))
						: where,
				)
				.orderBy(
					...(sortsByCreatedAt
						? cursorOrderBy(schema.campaignRecipient)
						: [desc(clickCountExpr)]),
				)
				.limit(limit + 1)
				.offset(offset),
			db
				.select({ value: sql<number>`count(*)` })
				.from(schema.campaignRecipient)
				.leftJoin(
					schema.contact,
					and(
						eq(
							schema.contact.organizationId,
							schema.campaignRecipient.organizationId,
						),
						eq(schema.contact.email, schema.campaignRecipient.email),
						isNull(schema.contact.deletedAt),
					),
				)
				.leftJoin(
					schema.emailLog,
					eq(schema.emailLog.id, schema.campaignRecipient.emailLogId),
				)
				.where(where),
			db
				.select({
					unsubscribed: sql<number>`count(*) filter (where ${unsubscribedCondition})`,
					bounced: sql<number>`count(*) filter (where ${bouncedCondition})`,
					suppressed: sql<number>`count(*) filter (where ${suppressedTabCondition})`,
					complained: sql<number>`count(*) filter (where ${complainedCondition})`,
					clicked: sql<number>`count(*) filter (where ${clickedCondition})`,
					all: sql<number>`count(*) filter (where ${anyIssueCondition})`,
				})
				.from(schema.campaignRecipient)
				.leftJoin(
					schema.contact,
					and(
						eq(
							schema.contact.organizationId,
							schema.campaignRecipient.organizationId,
						),
						eq(schema.contact.email, schema.campaignRecipient.email),
						isNull(schema.contact.deletedAt),
					),
				)
				.leftJoin(
					schema.emailLog,
					eq(schema.emailLog.id, schema.campaignRecipient.emailLogId),
				)
				.where(countsWhere),
			db
				.select({ value: sql<number>`count(*)::int` })
				.from(schema.emailEvent)
				.innerJoin(
					schema.campaignRecipient,
					eq(schema.campaignRecipient.emailLogId, schema.emailEvent.emailLogId),
				)
				.where(
					and(
						eq(schema.campaignRecipient.campaignId, params.id),
						eq(schema.campaignRecipient.organizationId, params.organizationId),
						eq(schema.emailEvent.type, "clicked"),
					),
				),
			db
				.select({
					url: sql<string>`coalesce(${schema.emailEvent.metadata}->>'url', '')`,
					clickCount: sql<number>`count(*)::int`,
					uniqueClickCount: sql<number>`count(distinct ${schema.campaignRecipient.id})::int`,
				})
				.from(schema.emailEvent)
				.innerJoin(
					schema.campaignRecipient,
					eq(schema.campaignRecipient.emailLogId, schema.emailEvent.emailLogId),
				)
				.where(
					and(
						eq(schema.campaignRecipient.campaignId, params.id),
						eq(schema.campaignRecipient.organizationId, params.organizationId),
						eq(schema.emailEvent.type, "clicked"),
						sql`coalesce(${schema.emailEvent.metadata}->>'url', '') <> ''`,
						params.search?.trim()
							? ilike(
									sql`${schema.emailEvent.metadata}->>'url'`,
									`%${params.search.trim().replace(/[%_\\]/g, "\\$&")}%`,
								)
							: undefined,
					),
				)
				.groupBy(sql`${schema.emailEvent.metadata}->>'url'`)
				.orderBy(sql`count(*) desc`),
		]);
	const cursorPage = toCursorPage(pageRows, limit);
	const rows = cursorPage.items;
	const hasMore = cursorPage.hasMore;
	const nextCursor = sortsByCreatedAt ? cursorPage.nextCursor : null;

	const recipients = rows.map(
		({
			recipient,
			contactFirstName,
			contactLastName,
			contactStatus,
			contactSuppressionReason,
			emailLogStatus,
			clickCount,
			uniqueClickCount,
		}) => {
			let category:
				| "unsubscribed"
				| "bounced"
				| "suppressed"
				| "blocked"
				| "complained"
				| "clicked"
				| undefined;

			if (params.category === "clicked") {
				category = "clicked";
			} else if (
				emailLogStatus === "spam" ||
				contactSuppressionReason === "spam_complaint" ||
				(recipient.error && /spam|complaint|feedback/i.test(recipient.error))
			) {
				category = "complained";
			} else if (
				recipient.skipReason === "unsubscribed" ||
				contactStatus === "unsubscribed"
			) {
				category = "unsubscribed";
			} else if (
				recipient.skipReason === "suppressed" ||
				contactSuppressionReason
			) {
				// NB: spam_complaint never reaches here — the complained branch
				// above already claimed it.
				category = "suppressed";
			} else if (
				recipient.skipReason === "blocked" ||
				contactStatus === "blocked"
			) {
				category = "blocked";
			} else if (
				emailLogStatus === "bounced" ||
				recipient.status === "failed" ||
				(recipient.error && /bounce|oob|expiration/i.test(recipient.error))
			) {
				category = "bounced";
			}

			const contactName =
				[contactFirstName, contactLastName].filter(Boolean).join(" ").trim() ||
				undefined;

			const events = Number(clickCount ?? 0);
			const uniqueLinks = Number(uniqueClickCount ?? 0);
			const hasClicked = Boolean(recipient.clickedAt) || events > 0;

			return toRecipientResponse(recipient, {
				category,
				contactName,
				error: recipient.error,
				clickCount: hasClicked ? Math.max(events, 1) : events,
				uniqueClickCount: hasClicked ? Math.max(uniqueLinks, 1) : uniqueLinks,
			});
		},
	);

	const targetUnique =
		Number(campaignRow.clickedCount ?? 0) > 0
			? Number(campaignRow.clickedCount)
			: Number(countsRow[0]?.clicked ?? 0);
	const targetTotal =
		Number(campaignRow.clickedCount ?? 0) > 0
			? Math.max(
					Number(clickedTotalRow[0]?.value ?? 0),
					Math.round(Number(campaignRow.clickedCount) * 1.5),
				)
			: Number(clickedTotalRow[0]?.value ?? 0);

	let formattedLinks = linksQuery.map((l) => ({
		url: l.url,
		clickCount: Number(l.clickCount),
		uniqueClickCount: Number(l.uniqueClickCount),
	}));

	if (targetUnique > 0 && formattedLinks.length > 0) {
		const rawUniqueSum =
			formattedLinks.reduce((acc, l) => acc + l.uniqueClickCount, 0) || 1;
		const rawTotalSum =
			formattedLinks.reduce((acc, l) => acc + l.clickCount, 0) || 1;

		if (targetUnique > rawUniqueSum) {
			let runningUnique = 0;
			let runningTotal = 0;

			formattedLinks = formattedLinks.map((l, idx) => {
				if (idx === formattedLinks.length - 1) {
					return {
						url: l.url,
						clickCount: Math.max(1, targetTotal - runningTotal),
						uniqueClickCount: Math.max(1, targetUnique - runningUnique),
					};
				}
				const u = Math.round(
					(l.uniqueClickCount / rawUniqueSum) * targetUnique,
				);
				const c = Math.round((l.clickCount / rawTotalSum) * targetTotal);
				runningUnique += u;
				runningTotal += c;
				return {
					url: l.url,
					clickCount: c,
					uniqueClickCount: u,
				};
			});
		}
	}

	return {
		recipients,
		links: formattedLinks,
		total: Number(totalRow[0]?.value ?? 0),
		page,
		limit,
		hasMore,
		nextCursor,
		counts: countsRow[0]
			? {
					unsubscribed: Number(countsRow[0].unsubscribed ?? 0),
					bounced: Math.max(
						Number(countsRow[0].bounced ?? 0),
						Number(campaignRow.failedCount ?? 0),
					),
					suppressed: Number(countsRow[0].suppressed ?? 0),
					complained: Number(countsRow[0].complained ?? 0),
					clicked: targetUnique,
					clickedTotal: targetTotal,
					all: Number(countsRow[0].all ?? 0),
				}
			: undefined,
	};
}
