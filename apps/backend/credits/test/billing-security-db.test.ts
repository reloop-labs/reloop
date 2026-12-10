/**
 * Payments security fixes against a real Postgres, driven by the Polar
 * webhook fixtures in test/fixtures/polar. Opt-in: runs only against a
 * throwaway *_billing_audit database (it writes rows).
 *
 *   PG_URL=postgresql://reloop:reloop123@localhost:5432/reloop_billing_audit \
 *     bun test test/billing-security-db.test.ts
 */
import { afterAll, describe, expect, it } from "bun:test";
import { advancePeriod } from "@reloop/db/billing-period";
import { db } from "@reloop/db/client";
import {
	creditLedger,
	domain,
	emailLog,
	emailSend,
	member,
	organization,
	organizationCredits,
	organizationPlan,
	organizationSubscription,
	user,
} from "@reloop/db/schema";
import { getPlanLimits } from "@reloop/pricing";
import { and, eq, sql } from "drizzle-orm";
import { assertCanManageBilling } from "../src/lib/billing-access";
import { getOrProvisionOrgBilling } from "../src/lib/org-billing";
import type { PolarBillingPort } from "../src/lib/polar";
import { invalidatePolarPlanCatalog } from "../src/lib/polar-catalog";
import { handlePolarWebhookEvent } from "../src/lib/polar-webhook";
import { createCheckoutController } from "../src/routes/billing/checkout/checkout.controllers";
import { createCreditsCheckoutController } from "../src/routes/billing/credits-checkout/credits-checkout.controllers";
import { handleEmailSent } from "../src/subscribers/email.subscriber";
import { memoryStore, orderEvent, subscriptionEvent } from "./polar-fixtures";

const enabled = process.env.PG_URL?.includes("billing_audit") ?? false;
const suite = describe.skipIf(!enabled);
const day = 24 * 60 * 60 * 1000;
const created: string[] = [];

afterAll(async () => {
	for (const id of created) {
		await db.delete(organization).where(eq(organization.id, id));
		await db.delete(user).where(eq(user.id, id));
	}
});

async function newOrg(label: string): Promise<string> {
	const id = `audit_sec_${label}_${crypto.randomUUID().slice(0, 8)}`;
	await db
		.insert(organization)
		.values({ id, name: id, slug: id, createdAt: new Date() });
	created.push(id);
	await getOrProvisionOrgBilling(id);
	return id;
}

async function state(orgId: string) {
	const [credits, plan, sub, org] = await Promise.all([
		db.query.organizationCredits.findFirst({
			where: eq(organizationCredits.organizationId, orgId),
		}),
		db.query.organizationPlan.findFirst({
			where: eq(organizationPlan.organizationId, orgId),
		}),
		db.query.organizationSubscription.findFirst({
			where: eq(organizationSubscription.organizationId, orgId),
		}),
		db.query.organization.findFirst({ where: eq(organization.id, orgId) }),
	]);
	if (!credits || !plan || !sub || !org) throw new Error("missing rows");
	return { credits, plan, sub, org };
}

async function setCredits(
	orgId: string,
	values: Partial<typeof organizationCredits.$inferInsert>,
) {
	await db
		.update(organizationCredits)
		.set(values)
		.where(eq(organizationCredits.organizationId, orgId));
}

/** A Pro org paid through Polar, 5 days into its period. */
async function paidOrg(label: string) {
	const org = await newOrg(label);
	const start = new Date(Date.now() - 5 * day);
	const end = new Date(start.getTime() + 30 * day);
	await handlePolarWebhookEvent(
		subscriptionEvent({
			orgId: org,
			type: "subscription.active",
			status: "active",
			plan: "individual",
			periodStart: start,
			periodEnd: end,
		}),
	);
	return { org, start, end };
}

/** Hold the credits row lock like a send in flight, then commit `values`. */
function holdCreditsLock(
	orgId: string,
	update: (
		row: typeof organizationCredits.$inferSelect,
	) => Partial<typeof organizationCredits.$inferInsert>,
	ms = 300,
): { locked: Promise<void>; done: Promise<void> } {
	let signal: () => void = () => {};
	const locked = new Promise<void>((resolve) => {
		signal = resolve;
	});
	const done = db.transaction(async (tx) => {
		const [row] = await tx
			.select()
			.from(organizationCredits)
			.where(eq(organizationCredits.organizationId, orgId))
			.for("update");
		if (!row) throw new Error("no credits row");
		signal();
		await new Promise((r) => setTimeout(r, ms));
		await tx
			.update(organizationCredits)
			.set(update(row))
			.where(eq(organizationCredits.id, row.id));
	});
	return { locked, done };
}

