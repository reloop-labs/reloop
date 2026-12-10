import { creditsConfig } from "@reloop/credits/credits.config";
import {
	changeOrgPlan,
	closeBillingPeriod,
	downgradeOrgToFree,
	grantPrepaidCredits,
	linkPolarCustomerToOrg,
	lockOrgBilling,
	refillCreditsFromPlan,
	revokeRefundedCredits,
} from "@reloop/credits/lib/org-billing";
import { livePolarBilling } from "@reloop/credits/lib/polar";
import {
	invalidatePolarPlanCatalog,
	isCreditsProduct,
	planIdFromPolarProduct,
	polarCreditsProductId,
} from "@reloop/credits/lib/polar-catalog";
import { db } from "@reloop/db/client";
import {
	organization,
	organizationCredits,
	organizationSubscription,
} from "@reloop/db/schema";
import {
	creditPack,
	creditPackPriceCents,
	isValidCreditPackSize,
	mapPolarSubscriptionStatus,
	type PlanId,
	polarStatusGrantsPaidPlan,
} from "@reloop/pricing";
import { eq, sql } from "drizzle-orm";
import { log } from "evlog";

function asRecord(value: unknown): Record<string, unknown> | null {
	if (!value || typeof value !== "object" || Array.isArray(value)) return null;
	return value as Record<string, unknown>;
}

function str(value: unknown): string | undefined {
	return typeof value === "string" && value.length > 0 ? value : undefined;
}

function num(value: unknown): number | undefined {
	if (typeof value === "number" && Number.isFinite(value)) return value;
	if (typeof value === "string" && value.trim() !== "") {
		const parsed = Number(value);
		if (Number.isFinite(parsed)) return parsed;
	}
	return undefined;
}

function bool(value: unknown): boolean | undefined {
	return typeof value === "boolean" ? value : undefined;
}

function date(value: unknown): Date | undefined {
	if (value instanceof Date && !Number.isNaN(value.getTime())) return value;
	if (typeof value === "string" || typeof value === "number") {
		const parsed = new Date(value);
		if (!Number.isNaN(parsed.getTime())) return parsed;
	}
	return undefined;
}

function field(
	data: Record<string, unknown>,
	camel: string,
	snake: string,
): unknown {
	return data[camel] ?? data[snake];
}

function customerExternalId(data: Record<string, unknown>): string | undefined {
	const customer = asRecord(field(data, "customer", "customer"));
	return (
		str(field(customer ?? {}, "externalId", "external_id")) ??
		str(field(data, "externalCustomerId", "external_customer_id"))
	);
}

async function resolveOrganizationId(
	data: Record<string, unknown>,
): Promise<string | null> {
	const metadata = asRecord(field(data, "metadata", "metadata"));
	const fromMetadata =
		str(metadata?.organization_id) ?? str(metadata?.organizationId);
	const externalId = customerExternalId(data);

	// Our Polar customers are created with external_id = org id. If the
	// metadata names another org, someone set it by hand: trust neither.
	if (fromMetadata && externalId && fromMetadata !== externalId) {
		log.warn({
			message: "Polar event metadata and customer disagree on the org",
			metadataOrganizationId: fromMetadata,
			customerExternalId: externalId,
		});
		return null;
	}
	if (fromMetadata) return fromMetadata;

	if (externalId) {
		const org = await db.query.organization.findFirst({
			where: eq(organization.id, externalId),
		});
		if (org) return org.id;
	}

	const polarCustomerId =
		str(field(data, "customerId", "customer_id")) ??
		str(asRecord(field(data, "customer", "customer"))?.id);
	if (polarCustomerId) {
		const org = await db.query.organization.findFirst({
			where: eq(organization.externalCustomerId, polarCustomerId),
		});
		if (org) return org.id;
		const sub = await db.query.organizationSubscription.findFirst({
			where: eq(organizationSubscription.polarCustomerId, polarCustomerId),
		});
		if (sub) return sub.organizationId;
	}

	return null;
}

function productIdFrom(data: Record<string, unknown>): string | undefined {
	const product = asRecord(field(data, "product", "product"));
	return str(field(data, "productId", "product_id")) ?? str(product?.id);
}

