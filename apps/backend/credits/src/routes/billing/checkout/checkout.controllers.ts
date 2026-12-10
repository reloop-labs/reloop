import { creditsConfig } from "@reloop/credits/credits.config";
import { CreditErrors } from "@reloop/credits/error/credits.error-response";
import {
	assertCanManageBilling,
	type MemberRoleLookup,
} from "@reloop/credits/lib/billing-access";
import {
	ensurePolarCustomerForOrg,
	getOrProvisionOrgBilling,
} from "@reloop/credits/lib/org-billing";
import {
	isPolarMissingSubscriptionError,
	isPolarPaymentFailedError,
	livePolarBilling,
	type PolarBillingPort,
} from "@reloop/credits/lib/polar";
import { polarProductIdForPlan } from "@reloop/credits/lib/polar-catalog";
import { isCheckoutPlanId } from "@reloop/pricing";

export function canProratePolarPlanChange(args: {
	currentPlanId: string;
	polarSubscriptionId: string | null;
	status: string;
}): boolean {
	if (!args.polarSubscriptionId) return false;
	if (args.currentPlanId === "free") return false;
	return args.status === "active" || args.status === "trialing";
}

/**
 * True while Polar may still bill the stored subscription. A new checkout
 * then would create a second subscription billed alongside the first, so
 * plan changes must go through the existing one (proration) or the portal.
 */
export function hasLivePolarSubscription(args: {
	polarSubscriptionId: string | null;
	status: string;
}): boolean {
	return args.polarSubscriptionId != null && args.status !== "cancelled";
}

export async function createCheckoutController(args: {
	organizationId: string;
	/** Signed-in user; must be an owner or admin of the org. */
	userId: string;
	planId: string;
	polar?: PolarBillingPort;
	memberRoleOf?: MemberRoleLookup;
}) {
	if (!isCheckoutPlanId(args.planId)) {
		throw CreditErrors.invalidCheckoutPlan(args.planId);
	}

	const polar = args.polar ?? livePolarBilling;
	if (!polar.enabled) {
		throw CreditErrors.billingDisabled();
	}

	// Before any Polar call: a PATCH below invoices the saved card at once.
	await assertCanManageBilling({
		organizationId: args.organizationId,
		userId: args.userId,
		memberRoleOf: args.memberRoleOf,
	});

	const productId = await polarProductIdForPlan(args.planId, polar);
	if (!productId) {
		throw CreditErrors.polarNotConfigured(args.planId);
	}

	const billing = await getOrProvisionOrgBilling(args.organizationId);
	if (billing.plan.planId === args.planId) {
		throw CreditErrors.alreadyOnPlan(args.planId);
	}

	const polarSubscriptionId = billing.subscription.polarSubscriptionId;
	if (
		canProratePolarPlanChange({
			currentPlanId: billing.plan.planId,
			polarSubscriptionId,
			status: billing.subscription.status,
		}) &&
		polarSubscriptionId
	) {
		try {
			const updated = await polar.updateSubscription({
				subscriptionId: polarSubscriptionId,
				productId,
			});
			return {
				url: creditsConfig.BILLING_SUCCESS_URL,
				checkoutId: updated.id,
			};
		} catch (error) {
			if (isPolarPaymentFailedError(error)) {
				throw CreditErrors.polarPaymentFailed();
			}
			if (!isPolarMissingSubscriptionError(error)) throw error;
			// Polar no longer has the subscription: a fresh checkout is safe.
		}
	} else if (
		hasLivePolarSubscription({
			polarSubscriptionId,
			status: billing.subscription.status,
		})
	) {
		// past_due / paused (or an inconsistent free+live row): never open a
		// second subscription next to one Polar is still billing.
		throw CreditErrors.subscriptionNeedsAttention(billing.subscription.status);
	}

	const polarCustomerId = await ensurePolarCustomerForOrg({
		organizationId: args.organizationId,
		polar,
	});

	const checkout = await polar.createCheckout({
		productId,
		externalCustomerId: args.organizationId,
		customerId: polarCustomerId ?? undefined,
		successUrl: creditsConfig.BILLING_SUCCESS_URL,
		returnUrl: creditsConfig.BILLING_RETURN_URL,
		metadata: {
			organization_id: args.organizationId,
			plan_id: args.planId,
		},
	});

	return { url: checkout.url, checkoutId: checkout.id };
}
