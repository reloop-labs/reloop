/**
 * Send-safety tests against a real Postgres (claims, cancel races, send-time
 * unsubscribe checks, API key scope). They write throwaway rows in a fresh
 * organization and delete it afterwards.
 *
 *   CAMPAIGNS_DB_TEST=1 bun test test/campaign-send-db.test.ts
 *
 * BullMQ is replaced with a recorder so no Redis is needed, and fetch (the
 * mail API) is mocked.
 */
import {
	afterAll,
	afterEach,
	beforeAll,
	describe,
	expect,
	mock,
	test,
} from "bun:test";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { eq } from "drizzle-orm";

const enabled = process.env.CAMPAIGNS_DB_TEST === "1";
const suite = describe.skipIf(!enabled);

// ── Queue recorder (no Redis) ───────────────────────────────────────────
type Enqueued = { fn: string; params: Record<string, unknown> };
const enqueued: Enqueued[] = [];
const record =
	(fn: string) =>
	async (params: Record<string, unknown> = {}) => {
		enqueued.push({ fn, params });
	};

// Hook to simulate a start job firing in the middle of a controller call.
let previewHook: (() => Promise<void>) | null = null;

/**
 * Module mocks are process-wide in bun, so they are only installed when this
 * suite actually runs; otherwise other test files keep the real modules.
 */
async function loadModules() {
	mock.module("@be/campaigns/queues/campaign.queue", () => ({
		enqueueCampaignStart: record("enqueueCampaignStart"),
		enqueueCampaignBatch: record("enqueueCampaignBatch"),
		scheduleCampaignStart: record("scheduleCampaignStart"),
		cancelCampaignJobs: async () => undefined,
		cancelCampaignStart: async () => undefined,
		campaignHasQueuedSend: async () => false,
	}));
	const realSnapshot = await import("../src/lib/campaign/snapshot");
	mock.module("@be/campaigns/lib/campaign/snapshot", () => ({
		...realSnapshot,
		previewAudienceCount: async () => {
			if (previewHook) await previewHook();
			return 1;
		},
	}));
	return {
		...(await import("../src/lib/campaign/send-recipient")),
		...(await import("../src/lib/campaign/claim")),
		controllers: await import("../src/routes/campaign/campaign.controllers"),
	};
}
type Modules = Awaited<ReturnType<typeof loadModules>>;
const loaded: Modules | null = enabled ? await loadModules() : null;
function mods(): Modules {
	if (!loaded) throw new Error("CAMPAIGNS_DB_TEST is not enabled");
	return loaded;
}

// ── Mail API mock ───────────────────────────────────────────────────────
type MailCall = { to: string; headers: Headers };
let mailCalls: MailCall[] = [];
const realFetch = globalThis.fetch;
function mockMail(onSend?: () => Promise<void>) {
	globalThis.fetch = mock(async (_url: unknown, init?: RequestInit) => {
		const body = JSON.parse(String(init?.body ?? "{}")) as { to: string };
		mailCalls.push({ to: body.to, headers: new Headers(init?.headers) });
		if (onSend) await onSend();
		return new Response(JSON.stringify({ id: null }), { status: 200 });
	}) as unknown as typeof fetch;
}

// ── Fixtures ────────────────────────────────────────────────────────────
const tag = crypto.randomUUID().slice(0, 8);
const orgId = `org_cmptest_${tag}`;
const userId = `usr_cmptest_${tag}`;
const apiKeyId = `key_cmptest_${tag}`;
const okDomain = `ok-${tag}.test`;
const otherDomain = `other-${tag}.test`;

async function newCampaign(
	values: Partial<typeof schema.campaign.$inferInsert> = {},
) {
	const [row] = await db
		.insert(schema.campaign)
		.values({
			organizationId: orgId,
			userId,
			name: "t",
			subject: "Hello",
			fromName: "T",
			fromEmail: `news@${okDomain}`,
			audienceType: "csv",
			contentHtml: "<p>hi</p>",
			status: "sending",
			...values,
		})
		.returning();
	if (!row) throw new Error("campaign insert failed");
	return row;
}

