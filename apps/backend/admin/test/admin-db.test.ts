/**
 * Admin actions against a real Postgres: suppression scoping, audit
 * atomicity, audited content reads, spam-ban scope and credit top-ups.
 *
 * Opt-in because it writes rows (all namespaced and removed afterwards):
 *
 *   ADMIN_DB_TESTS=1 bun test test/admin-db.test.ts
 */
import { afterAll, describe, expect, test } from "bun:test";
import { topupCreditsController } from "@reloop/admin/routes/admin/credits/credits.controllers";
import { getEmailController } from "@reloop/admin/routes/admin/emails/emails.controllers";
import { updateOrganizationStatusController } from "@reloop/admin/routes/admin/organizations/organizations.controllers";
import { blockOrgForSpamController } from "@reloop/admin/routes/admin/spam/spam.controllers";
import { removeSuppressionController } from "@reloop/admin/routes/admin/suppressions/suppressions.controllers";
import {
	createStartupApplicationController,
	updateStartupApplicationController,
} from "@reloop/admin/routes/landing/startup-application.controllers";
import { db } from "@reloop/db/client";
import {
	adminAuditLog,
	contact,
	creditLedger,
	domain,
	emailLog,
	member,
	organization,
	startupApplication,
	user,
} from "@reloop/db/schema";
import { and, eq, inArray } from "drizzle-orm";

const suite = describe.skipIf(process.env.ADMIN_DB_TESTS !== "1");

const tag = `admtest_${crypto.randomUUID().slice(0, 8)}`;
const orgIds: string[] = [];
const userIds: string[] = [];
const startupIds: string[] = [];
/** An actor id with no user row: the audit insert fails its foreign key. */
const GHOST_ACTOR = `${tag}_ghost`;

async function newUser(
	label: string,
	role: "user" | "super-admin" = "user",
): Promise<string> {
	const id = `${tag}_${label}`;
	await db.insert(user).values({
		id,
		name: id,
		email: `${id}@example.test`,
		role,
	});
	userIds.push(id);
	return id;
}

async function newOrg(label: string): Promise<string> {
	const id = `${tag}_${label}`;
	await db.insert(organization).values({
		id,
		name: id,
		slug: id,
		createdAt: new Date(),
	});
	orgIds.push(id);
	return id;
}

async function auditRows(resourceId: string) {
	return db
		.select()
		.from(adminAuditLog)
		.where(eq(adminAuditLog.resourceId, resourceId));
}

afterAll(async () => {
	if (process.env.ADMIN_DB_TESTS !== "1") return;
	if (startupIds.length > 0) {
		await db
			.delete(startupApplication)
			.where(inArray(startupApplication.id, startupIds));
	}
	if (orgIds.length > 0) {
		await db.delete(organization).where(inArray(organization.id, orgIds));
	}
	if (userIds.length > 0) {
		// Cascades the audit rows these users wrote.
		await db.delete(user).where(inArray(user.id, userIds));
	}
});

