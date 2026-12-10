import { describe, expect, mock, test } from "bun:test";
import { getTableName, type SQL, type Table } from "drizzle-orm";
import { PgDialect } from "drizzle-orm/pg-core";
import { argsOf, createFakeDb, type RecordedQuery } from "./helpers/fake-db";

const noopLogger = {
	info: () => {},
	warn: () => {},
	error: () => {},
	set: () => {},
};
const realEvlogElysia = await import("evlog/elysia");
mock.module("evlog/elysia", () => ({
	...realEvlogElysia,
	useLogger: () => noopLogger,
}));

const { normalizeEmail, normalizeEmailList } = await import(
	"@be/contacts/utils/email"
);
const { restoredContactStatus, mustKeepTombstone } = await import(
	"@be/contacts/utils/consent"
);
const { buildContactUpdate } = await import(
	"@be/contacts/routes/contact/update-contact/update-contact.data"
);
const { createContact_step2, enrollChannels_step5 } = await import(
	"@be/contacts/routes/contact/create-contact/steps"
);
const { deleteOrTombstoneContact } = await import(
	"@be/contacts/routes/contact/delete-contact/delete-contact.data"
);

const tableOf = (q: RecordedQuery): string => {
	const target =
		q.op === "select" ? argsOf(q, "from")[0] : (q.calls[0]?.args[0] as Table);
	return getTableName(target as Table);
};

describe("email normalization", () => {
	test("trims and lowercases", () => {
		expect(normalizeEmail("  Bob@X.COM ")).toBe("bob@x.com");
		expect(normalizeEmailList(["Bob@X.com", "", 3, " a@B.io "])).toEqual([
			"bob@x.com",
			"a@b.io",
		]);
	});

	test("PATCH stores the address lowercased", () => {
		const update = buildContactUpdate(
			{ status: "subscribed", suppressionReason: null },
			{ email: " Bob@X.com" },
		);
		expect(update.email).toBe("bob@x.com");
	});

	test("create inserts the address lowercased", async () => {
		const { db, queries } = createFakeDb(() => [{ id: "con_1" }]);
		await createContact_step2({
			email: "Bob@X.com",
			organizationId: "org",
			userId: "u",
			db,
		});
		const insert = queries.find((q) => q.op === "insert");
		const values = argsOf(insert as RecordedQuery, "values")[0] as {
			email: string;
		};
		expect(values.email).toBe("bob@x.com");
	});
});

