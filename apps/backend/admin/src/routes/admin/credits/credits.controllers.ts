import { type DatabaseInstance, db } from "@reloop/db/client";
import {
	adminAuditLog,
	creditLedger,
	organization,
	organizationCredits,
} from "@reloop/db/schema";
import { getPlanLimits } from "@reloop/pricing";
import { desc, eq, sql } from "drizzle-orm";
import { createError } from "evlog";

async function getOrProvisionCredits(orgId: string, tx: DatabaseInstance = db) {
	let activeCredits = await tx.query.organizationCredits.findFirst({
		where: (c, { and, eq: eqFn }) =>
			and(eqFn(c.organizationId, orgId), eqFn(c.status, "active")),
	});

	if (activeCredits) return activeCredits;

	const now = new Date();
	const freeMonthly = getPlanLimits("free").monthlyEmails;
	const periodEnd = new Date(now);
	periodEnd.setMonth(periodEnd.getMonth() + 1);

	const [created] = await tx
		.insert(organizationCredits)
		.values({
			organizationId: orgId,
			creditsUsed: 0,
			creditsRemaining: freeMonthly,
			monthlyCredits: freeMonthly,
			currentPeriodStart: now,
			currentPeriodEnd: periodEnd,
			status: "active",
		})
		.onConflictDoNothing()
		.returning();

	if (created) return created;

	activeCredits = await tx.query.organizationCredits.findFirst({
		where: (c, { and, eq: eqFn }) =>
			and(eqFn(c.organizationId, orgId), eqFn(c.status, "active")),
	});
	if (!activeCredits) {
		throw createError({
			status: 500,
			message: "Failed to provision credits",
			why: `Could not create or load credits for ${orgId}`,
			fix: "Retry the request",
		});
	}
	return activeCredits;
}

export async function getCreditsController(organizationId: string) {
	const org = await db.query.organization.findFirst({
		where: eq(organization.id, organizationId),
	});
	if (!org) {
		throw createError({
			status: 404,
			message: "Organization not found",
			why: `No organization with id ${organizationId}`,
			fix: "Check the organization id and try again",
		});
	}

	const credits = await db.query.organizationCredits.findFirst({
		where: eq(organizationCredits.organizationId, organizationId),
	});

	const ledger = await db.query.creditLedger.findMany({
		where: eq(creditLedger.organizationId, organizationId),
		orderBy: [desc(creditLedger.createdAt)],
		limit: 50,
	});

	return {
		balance: credits
			? {
					organizationId,
					organizationName: org.name,
					creditsUsed: credits.creditsUsed,
					creditsRemaining: credits.creditsRemaining,
					monthlyCredits: credits.monthlyCredits,
					status: credits.status,
					currentPeriodStart: credits.currentPeriodStart,
					currentPeriodEnd: credits.currentPeriodEnd,
				}
			: null,
		ledger: ledger.map((entry) => ({
			id: entry.id,
			entryType: entry.entryType,
			delta: entry.delta,
			balanceAfter: entry.balanceAfter,
			reason: entry.reason,
			createdAt: entry.createdAt,
		})),
	};
}

/**
 * Largest single manual top-up. The credit columns are int4, so an unbounded
 * amount overflows into a 500; this also caps the blast radius of a typo.
 */
export const MAX_TOPUP_CREDITS = 100_000_000;

export async function topupCreditsController({
	organizationId,
	amount,
	reason,
	actorUserId,
}: {
	organizationId: string;
	amount: number;
	reason?: string;
	actorUserId: string;
}) {
	if (
		!Number.isSafeInteger(amount) ||
		amount <= 0 ||
		amount > MAX_TOPUP_CREDITS
	) {
		throw createError({
			status: 400,
			message: "Invalid top-up amount",
			why: `Amount ${amount} must be a whole number between 1 and ${MAX_TOPUP_CREDITS}`,
			fix: "Provide a positive whole number of credits",
		});
	}

	const org = await db.query.organization.findFirst({
		where: eq(organization.id, organizationId),
	});
	if (!org) {
		throw createError({
			status: 404,
			message: "Organization not found",
			why: `No organization with id ${organizationId}`,
			fix: "Check the organization id and try again",
		});
	}

	await db.transaction(async (tx) => {
		const activeCredits = await getOrProvisionCredits(
			organizationId,
			tx as DatabaseInstance,
		);
		// Read the new balance from the UPDATE itself: the row read above can
		// be stale if a send reserved credits in between, which would write a
		// wrong balanceAfter into the ledger.
		const [updated] = await tx
			.update(organizationCredits)
			.set({
				creditsRemaining: sql`${organizationCredits.creditsRemaining} + ${amount}`,
				updatedAt: new Date(),
			})
			.where(eq(organizationCredits.id, activeCredits.id))
			.returning({ creditsRemaining: organizationCredits.creditsRemaining });
		if (!updated) {
			throw createError({
				status: 409,
				message: "Credits record changed",
				why: "The organization's active credits row disappeared during the top-up",
				fix: "Retry the top-up",
			});
		}

		await tx.insert(creditLedger).values({
			organizationId,
			organizationCreditsId: activeCredits.id,
			entryType: "manual_adjustment",
			delta: amount,
			balanceAfter: updated.creditsRemaining,
			reason: reason || "Manual top-up",
		});

		await tx.insert(adminAuditLog).values({
			actorUserId,
			action: "credits.topup",
			resourceType: "organization",
			resourceId: organizationId,
			organizationId,
			metadata: { amount, reason: reason || "Manual top-up" },
		});
	});

	return { success: true };
}