/**
 * The Polar customer an event belongs to. On `customer.*` events the payload
 * is the customer itself; on everything else (orders, subscriptions) `id` is
 * the order / subscription id and the customer is in `customer_id`.
 */
export function polarCustomerIdFromEvent(
	type: string,
	data: Record<string, unknown>,
): string | undefined {
	if (type.startsWith("customer.")) return str(data.id);
	return (
		str(field(data, "customerId", "customer_id")) ??
		str(asRecord(field(data, "customer", "customer"))?.id)
	);
}

function isCreditPackOrder(data: Record<string, unknown>): boolean {
	const metadata = asRecord(field(data, "metadata", "metadata"));
	return str(metadata?.kind) === "credits";
}

export async function handlePolarWebhookEvent(event: {
	type: string;
	data: Record<string, unknown>;
}): Promise<
	{ ok: true; organizationId?: string } | { ok: false; reason: string }
> {
	if (event.type.startsWith("product.")) {
		invalidatePolarPlanCatalog();
		return { ok: true };
	}

	if (event.type.startsWith("subscription.")) {
		return applySubscription(event.data);
	}

	if (event.type === "order.paid" && isCreditPackOrder(event.data)) {
		return applyCreditPurchase(event.data);
	}

	// `order.refunded` carries the cumulative refunded amount; `order.updated`
	// can carry it too. Revoking is idempotent per cumulative amount.
	if (
		(event.type === "order.refunded" || event.type === "order.updated") &&
		isCreditPackOrder(event.data) &&
		(num(field(event.data, "refundedAmount", "refunded_amount")) ?? 0) > 0
	) {
		return applyCreditRefund(event.data);
	}

	if (event.type.startsWith("customer.") || event.type.startsWith("order.")) {
		return applyCustomerLink(event.type, event.data);
	}

	return { ok: true };
}

/**
 * Emails a paid credit order covers: what checkout asked for, capped by what
 * was actually paid after discounts and before tax (Polar `net_amount`).
 */
export function creditPackEmailsForOrder(args: {
	requestedEmails: number | undefined;
	netCents: number | undefined;
}): number {
	const requested = args.requestedEmails ?? 0;
	if (!isValidCreditPackSize(requested)) return 0;
	if (args.netCents == null || args.netCents <= 0) return 0;
	if (args.netCents >= creditPackPriceCents(requested)) return requested;
	const centsPerStep = creditPackPriceCents(creditPack.stepEmails);
	return Math.floor(args.netCents / centsPerStep) * creditPack.stepEmails;
}

/**
 * Credits to take back for a refund, as a running total for the order:
 * all of them once the refund covers what was paid, otherwise the refunded
 * share rounded up (a partial refund never leaves a fraction of a credit
 * that was not paid for).
 */
export function creditPackEmailsToRevoke(args: {
	grantedEmails: number;
	paidCents: number | undefined;
	refundedCents: number;
}): number {
	const granted = Math.max(0, args.grantedEmails);
	if (granted === 0 || args.refundedCents <= 0) return 0;
	const paid = args.paidCents ?? 0;
	if (paid <= 0 || args.refundedCents >= paid) return granted;
	return Math.min(granted, Math.ceil((granted * args.refundedCents) / paid));
}

/** Amount paid for the order after discounts, before tax. */
function orderNetCents(data: Record<string, unknown>): number | undefined {
	const net = num(field(data, "netAmount", "net_amount"));
	if (net != null) return net;
	// Older payloads: derive it, but only when both parts are present.
	const subtotal = num(field(data, "subtotalAmount", "subtotal_amount"));
	const discount = num(field(data, "discountAmount", "discount_amount"));
	if (subtotal != null && discount != null) return subtotal - discount;
	return undefined;
}

/** True when the order is for the one-time credits product. */
async function isCreditsProductOrder(
	data: Record<string, unknown>,
): Promise<boolean> {
	const productId = productIdFrom(data);
	const configured = creditsConfig.POLAR_CREDITS_PRODUCT_ID;
	if (configured) return productId === configured;
	const product = asRecord(field(data, "product", "product"));
	if (product && isCreditsProduct({ metadata: asRecord(product.metadata) })) {
		return true;
	}
	if (!productId || !livePolarBilling.enabled) return false;
	return (await polarCreditsProductId(livePolarBilling)) === productId;
}

