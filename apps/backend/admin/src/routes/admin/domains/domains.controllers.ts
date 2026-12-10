import { writeAdminAudit } from "@reloop/admin/utils/audit";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import { domain, domainDnsRecord, organization } from "@reloop/db/schema";
import { and, count, desc, eq, ilike, isNull, sql } from "drizzle-orm";
import { createError, log } from "evlog";

export async function listDomainsController({
	limit = 50,
	offset = 0,
	q,
	status,
}: {
	limit?: number;
	offset?: number;
	q?: string;
	status?: "pending" | "verifying" | "active" | "suspended" | "failed";
}) {
	const conditions = [sql`${domain.deletedAt} IS NULL`];
	if (status) conditions.push(eq(domain.status, status));
	if (q) conditions.push(ilike(domain.domain, `%${q}%`));
	const whereClause = and(...conditions);

	const [totalRow] = await db
		.select({ value: count() })
		.from(domain)
		.where(whereClause);

	const items = await db
		.select({
			id: domain.id,
			domain: domain.domain,
			status: domain.status,
			organizationId: domain.organizationId,
			organizationName: organization.name,
			systemVerified: domain.systemVerified,
			sendingBlockedAt: domain.sendingBlockedAt,
			sendingBlockedMessage: domain.sendingBlockedMessage,
			sendingBlockedSource: domain.sendingBlockedSource,
			createdAt: domain.createdAt,
		})
		.from(domain)
		.innerJoin(organization, eq(domain.organizationId, organization.id))
		.where(whereClause)
		.orderBy(desc(domain.createdAt))
		.limit(limit)
		.offset(offset);

	return {
		items,
		total: totalRow?.value ?? 0,
	};
}

export async function updateDomainStatusController({
	domainId,
	status,
	reason,
	actorUserId,
}: {
	domainId: string;
	status: "pending" | "verifying" | "active" | "suspended" | "failed";
	reason?: string;
	actorUserId: string;
}) {
	const existing = await db.query.domain.findFirst({
		where: eq(domain.id, domainId),
	});
	if (!existing || existing.deletedAt) {
		throw createError({
			status: 404,
			message: "Domain not found",
			why: `No domain with id ${domainId}`,
			fix: "Check the domain id and try again",
		});
	}

	// The change and its audit row commit together, or not at all.
	await db.transaction(async (tx) => {
		await tx
			.update(domain)
			.set({ status, updatedAt: new Date() })
			.where(eq(domain.id, domainId));

		await writeAdminAudit(
			{
				actorUserId,
				action: `domain.${status}`,
				resourceType: "domain",
				resourceId: domainId,
				organizationId: existing.organizationId,
				metadata: {
					previousStatus: existing.status,
					domain: existing.domain,
					reason,
				},
			},
			tx,
		);
	});

	return { success: true };
}

export async function setDomainSendingBlockController({
	domainId,
	message,
	actorUserId,
}: {
	domainId: string;
	/** Customer-facing message. Null lifts the block. */
	message: string | null;
	actorUserId: string;
}) {
	const existing = await db.query.domain.findFirst({
		where: and(eq(domain.id, domainId), isNull(domain.deletedAt)),
	});
	if (!existing) {
		throw createError({
			status: 404,
			message: "Domain not found",
			why: `No domain with id ${domainId}`,
			fix: "Check the domain id and try again",
		});
	}
	const trimmed = message?.trim() || null;
	if (message !== null && !trimmed) {
		throw createError({
			status: 400,
			message: "Block message is required",
			why: "The message was empty",
			fix: "Tell the customer why sending is blocked",
		});
	}

	// The change and its audit row commit together, or not at all.
	await db.transaction(async (tx) => {
		await tx
			.update(domain)
			.set({
				sendingBlockedAt: trimmed ? new Date() : null,
				sendingBlockedMessage: trimmed,
				sendingBlockedSource: trimmed ? "admin" : null,
				updatedAt: new Date(),
			})
			.where(eq(domain.id, domainId));

		await writeAdminAudit(
			{
				actorUserId,
				action: trimmed ? "domain.sending_blocked" : "domain.sending_unblocked",
				resourceType: "domain",
				resourceId: domainId,
				organizationId: existing.organizationId,
				metadata: {
					domain: existing.domain,
					message: trimmed,
					previousMessage: existing.sendingBlockedMessage,
				},
			},
			tx,
		);
	});

	return { success: true };
}