const unused = async (): Promise<never> => {
	throw new Error("unused");
};

suite("C1 unpaid subscriptions never grant a plan", () => {
	it("an incomplete Pro subscription leaves a free org on free", async () => {
		const org = await newOrg("c1_incomplete");
		await handlePolarWebhookEvent(
			subscriptionEvent({
				orgId: org,
				type: "subscription.created",
				status: "incomplete",
				plan: "individual",
				periodStart: new Date(),
				periodEnd: new Date(Date.now() + 30 * day),
			}),
		);
		const s = await state(org);
		expect(s.plan.planId).toBe("free");
		expect(s.credits.monthlyCredits).toBe(getPlanLimits("free").monthlyEmails);
		expect(s.sub.polarSubscriptionId).toBeNull();
	});

	it("unpaid, trialing and a missing status do not grant either", async () => {
		const org = await newOrg("c1_unpaid");
		for (const status of ["unpaid", "trialing", "past_due"]) {
			await handlePolarWebhookEvent(
				subscriptionEvent({
					orgId: org,
					status,
					plan: "startup",
					periodStart: new Date(),
					periodEnd: new Date(Date.now() + 30 * day),
				}),
			);
		}
		const missing = subscriptionEvent({
			orgId: org,
			status: "active",
			plan: "startup",
			periodStart: new Date(),
			periodEnd: new Date(Date.now() + 30 * day),
		});
		delete missing.data.status;
		await handlePolarWebhookEvent(missing);
		expect((await state(org)).plan.planId).toBe("free");
	});

	it("a past_due renewal keeps the plan but does not refill", async () => {
		const { org, end } = await paidOrg("c1_pastdue");
		await setCredits(org, { creditsUsed: 1234, creditsRemaining: 48_766 });
		const next = {
			periodStart: end,
			periodEnd: new Date(end.getTime() + 30 * day),
		};

		await handlePolarWebhookEvent(
			subscriptionEvent({
				orgId: org,
				status: "past_due",
				plan: "individual",
				...next,
			}),
		);
		let s = await state(org);
		expect(s.plan.planId).toBe("individual");
		expect(s.sub.status).toBe("past_due");
		expect(s.credits.creditsUsed).toBe(1234);

		// Paid: now the new period starts and credits refill.
		await handlePolarWebhookEvent(
			subscriptionEvent({
				orgId: org,
				status: "active",
				plan: "individual",
				...next,
			}),
		);
		s = await state(org);
		expect(s.sub.status).toBe("active");
		expect(s.credits.creditsUsed).toBe(0);
		expect(s.credits.currentPeriodStart.getTime()).toBe(end.getTime());
	});

	it("an expired never-paid subscription does not cancel the one we hold", async () => {
		const { org } = await paidOrg("c1_expired");
		await handlePolarWebhookEvent(
			subscriptionEvent({
				orgId: org,
				status: "incomplete_expired",
				plan: "startup",
				subscriptionId: `sub_other_${org}`,
				periodStart: new Date(),
				periodEnd: new Date(Date.now() + 30 * day),
			}),
		);
		const s = await state(org);
		expect(s.plan.planId).toBe("individual");
		expect(s.sub.status).toBe("active");
	});
});

suite("C2 order events link the real Polar customer", () => {
	it("order.created stores customer_id, not the order id", async () => {
		const org = await newOrg("c2");
		await handlePolarWebhookEvent(
			orderEvent({
				orgId: org,
				type: "order.created",
				orderId: `ord_${org}`,
				customerId: `cus_real_${org}`,
			}),
		);
		const s = await state(org);
		expect(s.org.externalCustomerId).toBe(`cus_real_${org}`);
		expect(s.sub.polarCustomerId).toBe(`cus_real_${org}`);
	});
});