async function applyCreditPurchase(data: Record<string, unknown>) {
	const orgId = await resolveOrganizationId(data);
	const orderId = str(data.id);
	if (!orgId || !orderId) {
		log.warn({
			message: "Polar credit order missing organization or order id",
			polarOrderId: orderId,
		});
		return { ok: false as const, reason: "organization_not_found" };
	}

	// Metadata says "credits", but only the credits product, paid in USD,
	// may grant: metadata alone does not prove what was bought.
	const currency = str(data.currency)?.toLowerCase();
	if (currency !== "usd") {
		log.warn({
			message: "Polar credit order not in USD; not granting",
			organizationId: orgId,
			polarOrderId: orderId,
			currency,
		});
		return { ok: false as const, reason: "unsupported_currency" };
	}
	if (bool(data.paid) === false) {
		return { ok: false as const, reason: "order_not_paid" };
	}
	if (!(await isCreditsProductOrder(data))) {
		log.warn({
			message: "Polar credit order is not for the credits product",
			organizationId: orgId,
			polarOrderId: orderId,
			productId: productIdFrom(data),
		});
		return { ok: false as const, reason: "not_credits_product" };
	}

	const metadata = asRecord(field(data, "metadata", "metadata"));
	const requestedEmails = num(metadata?.emails);
	const netCents = orderNetCents(data);
	const emails = creditPackEmailsForOrder({ requestedEmails, netCents });
	if (emails !== requestedEmails) {
		log.warn({
			message: "Polar credit order amount does not match the pack",
			organizationId: orgId,
			polarOrderId: orderId,
			requestedEmails,
			netCents,
			grantedEmails: emails,
		});
	}
	if (emails <= 0) return { ok: true as const, organizationId: orgId };

	const result = await db.transaction((tx) =>
		grantPrepaidCredits({ organizationId: orgId, emails, orderId, tx }),
	);
	log.info({
		message: result.granted
			? "Granted prepaid email credits"
			: "Credit order already granted",
		organizationId: orgId,
		polarOrderId: orderId,
		emails,
		balance: result.balance,
	});

	const polarCustomerId = polarCustomerIdFromEvent("order.paid", data);
	if (polarCustomerId) {
		await linkPolarCustomerToOrg({ organizationId: orgId, polarCustomerId });
	}

	return { ok: true as const, organizationId: orgId };
}

async function applyCreditRefund(data: Record<string, unknown>) {
	const orgId = await resolveOrganizationId(data);
	const orderId = str(data.id);
	if (!orgId || !orderId) {
		log.warn({
			message: "Polar credit refund missing organization or order id",
			polarOrderId: orderId,
		});
		return { ok: false as const, reason: "organization_not_found" };
	}
	const refundedCents =
		num(field(data, "refundedAmount", "refunded_amount")) ?? 0;
	const paidCents = orderNetCents(data);

	const result = await db.transaction((tx) =>
		revokeRefundedCredits({
			organizationId: orgId,
			orderId,
			refundedCents,
			emailsToRevoke: (grantedEmails, cents) =>
				creditPackEmailsToRevoke({
					grantedEmails,
					paidCents,
					refundedCents: cents,
				}),
			tx,
		}),
	);
	log.info({
		message: "Processed Polar credit pack refund",
		organizationId: orgId,
		polarOrderId: orderId,
		refundedCents,
		...result,
	});
	return { ok: true as const, organizationId: orgId };
}

async function applyCustomerLink(type: string, data: Record<string, unknown>) {
	const orgId = await resolveOrganizationId(data);
	const polarCustomerId = polarCustomerIdFromEvent(type, data);
	if (!orgId || !polarCustomerId) return { ok: true as const };

	await linkPolarCustomerToOrg({
		organizationId: orgId,
		polarCustomerId,
	});

	return { ok: true as const, organizationId: orgId };
}

