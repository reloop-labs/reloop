import { CreditErrors } from "@reloop/credits/error/credits.error-response";
import {
	assertCanManageBilling,
	type MemberRoleLookup,
} from "@reloop/credits/lib/billing-access";
import { ensurePolarCustomerForOrg } from "@reloop/credits/lib/org-billing";
import {
	isPolarMissingCustomerError,
	livePolarBilling,
	type PolarBillingPort,
} from "@reloop/credits/lib/polar";

export async function createPortalController(args: {
	organizationId: string;
	polar?: PolarBillingPort;
	/** Signed-in user; must be an owner or admin of the org. */
	userId: string;
	memberRoleOf?: MemberRoleLookup;
}) {
	const polar = args.polar ?? livePolarBilling;
	if (!polar.enabled) {
		throw CreditErrors.billingDisabled();
	}

	await assertCanManageBilling({
		organizationId: args.organizationId,
		userId: args.userId,
		memberRoleOf: args.memberRoleOf,
	});

	const customerId = await ensurePolarCustomerForOrg({
		organizationId: args.organizationId,
		polar,
	});
	if (!customerId) {
		throw CreditErrors.polarCustomerMissing(args.organizationId);
	}

	try {
		const portal = await polar.createCustomerPortal({ customerId });
		return { url: portal.url };
	} catch (error) {
		if (!isPolarMissingCustomerError(error)) throw error;
		const retryId = await ensurePolarCustomerForOrg({
			organizationId: args.organizationId,
			polar,
		});
		if (!retryId) {
			throw CreditErrors.polarCustomerMissing(args.organizationId);
		}
		const portal = await polar.createCustomerPortal({ customerId: retryId });
		return { url: portal.url };
	}
}