suite("C3 refunds take back unused credits", () => {
	async function boughtPack(label: string) {
		const org = await newOrg(label);
		const orderId = `ord_${org}`;
		await handlePolarWebhookEvent(orderEvent({ orgId: org, orderId }));
		expect((await state(org)).credits.prepaidCredits).toBe(10_000);
		return { org, orderId };
	}

	const refunded = (org: string, orderId: string, cents: number) =>
		orderEvent({
			orgId: org,
			orderId,
			type: "order.refunded",
			data: {
				status: cents >= 500 ? "refunded" : "partially_refunded",
				refunded_amount: cents,
			},
		});

	it("a full refund revokes what is left, never below zero", async () => {
		const { org, orderId } = await boughtPack("c3_full");
		await setCredits(org, { prepaidCredits: 6_000 }); // 4,000 already used
		await handlePolarWebhookEvent(refunded(org, orderId, 500));
		await handlePolarWebhookEvent(refunded(org, orderId, 500)); // redelivery

		const s = await state(org);
		expect(s.credits.prepaidCredits).toBe(0);
		expect(s.plan.planId).toBe("free");
		const steps = await db.query.creditLedger.findMany({
			where: and(
				eq(creditLedger.organizationId, org),
				eq(creditLedger.entryType, "refund"),
			),
		});
		expect(steps).toHaveLength(1);
		expect(steps[0]?.delta).toBe(-6_000);
		expect(steps[0]?.reason).toContain("4,000 already used");
	});

	it("partial refunds revoke their share once each", async () => {
		const { org, orderId } = await boughtPack("c3_partial");
		await handlePolarWebhookEvent(refunded(org, orderId, 100)); // 20%
		expect((await state(org)).credits.prepaidCredits).toBe(8_000);
		await handlePolarWebhookEvent(refunded(org, orderId, 300)); // 60% total
		expect((await state(org)).credits.prepaidCredits).toBe(4_000);
		await handlePolarWebhookEvent(refunded(org, orderId, 100)); // stale
		expect((await state(org)).credits.prepaidCredits).toBe(4_000);
		expect((await state(org)).plan.planId).toBe("payg");
	});
});

suite("C4 credit packs grant only what was paid for", () => {
	it("a 100% discount grants nothing", async () => {
		const org = await newOrg("c4_discount");
		await handlePolarWebhookEvent(
			orderEvent({
				orgId: org,
				data: { discount_amount: 500, net_amount: 0, total_amount: 0 },
			}),
		);
		const s = await state(org);
		expect(s.credits.prepaidCredits).toBe(0);
		expect(s.plan.planId).toBe("free");
	});

	it("a non-USD order grants nothing", async () => {
		const org = await newOrg("c4_currency");
		await handlePolarWebhookEvent(
			orderEvent({ orgId: org, data: { currency: "jpy", net_amount: 500 } }),
		);
		expect((await state(org)).credits.prepaidCredits).toBe(0);
	});

	it("credits metadata on another product grants nothing", async () => {
		const org = await newOrg("c4_product");
		await handlePolarWebhookEvent(
			orderEvent({
				orgId: org,
				data: {
					product_id: "prod_sticker",
					product: { id: "prod_sticker", name: "Sticker", metadata: {} },
				},
			}),
		);
		expect((await state(org)).credits.prepaidCredits).toBe(0);
	});

	it("metadata naming another org than the customer grants nothing", async () => {
		const org = await newOrg("c4_victim");
		const payer = await newOrg("c4_payer");
		const event = orderEvent({ orgId: payer });
		event.data.metadata = {
			...(event.data.metadata as Record<string, unknown>),
			organization_id: org,
		};
		await handlePolarWebhookEvent(event);
		expect((await state(org)).credits.prepaidCredits).toBe(0);
	});

	it("the credit pack checkout turns discount codes off", async () => {
		const org = await newOrg("c4_checkout");
		let sent: Parameters<PolarBillingPort["createCheckout"]>[0] | null = null;
		await createCreditsCheckoutController({
			organizationId: org,
			userId: "user_owner",
			emails: 10_000,
			memberRoleOf: async () => "owner",
			polar: {
				enabled: true,
				listProducts: async () => [],
				listOneTimeProducts: async () => [
					{
						id: "prod_credits",
						name: "Credits",
						metadata: { reloop_kind: "credits" },
					},
				],
				createOrGetCustomer: unused,
				createCheckout: async (input) => {
					sent = input;
					return { id: "chk_1", url: "https://polar.test/chk_1" };
				},
				createCustomerPortal: unused,
				updateSubscription: unused,
				ingestEmailEvents: async () => {},
			},
		});
		expect(sent).not.toBeNull();
		expect(sent?.allowDiscountCodes).toBe(false);
	});
});