async function applySubscription(data: Record<string, unknown>) {
	const orgId = await resolveOrganizationId(data);
	if (!orgId) {
		log.warn({
			message: "Polar subscription webhook missing organization mapping",
			polarSubscriptionId: str(data.id),
		});
		return { ok: false as const, reason: "organization_not_found" };
	}

	const polarSubscriptionId = str(data.id);
	const polarCustomerId = polarCustomerIdFromEvent("subscription", data);
	// Polar lookups (network) stay outside the row lock below.
	const product = asRecord(field(data, "product", "product"));
	const incomingPlanId: PlanId | null = await planIdFromPolarProduct(
		{
			id: productIdFrom(data),
			name: str(product?.name),
			metadata: asRecord(product?.metadata),
		},
		livePolarBilling.enabled ? livePolarBilling : undefined,
	);
	// A missing or unknown status (`incomplete` included) is not proof of
	// payment: it must neither grant nor revoke anything.
	const rawStatus = str(data.status) ?? "";
	const status = mapPolarSubscriptionStatus(rawStatus);
	const cancelAtPeriodEnd =
		bool(field(data, "cancelAtPeriodEnd", "cancel_at_period_end")) ?? false;
	const canceledAt = date(field(data, "canceledAt", "canceled_at")) ?? null;
	const eventPeriodStart = date(
		field(data, "currentPeriodStart", "current_period_start"),
	);
	const eventPeriodEnd = date(
		field(data, "currentPeriodEnd", "current_period_end"),
	);

	// One transaction with organization_credits locked first (the send path
	// locks the same row), so a reservation made while this runs is neither
	// overwritten nor counted twice, and concurrent Polar deliveries
	// (created / active / order.paid arrive together) apply one at a time.
	return db.transaction(async (tx) => {
		const billing = await lockOrgBilling(orgId, tx);
		const now = new Date();
		const sameSubscription =
			polarSubscriptionId != null &&
			polarSubscriptionId === billing.subscription.polarSubscriptionId;
		const linkCustomer = async () => {
			if (polarCustomerId) {
				await linkPolarCustomerToOrg({
					organizationId: orgId,
					polarCustomerId,
					tx,
				});
			}
		};

		if (status === null) {
			log.warn({
				message: "Polar subscription status not actionable; keeping state",
				organizationId: orgId,
				polarSubscriptionId,
				polarStatus: rawStatus,
			});
			await linkCustomer();
			return { ok: true as const, organizationId: orgId };
		}

		// Ended subscription (Polar `revoked`, `canceled` once the period is
		// over, or `incomplete_expired`). A cancel that only sets
		// cancel_at_period_end stays `active` and keeps the paid plan until
		// Polar revokes it. Only the subscription we granted the plan from can
		// take it away: ending a replaced or never-paid one changes nothing.
		if (status === "cancelled") {
			if (!sameSubscription) {
				log.info({
					message: "Ignoring end of a Polar subscription we do not hold",
					organizationId: orgId,
					polarSubscriptionId,
					activeSubscriptionId: billing.subscription.polarSubscriptionId,
				});
				return { ok: true as const, organizationId: orgId };
			}

			const period = await downgradeOrgToFree({ billing, tx });
			await tx
				.update(organizationSubscription)
				.set({
					planId: period.planId,
					status,
					polarCustomerId:
						polarCustomerId ?? billing.subscription.polarCustomerId,
					currentPeriodStart: period.periodStart,
					currentPeriodEnd: period.periodEnd,
					cancelAtPeriodEnd,
					canceledAt: canceledAt ?? billing.subscription.canceledAt ?? now,
					pastDueSince: null,
					updatedAt: now,
				})
				.where(eq(organizationSubscription.id, billing.subscription.id));
			await linkCustomer();
			return { ok: true as const, organizationId: orgId };
		}

		const periodStart =
			eventPeriodStart ?? billing.subscription.currentPeriodStart;
		const periodEnd = eventPeriodEnd ?? billing.subscription.currentPeriodEnd;

		// Polar retries can deliver an older event after a newer one. For the
		// same subscription, never move the period backwards (it would reset
		// usage).
		if (
			sameSubscription &&
			periodStart.getTime() < billing.subscription.currentPeriodStart.getTime()
		) {
			log.info({
				message: "Ignoring out-of-order Polar subscription event",
				organizationId: orgId,
				polarSubscriptionId,
				eventPeriodStart: periodStart.toISOString(),
				currentPeriodStart:
					billing.subscription.currentPeriodStart.toISOString(),
			});
			return { ok: true as const, organizationId: orgId };
		}

		if (!polarStatusGrantsPaidPlan(rawStatus)) {
			// trialing / past_due / unpaid / paused: not paid. Never adopt such
			// a subscription or move the org onto its plan. For the one we
			// already hold, record the status (past_due starts the send-path
			// grace clock) but keep plan and credits as they are: no refill for
			// a renewal that was not paid. The refill happens when Polar sends
			// `active` for this period.
			if (!sameSubscription) {
				log.warn({
					message: "Ignoring unpaid Polar subscription we do not hold",
					organizationId: orgId,
					polarSubscriptionId,
					polarStatus: rawStatus,
				});
				await linkCustomer();
				return { ok: true as const, organizationId: orgId };
			}
			await tx
				.update(organizationSubscription)
				.set({
					status,
					polarCustomerId:
						polarCustomerId ?? billing.subscription.polarCustomerId,
					currentPeriodStart: periodStart,
					currentPeriodEnd: periodEnd,
					cancelAtPeriodEnd,
					canceledAt,
					pastDueSince:
						status === "past_due"
							? (billing.subscription.pastDueSince ?? now)
							: null,
					updatedAt: now,
				})
				.where(eq(organizationSubscription.id, billing.subscription.id));
			await linkCustomer();
			return { ok: true as const, organizationId: orgId };
		}

		// Paid (`active`): apply the plan and, on a new period, refill.
		const periodChanged =
			billing.credits.currentPeriodStart.getTime() !== periodStart.getTime();
		if (periodChanged) {
			await closeBillingPeriod({
				organizationId: orgId,
				periodStart: billing.credits.currentPeriodStart,
				periodEnd: billing.credits.currentPeriodEnd,
				planId: billing.plan.planId,
				includedEmails: billing.credits.monthlyCredits,
				emailsUsed: billing.credits.creditsUsed,
				tx,
			});
		}

		const planChanges =
			incomingPlanId != null && incomingPlanId !== billing.plan.planId;
		let monthlyEmails = billing.plan.monthlyEmails;
		if (planChanges) {
			const next = await changeOrgPlan({
				organizationId: orgId,
				nextPlanId: incomingPlanId,
				tx,
			});
			monthlyEmails = next.monthlyEmails;
		}

		if (periodChanged) {
			await refillCreditsFromPlan({
				creditsId: billing.credits.id,
				organizationId: orgId,
				monthlyEmails,
				periodStart,
				periodEnd,
				tx,
			});
		} else if (planChanges) {
			// Mid-period plan change: the new limit applies to this period,
			// minus what was already sent (upgrade adds room, downgrade caps
			// it). Computed from the locked row in SQL, not a stale read.
			await tx
				.update(organizationCredits)
				.set({
					monthlyCredits: monthlyEmails,
					creditsRemaining: sql`GREATEST(0, ${monthlyEmails} - ${organizationCredits.creditsUsed})`,
					updatedAt: now,
				})
				.where(eq(organizationCredits.id, billing.credits.id));
		}

		await tx
			.update(organizationSubscription)
			.set({
				planId: incomingPlanId ?? billing.plan.planId,
				status,
				polarSubscriptionId:
					polarSubscriptionId ?? billing.subscription.polarSubscriptionId,
				polarCustomerId:
					polarCustomerId ?? billing.subscription.polarCustomerId,
				currentPeriodStart: periodStart,
				currentPeriodEnd: periodEnd,
				cancelAtPeriodEnd,
				canceledAt,
				pastDueSince: null,
				updatedAt: now,
			})
			.where(eq(organizationSubscription.id, billing.subscription.id));
		await linkCustomer();
		return { ok: true as const, organizationId: orgId };
	});
}