export async function updateDomainCapController({
	domainId,
	dailyCapOverride,
	reason,
	actorUserId,
}: {
	domainId: string;
	dailyCapOverride: number | null;
	reason?: string;
	actorUserId: string;
}) {
	const existing = await db.query.domain.findFirst({
		where: eq(domain.id, domainId),
	});
	if (!existing || existing.deletedAt) {
		throw createError({
			status: 404,
			message: "Domain not found",
			why: `No domain with id ${domainId}`,
			fix: "Check the domain id and try again",
		});
	}
	if (dailyCapOverride !== null) {
		if (
			!Number.isInteger(dailyCapOverride) ||
			dailyCapOverride < 1 ||
			dailyCapOverride > 1000000
		) {
			throw createError({
				status: 400,
				message: "Invalid daily cap override",
				why: `Got ${dailyCapOverride}`,
				fix: "Pass an integer between 1 and 1000000, or null to restore automatic caps",
			});
		}
	}

	// The change and its audit row commit together, or not at all.
	await db.transaction(async (tx) => {
		await tx
			.update(domain)
			.set({ dailyCapOverride, updatedAt: new Date() })
			.where(eq(domain.id, domainId));

		await writeAdminAudit(
			{
				actorUserId,
				action:
					dailyCapOverride === null
						? "domain.cap_override_cleared"
						: "domain.cap_override_set",
				resourceType: "domain",
				resourceId: domainId,
				organizationId: existing.organizationId,
				metadata: {
					previousOverride: existing.dailyCapOverride ?? null,
					dailyCapOverride,
					domain: existing.domain,
					reason,
				},
			},
			tx,
		);
	});

	return { success: true };
}

export async function reverifyDomainController({
	domainId,
	actorUserId,
}: {
	domainId: string;
	actorUserId: string;
}) {
	const existing = await db.query.domain.findFirst({
		where: and(eq(domain.id, domainId), isNull(domain.deletedAt)),
		with: {
			dnsRecords: {
				where: isNull(domainDnsRecord.deletedAt),
				columns: { id: true },
			},
		},
	});
	if (!existing) {
		throw createError({
			status: 404,
			message: "Domain not found",
			why: `No domain with id ${domainId}`,
			fix: "Check the domain id and try again",
		});
	}

	const previousStatus = existing.status;

	// Status change, audit row and the queued re-verification commit together.
	// The publish runs last inside the transaction, so a NATS failure rolls
	// the status and the audit row back instead of needing a manual revert.
	// The worker's own update of this row waits on our row lock, so it cannot
	// see the domain before "verifying" commits.
	try {
		await db.transaction(async (tx) => {
			await tx
				.update(domain)
				.set({
					status: "verifying",
					userVerifiedDomain: true,
					updatedAt: new Date(),
				})
				.where(eq(domain.id, domainId));

			if (existing.dnsRecords.length > 0) {
				await tx
					.update(domainDnsRecord)
					.set({ status: "verifying", verificationError: null })
					.where(eq(domainDnsRecord.domainId, domainId));
			}

			await writeAdminAudit(
				{
					actorUserId,
					action: "domain.reverify",
					resourceType: "domain",
					resourceId: domainId,
					organizationId: existing.organizationId,
					metadata: {
						previousStatus,
						domain: existing.domain,
					},
				},
				tx,
			);

			await bus.publish(BusEvent.DOMAIN_DNS_REVERIFICATION_REQUESTED, {
				domainId,
				organizationId: existing.organizationId,
				domain: existing.domain,
				triggeredAt: new Date().toISOString(),
			});
		});
	} catch (error) {
		// Keep the broker's error text in the logs, not in the response.
		log.error({
			message: "[admin] domain re-verification not queued",
			domainId,
			error: error instanceof Error ? error.message : String(error),
		});
		throw createError({
			status: 503,
			message: "Failed to enqueue domain verification",
			why: "The verification request could not be queued; nothing was changed",
			fix: "Retry in a moment. If this keeps happening, check the worker/NATS connectivity.",
		});
	}

	return { success: true };
}