suite("suppression removal is scoped to one organization", () => {
	test("clears the selected org only and records the override", async () => {
		const owner = await newUser("supp_owner");
		const admin = await newUser("supp_admin", "super-admin");
		const orgA = await newOrg("supp_a");
		const orgB = await newOrg("supp_b");
		const email = `${tag}-bounced@example.test`;
		const [rowA] = await db
			.insert(contact)
			.values({
				email,
				organizationId: orgA,
				userId: owner,
				status: "blocked",
				suppressionReason: "hard_bounce",
				suppressedAt: new Date(),
			})
			.returning({ id: contact.id });
		const [rowB] = await db
			.insert(contact)
			.values({
				email: email.toUpperCase(),
				organizationId: orgB,
				userId: owner,
				status: "unsubscribed",
				suppressionReason: "spam_complaint",
				suppressedAt: new Date(),
			})
			.returning({ id: contact.id });
		if (!rowA || !rowB) throw new Error("fixture insert failed");

		const result = await removeSuppressionController({
			contactId: rowA.id,
			actorUserId: admin,
		});
		expect(result.cleared).toBe(1);

		const a = await db.query.contact.findFirst({
			where: eq(contact.id, rowA.id),
		});
		expect(a?.status).toBe("subscribed");
		expect(a?.suppressionReason).toBeNull();
		expect(a?.unsuppressedAt).toBeInstanceOf(Date);

		// The other org's complaint is its own compliance record: untouched.
		const b = await db.query.contact.findFirst({
			where: eq(contact.id, rowB.id),
		});
		expect(b?.status).toBe("unsubscribed");
		expect(b?.suppressionReason).toBe("spam_complaint");

		const audit = await auditRows(rowA.id);
		expect(audit.map((r) => r.action)).toEqual(["suppression.removed"]);
	});

	test("keeps a person's own unsubscribe when clearing a bounce", async () => {
		const owner = await newUser("supp_owner2");
		const admin = await newUser("supp_admin2", "super-admin");
		const org = await newOrg("supp_c");
		const [row] = await db
			.insert(contact)
			.values({
				email: `${tag}-unsub@example.test`,
				organizationId: org,
				userId: owner,
				status: "unsubscribed",
				suppressionReason: "mailbox_full",
			})
			.returning({ id: contact.id });
		if (!row) throw new Error("fixture insert failed");
		await removeSuppressionController({
			contactId: row.id,
			actorUserId: admin,
		});
		const after = await db.query.contact.findFirst({
			where: eq(contact.id, row.id),
		});
		expect(after?.status).toBe("unsubscribed");
		expect(after?.suppressionReason).toBeNull();
	});

	test("rolls back when the audit row cannot be written", async () => {
		const owner = await newUser("supp_owner3");
		const org = await newOrg("supp_d");
		const [row] = await db
			.insert(contact)
			.values({
				email: `${tag}-rollback@example.test`,
				organizationId: org,
				userId: owner,
				status: "blocked",
				suppressionReason: "hard_bounce",
			})
			.returning({ id: contact.id });
		if (!row) throw new Error("fixture insert failed");
		await expect(
			removeSuppressionController({
				contactId: row.id,
				actorUserId: GHOST_ACTOR,
			}),
		).rejects.toThrow();
		const after = await db.query.contact.findFirst({
			where: eq(contact.id, row.id),
		});
		expect(after?.status).toBe("blocked");
		expect(after?.suppressionReason).toBe("hard_bounce");
	});
});

suite("admin changes and their audit rows commit together", () => {
	test("organization status change rolls back if the audit fails", async () => {
		const org = await newOrg("status");
		await expect(
			updateOrganizationStatusController({
				organizationId: org,
				status: "suspended",
				actorUserId: GHOST_ACTOR,
			}),
		).rejects.toThrow();
		const after = await db.query.organization.findFirst({
			where: eq(organization.id, org),
		});
		expect(after?.status).toBe("active");
	});

	test("startup application reviews are audited", async () => {
		const admin = await newUser("startup_admin", "super-admin");
		const app = await createStartupApplicationController({
			email: `${tag}-founder@example.test`,
			fullName: "Founder",
			company: tag,
			useCase: "testing",
		});
		startupIds.push(app.id);
		await updateStartupApplicationController(
			app.id,
			{ status: "rejected", reviewNote: "not a fit" },
			admin,
		);
		const audit = await auditRows(app.id);
		expect(audit.map((r) => r.action)).toEqual([
			"startup_application.rejected",
		]);
		expect(audit[0]?.actorUserId).toBe(admin);
	});
});

