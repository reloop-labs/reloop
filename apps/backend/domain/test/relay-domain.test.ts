/**
 * Relay (bring-your-own SMTP) domains must prove DNS control (the ownership
 * TXT) before they go live, like every other domain. Otherwise any org could
 * claim any unclaimed name and send "as" it through Reloop.
 */
import { describe, expect, test } from "bun:test";
import type { DatabaseInstance } from "@reloop/db/client";
import {
	attachRelayDomain,
	relayActivation,
} from "@reloop/domain/lib/relay-domain";

type Row = Record<string, unknown>;

/** Just enough of a Drizzle transaction for relay-domain.ts. */
function fakeTx(domainRow: Row | undefined) {
	const inserts: Row[] = [];
	const updates: Row[] = [];
	const tx = {
		query: {
			domain: {
				findFirst: async () => domainRow,
			},
		},
		// No other org holds the name, and the row has no DNS records yet.
		select: () => ({ from: () => ({ where: async () => [] }) }),
		insert: () => ({
			values: (values: Row) => {
				inserts.push(values);
				const done = Promise.resolve(undefined);
				return Object.assign(done, {
					returning: async () => [
						{ id: "domain_new", domain: values.domain ?? "example.com" },
					],
				});
			},
		}),
		update: () => ({
			set: (values: Row) => {
				updates.push(values);
				return { where: async () => undefined };
			},
		}),
	};
	return { tx: tx as unknown as DatabaseInstance, inserts, updates };
}

const ownershipTxt = (rows: Row[]) =>
	rows.filter((row) => row.recordTypeName === "OWNERSHIP");

describe("relay domains need DNS proof", () => {
	test("an unclaimed, unverified domain stays pending with an ownership TXT", async () => {
		const { tx, inserts } = fakeTx({
			organizationId: "org_1",
			userId: "u_1",
			domain: "unclaimed.example",
			status: "pending",
			systemVerified: false,
		});
		const settings = await relayActivation(tx, "domain_1");
		expect(settings.status).toBe("pending");
		expect(settings.systemVerified).toBe(false);
		expect(ownershipTxt(inserts)).toHaveLength(1);
		expect(ownershipTxt(inserts)[0]?.fqdn).toBe(
			"_reloop-verification.unclaimed.example",
		);
	});

	test("an already verified domain stays live", async () => {
		const { tx, inserts } = fakeTx({
			organizationId: "org_1",
			userId: "u_1",
			domain: "mine.example",
			status: "active",
			systemVerified: true,
		});
		const settings = await relayActivation(tx, "domain_1");
		expect(settings.status).toBe("active");
		expect(inserts).toHaveLength(0);
	});

	test("a brand-new relay domain is created pending, not active", async () => {
		const { tx, inserts } = fakeTx(undefined);
		await attachRelayDomain(tx, {
			organizationId: "org_1",
			userId: "u_1",
			domainName: "brand-new.example",
			smtpProviderId: "smtp_1",
		});
		const created = inserts.find((row) => row.smtpProviderId === "smtp_1");
		expect(created?.status).toBe("pending");
		expect(created?.systemVerified).toBe(false);
		expect(created?.lastVerifiedAt).toBeNull();
		expect(ownershipTxt(inserts)).toHaveLength(1);
	});
});