async function newContact(email: string) {
	const [row] = await db
		.insert(schema.contact)
		.values({ organizationId: orgId, userId, email })
		.returning();
	if (!row) throw new Error("contact insert failed");
	return row;
}

async function newRecipient(
	campaignId: string,
	email: string,
	values: Partial<typeof schema.campaignRecipient.$inferInsert> = {},
) {
	const [row] = await db
		.insert(schema.campaignRecipient)
		.values({ campaignId, organizationId: orgId, email, ...values })
		.returning();
	if (!row) throw new Error("recipient insert failed");
	return row;
}

async function recipientStatus(id: string) {
	const row = await db.query.campaignRecipient.findFirst({
		where: eq(schema.campaignRecipient.id, id),
	});
	return row?.status;
}

async function statusOf(promise: Promise<unknown>): Promise<number | "ok"> {
	try {
		await promise;
		return "ok";
	} catch (error) {
		return (error as { status?: number }).status ?? -1;
	}
}

suite("campaign send safety (Postgres)", () => {
	beforeAll(async () => {
		await db.insert(schema.user).values({
			id: userId,
			name: "Campaign Test",
			email: `${userId}@example.test`,
		});
		await db.insert(schema.organization).values({
			id: orgId,
			name: orgId,
			slug: orgId,
			createdAt: new Date(),
		});
		const [okDom] = await db
			.insert(schema.domain)
			.values({
				domain: okDomain,
				organizationId: orgId,
				userId,
				status: "active",
			})
			.returning();
		await db.insert(schema.domain).values({
			domain: otherDomain,
			organizationId: orgId,
			userId,
			status: "active",
		});
		await db.insert(schema.apikey).values({
			id: apiKeyId,
			key: `hash_${tag}`,
			organizationId: orgId,
			userId,
			createdAt: new Date(),
			updatedAt: new Date(),
		});
		// The key may only send from okDomain.
		await db.insert(schema.apiKeyScope).values({
			apiKeyId,
			organizationId: orgId,
			domainId: okDom?.id ?? "",
		});
	});

	afterEach(() => {
		globalThis.fetch = realFetch;
		mailCalls = [];
		enqueued.length = 0;
		previewHook = null;
	});

	afterAll(async () => {
		await db
			.delete(schema.organization)
			.where(eq(schema.organization.id, orgId));
		await db.delete(schema.user).where(eq(schema.user.id, userId));
	});

	// ── Double sends ────────────────────────────────────────────────────
	test("two workers racing on one recipient send it once", async () => {
		const campaign = await newCampaign();
		const r = await newRecipient(campaign.id, `race-${tag}@example.test`);
		mockMail();
		await Promise.all([
			mods().sendCampaignRecipient(r.id),
			mods().sendCampaignRecipient(r.id),
			mods().sendCampaignRecipient(r.id),
		]);
		expect(mailCalls.length).toBe(1);
		expect(await recipientStatus(r.id)).toBe("sent");
	});

	test("each send carries a deterministic Idempotency-Key and the launching key", async () => {
		const campaign = await newCampaign();
		const r = await newRecipient(campaign.id, `idem-${tag}@example.test`);
		mockMail();
		await mods().sendCampaignRecipient(r.id, { apiKeyId });
		expect(mailCalls[0]?.headers.get("idempotency-key")).toBe(
			`campaign:${campaign.id}:${r.id}`,
		);
		expect(mailCalls[0]?.headers.get("x-reloop-api-key-id")).toBe(apiKeyId);
	});

	test("a cancelled campaign's recipients are never claimed", async () => {
		const campaign = await newCampaign({ status: "cancelled" });
		const r = await newRecipient(campaign.id, `cx-${tag}@example.test`);
		expect(await mods().claimRecipient(r.id)).toBe(false);
		mockMail();
		await mods().sendCampaignRecipient(r.id);
		expect(mailCalls.length).toBe(0);
		expect(await recipientStatus(r.id)).toBe("pending");
	});

	test("cancel skips pending and stale rows but lets an in-flight send finish as sent", async () => {
		const campaign = await newCampaign();
		const pending = await newRecipient(campaign.id, `p-${tag}@example.test`);
		const inFlight = await newRecipient(campaign.id, `f-${tag}@example.test`, {
			status: "sending",
		});
		const stale = await newRecipient(campaign.id, `s-${tag}@example.test`, {
			status: "sending",
		});
		await db
			.update(schema.campaignRecipient)
			.set({
				updatedAt: new Date(Date.now() - mods().SENDING_STALE_MS - 60_000),
			})
			.where(eq(schema.campaignRecipient.id, stale.id));

		const res = await mods().controllers.cancelCampaignController({
			id: campaign.id,
			organizationId: orgId,
		});
		expect(res.status).toBe("cancelled");
		expect(await recipientStatus(pending.id)).toBe("skipped");
		expect(await recipientStatus(stale.id)).toBe("skipped");
		// The in-flight row was already handed to mail; it must end up "sent",
		// not "skipped" (which would hide a real delivery).
		expect(await recipientStatus(inFlight.id)).toBe("sending");
		expect(
			await mods().finishRecipient(inFlight.id, {
				status: "sent",
				emailLogId: null,
			}),
		).toBe(true);
		const after = await db.query.campaign.findFirst({
			where: eq(schema.campaign.id, campaign.id),
		});
		expect(after?.skippedCount).toBe(2);
	});

	test("a stall only reclaims stale sending rows, never in-flight ones", async () => {
		const campaign = await newCampaign();
		const fresh = await newRecipient(campaign.id, `fr-${tag}@example.test`, {
			status: "sending",
		});
		const stale = await newRecipient(campaign.id, `st-${tag}@example.test`, {
			status: "sending",
		});
		await db
			.update(schema.campaignRecipient)
			.set({
				updatedAt: new Date(Date.now() - mods().SENDING_STALE_MS - 60_000),
			})
			.where(eq(schema.campaignRecipient.id, stale.id));
		expect(await mods().reclaimStaleSending(campaign.id)).toBe(1);
		expect(await recipientStatus(fresh.id)).toBe("sending");
		expect(await recipientStatus(stale.id)).toBe("pending");
	});

	// ── Send-time unsubscribe / membership ──────────────────────────────
	test("a contact who left the group after the snapshot is not emailed", async () => {
		const [grp] = await db
			.insert(schema.group)
			.values({ name: "g", organizationId: orgId, userId })
			.returning();
		const contact = await newContact(`grp-${tag}@example.test`);
		const [membership] = await db
			.insert(schema.contactGroup)
			.values({
				contactId: contact.id,
				groupId: grp?.id ?? "",
				organizationId: orgId,
				userId,
			})
			.returning();
		const campaign = await newCampaign({
			audienceType: "group",
			audienceTargetId: grp?.id,
		});
		const r = await newRecipient(campaign.id, contact.email, {
			contactId: contact.id,
		});
		await db
			.update(schema.contactGroup)
			.set({ deletedAt: new Date() })
			.where(eq(schema.contactGroup.id, membership?.id ?? ""));

		mockMail();
		const result = await mods().sendCampaignRecipient(r.id);
		expect(result.outcome).toBe("skipped");
		expect(mailCalls.length).toBe(0);
	});

	test("a contact who unenrolled from the channel after the snapshot is not emailed", async () => {
		const [chn] = await db
			.insert(schema.channel)
			.values({ name: "c", organizationId: orgId, userId })
			.returning();
		const contact = await newContact(`chn-${tag}@example.test`);
		const [sub] = await db
			.insert(schema.channelSubscription)
			.values({
				contactId: contact.id,
				channelId: chn?.id ?? "",
				organizationId: orgId,
			})
			.returning();
		const campaign = await newCampaign({
			audienceType: "channel",
			audienceTargetId: chn?.id,
		});
		const r = await newRecipient(campaign.id, contact.email, {
			contactId: contact.id,
		});
		await db
			.update(schema.channelSubscription)
			.set({ status: "unenrolled" })
			.where(eq(schema.channelSubscription.id, sub?.id ?? ""));

		mockMail();
		const result = await mods().sendCampaignRecipient(r.id);
		expect(result.outcome).toBe("skipped");
		expect(mailCalls.length).toBe(0);
	});

	test("a CSV address that unsubscribed after the snapshot is not emailed", async () => {
		const campaign = await newCampaign();
		const email = `csv-${tag}@example.test`;
		const r = await newRecipient(campaign.id, email);
		const contact = await newContact(email);
		await db
			.update(schema.contact)
			.set({ status: "unsubscribed" })
			.where(eq(schema.contact.id, contact.id));

		mockMail();
		const result = await mods().sendCampaignRecipient(r.id);
		expect(result.outcome).toBe("skipped");
		expect(mailCalls.length).toBe(0);
	});

	// ── Status guards ───────────────────────────────────────────────────
	test("schedule cannot flip a campaign that just started sending back to scheduled", async () => {
		const campaign = await newCampaign({ status: "draft" });
		previewHook = async () => {
			// The start job wins the race while schedule is checking the audience.
			await db
				.update(schema.campaign)
				.set({ status: "sending" })
				.where(eq(schema.campaign.id, campaign.id));
		};
		const status = await statusOf(
			mods().controllers.scheduleCampaignController({
				id: campaign.id,
				organizationId: orgId,
				scheduledAt: new Date(Date.now() + 3_600_000).toISOString(),
			}),
		);
		expect(status).toBe(409);
		const after = await db.query.campaign.findFirst({
			where: eq(schema.campaign.id, campaign.id),
		});
		expect(after?.status).toBe("sending");
	});

	test("send moves the campaign to sending before queuing and forwards the key", async () => {
		const campaign = await newCampaign({ status: "draft" });
		await mods().controllers.sendCampaignController({
			id: campaign.id,
			organizationId: orgId,
			apiKeyId,
		});
		const after = await db.query.campaign.findFirst({
			where: eq(schema.campaign.id, campaign.id),
		});
		expect(after?.status).toBe("sending");
		expect(enqueued[0]?.params.apiKeyId).toBe(apiKeyId);
		// A second concurrent "send" loses.
		expect(
			await statusOf(
				mods().controllers.sendCampaignController({
					id: campaign.id,
					organizationId: orgId,
				}),
			),
		).toBe(409);
	});

	// ── API key scope ───────────────────────────────────────────────────
	test("a restricted key cannot create a campaign from outside its scope", async () => {
		const status = await statusOf(
			mods().controllers.createCampaignController({
				apiKeyId,
				organizationId: orgId,
				userId,
				body: {
					name: "x",
					subject: "s",
					fromName: "x",
					fromEmail: `boss@${otherDomain}`,
					audienceType: "csv",
					csvEmails: ["a@example.test"],
					sendImmediately: true,
				},
			}),
		);
		expect(status).toBe(403);
		expect(enqueued.length).toBe(0);
	});

	test("a restricted key cannot see, send or test campaigns outside its scope", async () => {
		const outside = await newCampaign({
			status: "draft",
			fromEmail: `boss@${otherDomain}`,
		});
		const inside = await newCampaign({ status: "draft" });

		const listed = await mods().controllers.listCampaignsController({
			apiKeyId,
			organizationId: orgId,
			limit: 100,
		});
		const ids = listed.campaigns.map((c: { id: string }) => c.id);
		expect(ids).toContain(inside.id);
		expect(ids).not.toContain(outside.id);

		for (const call of [
			mods().controllers.getCampaignController,
			mods().controllers.sendCampaignController,
			mods().controllers.listRecipientsController,
		]) {
			expect(
				await statusOf(
					call({ apiKeyId, id: outside.id, organizationId: orgId }),
				),
			).toBe(404);
		}
		// A session caller (no key) still sees everything in the org.
		expect(
			await statusOf(
				mods().controllers.getCampaignController({
					id: outside.id,
					organizationId: orgId,
				}),
			),
		).toBe("ok");
	});

	test("a test send forwards the caller's key to mail", async () => {
		const campaign = await newCampaign({ status: "draft" });
		mockMail();
		await mods().controllers.testCampaignController({
			apiKeyId,
			id: campaign.id,
			organizationId: orgId,
			to: `t-${tag}@example.test`,
		});
		expect(mailCalls[0]?.headers.get("x-reloop-api-key-id")).toBe(apiKeyId);
	});
});
