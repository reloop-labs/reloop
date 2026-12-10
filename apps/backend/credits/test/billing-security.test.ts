/**
 * Payments security fixes that need no database (the DB-backed cases are in
 * billing-security-db.test.ts). Each block names the finding it covers from
 * scratch/port-plans/credits.md.
 */
import { describe, expect, test } from "bun:test";
import {
	mapPolarSubscriptionStatus,
	polarStatusGrantsPaidPlan,
} from "@reloop/pricing";
import { isBillingManagerRole } from "../src/lib/billing-access";
import { claimBusEvent } from "../src/lib/idempotency";
import { describeSecretEnv, polarEnvSnapshot } from "../src/lib/polar";
import { polarCheckoutBody, polarEmailEventsBody } from "../src/lib/polar-http";
import {
	creditPackEmailsForOrder,
	creditPackEmailsToRevoke,
	polarCustomerIdFromEvent,
} from "../src/lib/polar-webhook";
import { createCheckoutController } from "../src/routes/billing/checkout/checkout.controllers";
import { createCreditsCheckoutController } from "../src/routes/billing/credits-checkout/credits-checkout.controllers";
import { createPortalController } from "../src/routes/billing/subscription/portal.controllers";
import { processPolarWebhook } from "../src/routes/webhooks/polar.route";
import {
	memoryStore,
	orderEvent,
	signedDelivery,
	subscriptionEvent,
} from "./polar-fixtures";

const STANDARD_SECRET = `whsec_${Buffer.from("reloop-security-test").toString("base64")}`;

describe("C1: only paid subscription states grant a plan", () => {
	test("incomplete is not mapped (so it can never grant)", () => {
		expect(mapPolarSubscriptionStatus("incomplete")).toBeNull();
		expect(mapPolarSubscriptionStatus("something_new")).toBeNull();
	});

	test("incomplete_expired ends the subscription", () => {
		expect(mapPolarSubscriptionStatus("incomplete_expired")).toBe("cancelled");
	});

	test("only active grants", () => {
		expect(polarStatusGrantsPaidPlan("active")).toBe(true);
		for (const status of [
			"incomplete",
			"incomplete_expired",
			"trialing",
			"past_due",
			"unpaid",
			"paused",
			"canceled",
			"",
		]) {
			expect(polarStatusGrantsPaidPlan(status)).toBe(false);
		}
	});
});

describe("C2: the Polar customer id comes from the right field", () => {
	test("order events use customer_id, not the order id", () => {
		const event = orderEvent({
			orgId: "org_1",
			type: "order.created",
			orderId: "ord_1",
			customerId: "cus_1",
		});
		expect(polarCustomerIdFromEvent(event.type, event.data)).toBe("cus_1");
	});

	test("customer events use the payload id", () => {
		expect(polarCustomerIdFromEvent("customer.updated", { id: "cus_2" })).toBe(
			"cus_2",
		);
	});
});

describe("C3: refund math", () => {
	test("a full refund revokes the whole pack", () => {
		expect(
			creditPackEmailsToRevoke({
				grantedEmails: 10_000,
				paidCents: 500,
				refundedCents: 500,
			}),
		).toBe(10_000);
	});

	test("a partial refund revokes its share, rounded up", () => {
		expect(
			creditPackEmailsToRevoke({
				grantedEmails: 10_000,
				paidCents: 500,
				refundedCents: 101,
			}),
		).toBe(2_020);
	});

	test("nothing granted, nothing to revoke", () => {
		expect(
			creditPackEmailsToRevoke({
				grantedEmails: 0,
				paidCents: 500,
				refundedCents: 500,
			}),
		).toBe(0);
	});
});

