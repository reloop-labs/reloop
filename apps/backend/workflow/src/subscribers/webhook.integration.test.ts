/**
 * Webhook dispatch and delivery against the local Postgres: bus events can't
 * name another organization, and an unreadable signing secret fails the
 * delivery once instead of crashing or retrying. Skipped without a database.
 */
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import {
	deliveryEnvelope,
	processWebhookDelivery,
	WEBHOOK_SECRET_UNREADABLE_MESSAGE,
} from "@be/workflow/handlers/webhook-delivery.handler";
import type { WorkflowJob } from "@be/workflow/queues/workflow-job";
import {
	domainDataFromBus,
	emailLogForEvent,
	ownedByOrg,
} from "@be/workflow/subscribers/webhook.subscriber";
import {
	createOrgFixture,
	databaseAvailable,
	type OrgFixture,
} from "@be/workflow/test-support/db-fixture";
import { createId } from "@paralleldrive/cuid2";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { eq } from "drizzle-orm";

const dbUp = await databaseAvailable();

describe.skipIf(!dbUp)("webhook subscriber + delivery (Postgres)", () => {
	let owner: OrgFixture;
	let other: OrgFixture;
	let domainId: string;
	let emailLogId: string;
	let contactId: string;

	beforeAll(async () => {
		owner = await createOrgFixture();
		other = await createOrgFixture();
		const [domain] = await db
			.insert(schema.domain)
			.values({
				domain: `${createId()}.example.test`,
				organizationId: owner.organizationId,
				userId: owner.userId,
			})
			.returning();
		const [email] = await db
			.insert(schema.emailLog)
			.values({
				messageId: `<${createId()}@example.test>`,
				organizationId: owner.organizationId,
				userId: owner.userId,
				domainId: domain?.id as string,
				fromEmail: "a@example.test",
				toEmails: ["b@example.test"],
				subject: "Hi",
			})
			.returning();
		const [contact] = await db
			.insert(schema.contact)
			.values({
				organizationId: owner.organizationId,
				userId: owner.userId,
				email: `c-${createId()}@example.test`,
			})
			.returning();
		domainId = domain?.id as string;
		emailLogId = email?.id as string;
		contactId = contact?.id as string;
	});
	afterAll(async () => {
		await owner?.cleanup();
		await other?.cleanup();
	});

	test("email events only dispatch to the org that owns the email", async () => {
		expect(
			await emailLogForEvent("email.sent", emailLogId, owner.organizationId),
		).not.toBeNull();
		expect(
			await emailLogForEvent("email.sent", emailLogId, other.organizationId),
		).toBeNull();
	});

	test("domain events only dispatch to the org that owns the domain", async () => {
		const payload = { domainId, domain: "spoofed.example" };
		const own = await domainDataFromBus("domain.update", {
			...payload,
			organizationId: owner.organizationId,
		});
		// The name comes from the row, not the payload.
		expect(own?.name).not.toBe("spoofed.example");
		expect(
			await domainDataFromBus("domain.update", {
				...payload,
				organizationId: other.organizationId,
			}),
		).toBeNull();
	});

	test("contact events: wrong org dropped, gone row only for delete", async () => {
		const opts = { isDelete: false };
		expect(
			await ownedByOrg("contact", contactId, owner.organizationId, opts),
		).toBe(true);
		expect(
			await ownedByOrg("contact", contactId, other.organizationId, opts),
		).toBe(false);
		expect(
			await ownedByOrg("contact", "con_gone", owner.organizationId, opts),
		).toBe(false);
		expect(
			await ownedByOrg("contact", "con_gone", owner.organizationId, {
				isDelete: true,
			}),
		).toBe(true);
	});

	test("an undecryptable secret fails the delivery once, without throwing", async () => {
		const [hook] = await db
			.insert(schema.webhook)
			.values({
				name: "hook",
				url: "https://example.test/hook",
				// Looks encrypted but can't be decrypted with any key.
				secret: "enc:v1:not-valid-ciphertext",
				organizationId: owner.organizationId,
				userId: owner.userId,
			})
			.returning();
		const deliveryId = `whde_${createId()}`;
		await db.insert(schema.webhookDelivery).values({
			id: deliveryId,
			webhookId: hook?.id as string,
			eventType: "email.sent",
			eventData: {},
			requestUrl: "https://example.test/hook",
		});
		const logs: string[] = [];
		const job = {
			log: async (m: string) => {
				logs.push(m);
				return 0;
			},
		} as unknown as WorkflowJob;

		await processWebhookDelivery({
			job,
			deliveryId,
			isLastAttempt: false,
			attemptNumber: 1,
		});

		const row = await db.query.webhookDelivery.findFirst({
			where: eq(schema.webhookDelivery.id, deliveryId),
		});
		expect(row?.status).toBe("failed");
		expect(row?.nextRetryAt).toBeNull();
		expect(row?.errorMessage).toBe(WEBHOOK_SECRET_UNREADABLE_MESSAGE);
		const after = await db.query.webhook.findFirst({
			where: eq(schema.webhook.id, hook?.id as string),
		});
		// Our key problem must not count toward auto-disabling their endpoint.
		expect(after?.consecutiveFailures).toBe(0);
	});
});

describe("deliveryEnvelope", () => {
	const base = {
		id: "whev_1",
		type: "email.sent",
		createdAt: new Date(0),
		data: {},
	};
	test("marks manually triggered events", () => {
		expect(deliveryEnvelope({ ...base, eventSource: "manual" })).toMatchObject({
			source: "manual",
		});
	});
	test("leaves real events unchanged", () => {
		expect(
			deliveryEnvelope({ ...base, eventSource: "email" }),
		).not.toHaveProperty("source");
	});
});