describe("consent survives delete and re-create", () => {
	test("restoring a tombstone never makes the contact less restrictive", () => {
		const unsub = { status: "unsubscribed" as const, suppressionReason: null };
		expect(restoredContactStatus(unsub, undefined)).toBe("unsubscribed");
		expect(restoredContactStatus(unsub, "subscribed")).toBe("unsubscribed");
		expect(restoredContactStatus(unsub, "blocked")).toBe("blocked");
		expect(
			restoredContactStatus(
				{ status: "subscribed", suppressionReason: "hard_bounce" },
				"subscribed",
			),
		).toBe("blocked");
		expect(
			restoredContactStatus(
				{ status: "subscribed", suppressionReason: null },
				undefined,
			),
		).toBe("subscribed");
	});

	test("create over an unsubscribed tombstone keeps it unsubscribed", async () => {
		const { db, queries } = createFakeDb(() => [{ id: "con_1" }]);
		await createContact_step2({
			email: "bob@x.com",
			status: "subscribed",
			organizationId: "org",
			userId: "u",
			db,
			softDeletedContact: {
				id: "con_1",
				status: "unsubscribed",
				suppressionReason: null,
			} as never,
		});
		const update = queries.find((q) => q.op === "update") as RecordedQuery;
		const set = argsOf(update, "set")[0] as Record<string, unknown>;
		expect(set.status).toBe("unsubscribed");
		expect(set.deletedAt).toBeNull();
		expect("suppressionReason" in set).toBe(false);
	});

	test("channel defaults never re-enroll a recorded opt-out", async () => {
		const { db, queries } = createFakeDb((q) =>
			q.op === "select" ? [{ id: "ch_default" }] : [],
		);
		await enrollChannels_step5({
			contactId: "con_1",
			organizationId: "org",
			db,
		});
		const insert = queries.find((q) => q.op === "insert") as RecordedQuery;
		const conflict = argsOf(insert, "onConflictDoUpdate")[0] as {
			set: { status: SQL };
		};
		const { sql } = new PgDialect().sqlToQuery(conflict.set.status);
		expect(sql).toContain(`"channel_subscription"."status" = 'unenrolled'`);
		expect(sql).toContain("ELSE excluded.status");
	});

	test("only opted-out or suppressed contacts keep a tombstone", () => {
		const clean = { status: "subscribed" as const, suppressionReason: null };
		expect(mustKeepTombstone(clean, false)).toBe(false);
		expect(mustKeepTombstone(clean, true)).toBe(true);
		expect(
			mustKeepTombstone(
				{ status: "unsubscribed", suppressionReason: null },
				false,
			),
		).toBe(true);
		expect(
			mustKeepTombstone({ status: "blocked", suppressionReason: null }, false),
		).toBe(true);
		expect(
			mustKeepTombstone(
				{ status: "subscribed", suppressionReason: "spam_complaint" },
				false,
			),
		).toBe(true);
	});

	const contactRow = (status: string, suppressionReason: string | null) => ({
		id: "con_1",
		email: "bob@x.com",
		firstName: "Bob",
		lastName: "B",
		status,
		suppressionReason,
	});

	test("deleting an unsubscribed contact tombstones it and drops its PII", async () => {
		const { db, queries } = createFakeDb((q) => {
			if (q.op !== "select") return [];
			return tableOf(q) === "contact" ? [contactRow("unsubscribed", null)] : [];
		});
		const deleted = await deleteOrTombstoneContact(db, {
			contactId: "con_1",
			organizationId: "org",
		});
		expect(deleted?.id).toBe("con_1");
		const deletes = queries.filter((q) => q.op === "delete").map(tableOf);
		expect(deletes).not.toContain("contact");
		expect(deletes).toEqual(
			expect.arrayContaining([
				"contact_property_value",
				"contact_group",
				"channel_subscription",
			]),
		);
		const update = queries.find((q) => q.op === "update") as RecordedQuery;
		const set = argsOf(update, "set")[0] as Record<string, unknown>;
		expect(set.deletedAt).toBeInstanceOf(Date);
		expect(set.firstName).toBeNull();
		expect(set.lastName).toBeNull();
		expect("status" in set).toBe(false);
	});

	test("deleting a clean subscribed contact still removes the row", async () => {
		const { db, queries } = createFakeDb((q) => {
			if (q.op !== "select") return [];
			return tableOf(q) === "contact" ? [contactRow("subscribed", null)] : [];
		});
		await deleteOrTombstoneContact(db, {
			contactId: "con_1",
			organizationId: "org",
		});
		expect(queries.filter((q) => q.op === "delete").map(tableOf)).toEqual([
			"contact",
		]);
		expect(queries.some((q) => q.op === "update")).toBe(false);
	});

	test("an unknown contact is reported as missing", async () => {
		const { db } = createFakeDb(() => []);
		expect(
			await deleteOrTombstoneContact(db, {
				contactId: "nope",
				organizationId: "org",
			}),
		).toBeUndefined();
	});
});

describe("contact input bounds", () => {
	test("rejects oversized property maps, values and id lists", async () => {
		const { Value } = await import("@sinclair/typebox/value");
		const { ContactModel } = await import("@be/contacts/model/contact.model");
		const ok = { email: "a@b.co", properties: { plan: "pro" } };
		expect(Value.Check(ContactModel.createContactBody, ok)).toBe(true);
		const manyProps = Object.fromEntries(
			Array.from({ length: 101 }, (_, i) => [`p_${i}`, "x"]),
		);
		expect(
			Value.Check(ContactModel.createContactBody, {
				email: "a@b.co",
				properties: manyProps,
			}),
		).toBe(false);
		expect(
			Value.Check(ContactModel.updateContactBody, {
				properties: { plan: "x".repeat(4097) },
			}),
		).toBe(false);
		expect(
			Value.Check(ContactModel.createContactBody, {
				email: "a@b.co",
				groupIds: Array.from({ length: 101 }, (_, i) => `g${i}`),
			}),
		).toBe(false);
		expect(
			Value.Check(ContactModel.createContactBody, {
				email: "a@b.co",
				firstName: "x".repeat(256),
			}),
		).toBe(false);
	});
});