describe("C4: credit packs are sized by the amount paid", () => {
	test("a 100% discount buys nothing", () => {
		expect(
			creditPackEmailsForOrder({ requestedEmails: 10_000, netCents: 0 }),
		).toBe(0);
	});

	test("credit pack checkouts turn discount codes off", () => {
		const body = polarCheckoutBody({
			productId: "prod_credits",
			externalCustomerId: "org_1",
			successUrl: "https://example.test/ok",
			metadata: {},
			priceCents: 500,
			allowDiscountCodes: false,
		});
		expect(body.allow_discount_codes).toBe(false);
	});

	test("plan checkouts leave Polar's default alone", () => {
		const body = polarCheckoutBody({
			productId: "prod_pro",
			externalCustomerId: "org_1",
			successUrl: "https://example.test/ok",
			metadata: {},
		});
		expect("allow_discount_codes" in body).toBe(false);
	});
});

describe("H3: billing actions need an owner or admin", () => {
	const polar = {
		enabled: true,
		listProducts: async () => [
			{ id: "prod_pro", name: "Pro", metadata: { plan_id: "individual" } },
		],
		listOneTimeProducts: async () => [],
		createOrGetCustomer: async () => {
			throw new Error("must not reach Polar");
		},
		createCheckout: async () => {
			throw new Error("must not reach Polar");
		},
		createCustomerPortal: async () => {
			throw new Error("must not reach Polar");
		},
		updateSubscription: async () => {
			throw new Error("must not reach Polar");
		},
		ingestEmailEvents: async () => {},
	};
	const asMember = async () => "member";

	test("roles", () => {
		expect(isBillingManagerRole("owner")).toBe(true);
		expect(isBillingManagerRole("admin")).toBe(true);
		expect(isBillingManagerRole("member,admin")).toBe(true);
		expect(isBillingManagerRole("member")).toBe(false);
		expect(isBillingManagerRole(null)).toBe(false);
	});

	test("a member cannot upgrade", async () => {
		await expect(
			createCheckoutController({
				organizationId: "org_1",
				userId: "user_member",
				planId: "individual",
				polar,
				memberRoleOf: asMember,
			}),
		).rejects.toMatchObject({ status: 403 });
	});

	test("a member cannot buy credits", async () => {
		await expect(
			createCreditsCheckoutController({
				organizationId: "org_1",
				userId: "user_member",
				emails: 10_000,
				polar,
				memberRoleOf: asMember,
			}),
		).rejects.toMatchObject({ status: 403 });
	});

	test("a member cannot open the billing portal", async () => {
		await expect(
			createPortalController({
				organizationId: "org_1",
				userId: "user_member",
				polar,
				memberRoleOf: asMember,
			}),
		).rejects.toMatchObject({ status: 403 });
	});

	test("a non-member cannot either", async () => {
		await expect(
			createPortalController({
				organizationId: "org_1",
				userId: "user_outsider",
				polar,
				memberRoleOf: async () => null,
			}),
		).rejects.toMatchObject({ status: 403 });
	});
});

describe("H5: usage metering is idempotent", () => {
	test("Polar meter events carry a stable external_id per charge", () => {
		const first = polarEmailEventsBody({
			externalCustomerId: "org_1",
			count: 3,
			idempotencyKey: "email:log_1",
		});
		const again = polarEmailEventsBody({
			externalCustomerId: "org_1",
			count: 3,
			idempotencyKey: "email:log_1",
		});
		expect(first).toEqual(again);
		expect(first.events.map((e) => e.external_id)).toEqual([
			"email:log_1:0",
			"email:log_1:1",
			"email:log_1:2",
		]);
	});

	test("a bus event is claimed once", async () => {
		const store = memoryStore();
		expect(await claimBusEvent(store, "email-sent:log_1")).toBe(true);
		expect(await claimBusEvent(store, "email-sent:log_1")).toBe(false);
	});

	test("Redis down fails open (the database check still runs)", async () => {
		const store = {
			...memoryStore(),
			setIfAbsent: async () => {
				throw new Error("redis down");
			},
		};
		expect(await claimBusEvent(store, "email-sent:log_1")).toBe(true);
	});
});

