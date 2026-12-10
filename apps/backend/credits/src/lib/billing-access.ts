import { CreditErrors } from "@reloop/credits/error/credits.error-response";
import { db } from "@reloop/db/client";
import { member } from "@reloop/db/schema";
import { and, eq } from "drizzle-orm";

/**
 * Roles that hold `billing: ["update"]` in packages/auth/src/permissions.ts.
 * Plain members can use the product but must not start charges on the
 * org's card or open the Polar portal (cancel, change card, see invoices).
 */
const BILLING_MANAGER_ROLES = new Set(["owner", "admin"]);

/** Better Auth stores multiple roles comma-separated ("admin,member"). */
export function isBillingManagerRole(role: string | null | undefined): boolean {
	return (role ?? "")
		.split(",")
		.some((part) => BILLING_MANAGER_ROLES.has(part.trim()));
}

export type MemberRoleLookup = (args: {
	organizationId: string;
	userId: string;
}) => Promise<string | null>;

export const memberRoleFromDb: MemberRoleLookup = async ({
	organizationId,
	userId,
}) => {
	const row = await db.query.member.findFirst({
		where: and(
			eq(member.organizationId, organizationId),
			eq(member.userId, userId),
		),
		columns: { role: true },
	});
	return row?.role ?? null;
};

/** Throws 403 unless the signed-in user is an owner or admin of the org. */
export async function assertCanManageBilling(args: {
	organizationId: string;
	userId: string;
	memberRoleOf?: MemberRoleLookup;
}): Promise<void> {
	const lookup = args.memberRoleOf ?? memberRoleFromDb;
	const role = await lookup({
		organizationId: args.organizationId,
		userId: args.userId,
	});
	if (!isBillingManagerRole(role)) {
		throw CreditErrors.billingForbidden();
	}
}