suite("reading customer email content is audited", () => {
	test("email detail writes an audit row, and fails closed", async () => {
		const owner = await newUser("mail_owner");
		const admin = await newUser("mail_admin", "super-admin");
		const org = await newOrg("mail");
		const [d] = await db
			.insert(domain)
			.values({
				domain: `${tag}.example.test`,
				organizationId: org,
				userId: owner,
			})
			.returning({ id: domain.id });
		if (!d) throw new Error("fixture insert failed");
		const [mail] = await db
			.insert(emailLog)
			.values({
				messageId: `<${tag}@example.test>`,
				organizationId: org,
				domainId: d.id,
				fromEmail: `hi@${tag}.example.test`,
				toEmails: ["someone@example.test"],
				subject: "private",
			})
			.returning({ id: emailLog.id });
		if (!mail) throw new Error("fixture insert failed");

		const detail = await getEmailController(mail.id, admin);
		expect(detail.id).toBe(mail.id);
		const audit = await auditRows(mail.id);
		expect(audit.map((r) => r.action)).toEqual(["email.content_viewed"]);
		expect(audit[0]?.organizationId).toBe(org);

		await expect(getEmailController(mail.id, GHOST_ACTOR)).rejects.toThrow();
	});
});

suite("spam block with banUsers", () => {
	test("never bans platform admins or the acting admin", async () => {
		const actor = await newUser("spam_actor", "super-admin");
		const otherAdmin = await newUser("spam_other_admin", "super-admin");
		const spammer = await newUser("spam_member");
		const org = await newOrg("spam");
		for (const userId of [actor, otherAdmin, spammer]) {
			await db.insert(member).values({
				id: `${org}_${userId}`,
				organizationId: org,
				userId,
				role: "member",
				createdAt: new Date(),
			});
		}
		const result = await blockOrgForSpamController({
			organizationId: org,
			reason: "test",
			banUsers: true,
			actorUserId: actor,
		});
		expect(result.bannedUserCount).toBe(1);
		const rows = await db
			.select({ id: user.id, banned: user.banned })
			.from(user)
			.where(inArray(user.id, [actor, otherAdmin, spammer]));
		const banned = new Map(rows.map((r) => [r.id, r.banned]));
		expect(banned.get(spammer)).toBe(true);
		expect(banned.get(actor)).toBe(false);
		expect(banned.get(otherAdmin)).toBe(false);
	});
});

suite("credit top-up", () => {
	test("ledger balanceAfter is exact under concurrent top-ups", async () => {
		const admin = await newUser("credits_admin", "super-admin");
		const org = await newOrg("credits");
		await topupCreditsController({
			organizationId: org,
			amount: 1,
			actorUserId: admin,
		});
		await Promise.all(
			Array.from({ length: 5 }, () =>
				topupCreditsController({
					organizationId: org,
					amount: 10,
					actorUserId: admin,
				}),
			),
		);
		const ledger = await db
			.select({ balanceAfter: creditLedger.balanceAfter })
			.from(creditLedger)
			.where(
				and(
					eq(creditLedger.organizationId, org),
					eq(creditLedger.entryType, "manual_adjustment"),
				),
			);
		const balances = ledger.map((r) => r.balanceAfter).sort((a, b) => a - b);
		// Every entry records a distinct running balance; the stale-read bug
		// wrote the same balanceAfter for racing top-ups.
		expect(new Set(balances).size).toBe(6);
		const first = balances[0] ?? 0;
		expect(balances).toEqual([0, 10, 20, 30, 40, 50].map((d) => first + d));
	});

	test("rejects fractional and oversized amounts", async () => {
		const admin = await newUser("credits_admin2", "super-admin");
		const org = await newOrg("credits2");
		await expect(
			topupCreditsController({
				organizationId: org,
				amount: 1.5,
				actorUserId: admin,
			}),
		).rejects.toMatchObject({ status: 400 });
		await expect(
			topupCreditsController({
				organizationId: org,
				amount: 5_000_000_000,
				actorUserId: admin,
			}),
		).rejects.toMatchObject({ status: 400 });
	});
});