describe("H6: secrets never reach the logs", () => {
	test("describeSecretEnv keeps no part of the value", () => {
		const secret = "polar_oat_ABCDEF1234567890WXYZ";
		const described = JSON.stringify(describeSecretEnv(secret));
		for (const fragment of [secret.slice(0, 6), secret.slice(-4), "ABCDEF"]) {
			expect(described).not.toContain(fragment);
		}
		expect(described).not.toContain(String(secret.length));
	});

	test("the env snapshot has no secret fragments", () => {
		const before = {
			token: process.env.POLAR_ACCESS_TOKEN,
			secret: process.env.POLAR_WEBHOOK_SECRET,
		};
		process.env.POLAR_ACCESS_TOKEN = "polar_oat_SNAPSHOTTOKEN9876";
		process.env.POLAR_WEBHOOK_SECRET = "whsec_SNAPSHOTSECRET5432";
		try {
			const snapshot = JSON.stringify(polarEnvSnapshot());
			for (const fragment of ["polar_", "9876", "whsec_", "5432", "SNAP"]) {
				expect(snapshot).not.toContain(fragment);
			}
		} finally {
			process.env.POLAR_ACCESS_TOKEN = before.token;
			process.env.POLAR_WEBHOOK_SECRET = before.secret;
		}
	});
});

describe("webhook-id replay protection", () => {
	const event = subscriptionEvent({
		orgId: "org_1",
		status: "active",
		plan: "individual",
		periodStart: new Date(),
		periodEnd: new Date(Date.now() + 30 * 86_400_000),
	});

	test("a replayed delivery is applied once", async () => {
		const store = memoryStore();
		let calls = 0;
		const handle = async () => {
			calls += 1;
			return { ok: true as const };
		};
		const delivery = signedDelivery(event, STANDARD_SECRET, "msg_replay");
		const first = await processPolarWebhook({
			...delivery,
			store,
			secret: STANDARD_SECRET,
			handle,
		});
		const replay = await processPolarWebhook({
			...delivery,
			store,
			secret: STANDARD_SECRET,
			handle,
		});
		expect(first.duplicate).toBeUndefined();
		expect(replay.duplicate).toBe(true);
		expect(calls).toBe(1);
		expect(store.values.get("polar-webhook:msg_replay")).toBe("done");
	});

	test("a failed attempt is released so Polar's retry runs", async () => {
		const store = memoryStore();
		let calls = 0;
		const delivery = signedDelivery(event, STANDARD_SECRET, "msg_retry");
		await expect(
			processPolarWebhook({
				...delivery,
				store,
				secret: STANDARD_SECRET,
				handle: async () => {
					calls += 1;
					throw new Error("db down");
				},
			}),
		).rejects.toThrow("db down");
		const retry = await processPolarWebhook({
			...delivery,
			store,
			secret: STANDARD_SECRET,
			handle: async () => {
				calls += 1;
				return { ok: true as const };
			},
		});
		expect(retry.duplicate).toBeUndefined();
		expect(calls).toBe(2);
	});

	test("a concurrent duplicate is told to retry, not dropped", async () => {
		const store = memoryStore();
		store.values.set("polar-webhook:msg_busy", "processing");
		const delivery = signedDelivery(event, STANDARD_SECRET, "msg_busy");
		await expect(
			processPolarWebhook({
				...delivery,
				store,
				secret: STANDARD_SECRET,
				handle: async () => ({ ok: true as const }),
			}),
		).rejects.toMatchObject({ status: 409 });
	});

	test("an unsigned delivery is rejected before any dedupe write", async () => {
		const store = memoryStore();
		const delivery = signedDelivery(event, STANDARD_SECRET, "msg_forged");
		await expect(
			processPolarWebhook({
				...delivery,
				store,
				secret: "another-secret",
				handle: async () => ({ ok: true as const }),
			}),
		).rejects.toMatchObject({ status: 403 });
		expect(store.values.size).toBe(0);
	});
});
