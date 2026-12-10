import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import { getRegistrarCreationDate } from "@reloop/db/domain-age-cap";
import * as schema from "@reloop/db/schema";
import { DomainErrors } from "@reloop/domain/error/domain.error-response";
import { ensureOwnershipRecord } from "@reloop/domain/lib/domain-ownership";
import { assertCustomDomainQuota } from "@reloop/domain/lib/domain-quota";
import type { DomainTypes } from "@reloop/domain/types/domain.type";
import { DOMAIN_UNDELETE_WEBHOOK_EVENT } from "@reloop/webhook-events";
import { and, eq, isNull } from "drizzle-orm";

import { useLogger } from "evlog/elysia";

export async function handleUndelete_step2({
	deletedDomain,
	organizationId,
	domain,
	customReturnPath,
	trackingSubdomain,
	clickTracking,
	openTracking,
	tls,
	isSendingEmailEnabled,
	isReceivingEmailEnabled,
}: {
	deletedDomain: typeof schema.domain.$inferSelect | null | undefined;
	organizationId: string;
	domain: string;
	customReturnPath?: string;
	trackingSubdomain?: string;
	clickTracking?: boolean;
	openTracking?: boolean;
	tls?: "opportunistic" | "enforced";
	isSendingEmailEnabled?: boolean;
	isReceivingEmailEnabled?: boolean;
}): Promise<DomainTypes.DomainResponse | null> {
	const log = useLogger();
	const domainId = deletedDomain?.id;

	if (deletedDomain && domainId) {
		const now = new Date();
		log.info("Undeleting existing domain");

		// Refresh the stored registrar age — fail-open like creation.
		let registeredAt: Date | null = deletedDomain.registeredAt ?? null;
		try {
			const registrarCreatedAt = await getRegistrarCreationDate(domain);
			if (registrarCreatedAt) registeredAt = new Date(registrarCreatedAt);
		} catch (error) {
			log.warn(
				`[DOMAIN-AGE] RDAP refresh failed for ${domain}: ${error instanceof Error ? error.message : String(error)}`,
			);
		}

		await db.transaction(async (tx) => {
			await assertCustomDomainQuota(organizationId, tx);
			await tx
				.update(schema.domain)
				.set({
					deletedAt: null,
					updatedAt: now,
					createdAt: now,
					status: "pending",
					customReturnPath,
					trackingSubdomain,
					isClickTrackingEnabled: clickTracking,
					isOpenTrackingEnabled: openTracking,
					tls,
					isSendingEmailEnabled,
					isReceivingEmailEnabled,
					registeredAt,
					registrationAgeCheckedAt: now,
				})
				.where(eq(schema.domain.id, domainId));

			log.info("Undeleting domain DNS records");
			await tx
				.update(schema.domainDnsRecord)
				.set({
					deletedAt: null,
					updatedAt: now,
				})
				.where(eq(schema.domainDnsRecord.domainId, domainId));
		});

		// Held by another org since it was deleted here: prove ownership again.
		await ensureOwnershipRecord({
			domainId,
			organizationId,
			userId: deletedDomain.userId,
			domain: deletedDomain.domain,
		});

		const undeletedDomain = await db.query.domain.findFirst({
			where: and(
				eq(schema.domain.domain, domain),
				eq(schema.domain.organizationId, organizationId),
				isNull(schema.domain.deletedAt),
			),
			with: {
				dnsRecords: {
					// Never load the DKIM private key into API/audit paths.
					columns: { privateKey: false },
					where: isNull(schema.domainDnsRecord.deletedAt),
				},
			},
		});

		if (!undeletedDomain) {
			throw DomainErrors.failedToUndelete(domain);
		}
		await bus.publish(BusEvent.DOMAIN_UNDELETED, {
			domainId,
			domain,
			organizationId,
		});

		return {
			id: undeletedDomain.id,
			domain: undeletedDomain.domain,
			status: undeletedDomain.status,
			userVerifiedDomain: undeletedDomain.userVerifiedDomain,
			systemVerified: undeletedDomain.systemVerified,
			customReturnPath: undeletedDomain.customReturnPath,
			trackingSubdomain: undeletedDomain.trackingSubdomain,
			isClickTrackingEnabled: undeletedDomain.isClickTrackingEnabled,
			isOpenTrackingEnabled: undeletedDomain.isOpenTrackingEnabled,
			tls: undeletedDomain.tls,
			isTrackingDomain: undeletedDomain.isTrackingDomain,
			isSendingEmailEnabled: undeletedDomain.isSendingEmailEnabled,
			isReceivingEmailEnabled: undeletedDomain.isReceivingEmailEnabled,
			verificationFailedReason: undeletedDomain.verificationFailedReason,
			lastVerifiedAt: undeletedDomain.lastVerifiedAt,
			createdAt: undeletedDomain.createdAt,
			updatedAt: undeletedDomain.updatedAt,
			dnsRecords: undeletedDomain.dnsRecords,
			object: "domain" as const,
			event: DOMAIN_UNDELETE_WEBHOOK_EVENT.id,
		};
	}

	return null;
}