suite("H1 rollover and webhooks never erase a concurrent reservation", () => {
	it("a read during a send's rollover does not reset its reservation", async () => {
		const org = await newOrg("h1_rollover");
		const start = new Date(Date.now() - 40 * day);
		await setCredits(org, {
			currentPeriodStart: start,
			currentPeriodEnd: new Date(start.getTime() + 30 * day),
			creditsUsed: 100,
		});
		// The send path rolls the period over and reserves 5 under the lock.
		const send = holdCreditsLock(org, (row) => {
			const next = advancePeriod({
				periodStart: row.currentPeriodStart,
				periodEnd: row.currentPeriodEnd,
				now: new Date(),
			});
			return {
				currentPeriodStart: next.periodStart,
				currentPeriodEnd: next.periodEnd,
				creditsUsed: 5,
				creditsRemaining: row.monthlyCredits - 5,
			};
		});
		await send.locked;
		await Promise.all([send.done, getOrProvisionOrgBilling(org)]);
		expect((await state(org)).credits.creditsUsed).toBe(5);
	});

	it("a mid-period upgrade counts a reservation made while it ran", async () => {
		const { org, start, end } = await paidOrg("h1_upgrade");
		const send = holdCreditsLock(org, (row) => ({
			creditsUsed: row.creditsUsed + 1_000,
			creditsRemaining: row.creditsRemaining - 1_000,
		}));
		await send.locked;
		await Promise.all([
			send.done,
			handlePolarWebhookEvent(
				subscriptionEvent({
					orgId: org,
					status: "active",
					plan: "startup",
					periodStart: start,
					periodEnd: end,
				}),
			),
		]);
		const { credits, plan } = await state(org);
		expect(plan.planId).toBe("startup");
		expect(credits.creditsUsed).toBe(1_000);
		expect(credits.creditsRemaining).toBe(plan.monthlyEmails - 1_000);
	});
});

suite("H3/H4 billing actions", () => {
	it("members cannot manage billing; owners and admins can", async () => {
		const org = await newOrg("h3");
		await db
			.insert(user)
			.values({ id: org, name: org, email: `${org}@example.test` });
		await db.insert(member).values({
			id: `mem_${org}`,
			organizationId: org,
			userId: org,
			role: "member",
			createdAt: new Date(),
		});
		await expect(
			assertCanManageBilling({ organizationId: org, userId: org }),
		).rejects.toMatchObject({ status: 403 });
		await db
			.update(member)
			.set({ role: "admin" })
			.where(eq(member.id, `mem_${org}`));
		await assertCanManageBilling({ organizationId: org, userId: org });
		// Same user, another org: not a member there.
		const other = await newOrg("h3_other");
		await expect(
			assertCanManageBilling({ organizationId: other, userId: org }),
		).rejects.toMatchObject({ status: 403 });
	});

	it("no second subscription while a past_due one is live", async () => {
		const { org } = await paidOrg("h4");
		await db
			.update(organizationSubscription)
			.set({ status: "past_due", pastDueSince: new Date() })
			.where(eq(organizationSubscription.organizationId, org));
		invalidatePolarPlanCatalog();
		let checkouts = 0;
		await expect(
			createCheckoutController({
				organizationId: org,
				userId: "user_owner",
				planId: "startup",
				memberRoleOf: async () => "owner",
				polar: {
					enabled: true,
					listProducts: async () => [
						{
							id: "prod_startup",
							name: "Growth",
							metadata: { plan_id: "startup" },
						},
					],
					listOneTimeProducts: async () => [],
					createOrGetCustomer: unused,
					createCheckout: async () => {
						checkouts += 1;
						return { id: "chk_2", url: "https://polar.test/chk_2" };
					},
					createCustomerPortal: unused,
					updateSubscription: unused,
					ingestEmailEvents: async () => {},
				},
			}),
		).rejects.toMatchObject({ status: 409 });
		expect(checkouts).toBe(0);
		invalidatePolarPlanCatalog();
	});
});

suite("H5 a duplicated email.sent event is recorded once", () => {
	it("two copies processed at once write one email_send row", async () => {
		const org = await newOrg("h5");
		await db
			.insert(user)
			.values({ id: org, name: org, email: `${org}@example.test` });
		const [d] = await db
			.insert(domain)
			.values({ domain: `${org}.test`, organizationId: org, userId: org })
			.returning();
		if (!d) throw new Error("domain insert failed");
		const [log] = await db
			.insert(emailLog)
			.values({
				messageId: `<${org}@example.test>`,
				organizationId: org,
				domainId: d.id,
				fromEmail: `a@${org}.test`,
				toEmails: ["b@example.test"],
				subject: "hi",
			})
			.returning();
		if (!log) throw new Error("email_log insert failed");
		const payload = {
			organizationId: org,
			emailLogId: log.id,
			recipientCount: 3,
			creditsReserved: false,
			timestamp: new Date().toISOString(),
		};
		const store = memoryStore();
		await Promise.all([
			handleEmailSent(payload, store),
			handleEmailSent(payload, store),
		]);
		const [row] = await db
			.select({ n: sql<number>`count(*)::int` })
			.from(emailSend)
			.where(eq(emailSend.emailLogId, log.id));
		expect(row?.n).toBe(1);
		expect((await state(org)).credits.creditsUsed).toBe(3);
	});
});
