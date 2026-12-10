/**
 * Runs scripts/normalize-contact-emails.sql against temp-table copies of the
 * real tables (temp tables shadow public ones in the session), so nothing in
 * the shared database is touched. Skipped when Postgres is not reachable.
 */
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { Client } from "pg";

const PG_URL =
	process.env.PG_URL || "postgresql://reloop:reloop123@localhost:5432/reloop";
const script = readFileSync(
	join(import.meta.dir, "../scripts/normalize-contact-emails.sql"),
	"utf8",
);

const client = new Client({ connectionString: PG_URL });
let available = false;

beforeAll(async () => {
	try {
		await client.connect();
		const { rows } = await client.query(
			"select to_regclass('public.contact') is not null as ok",
		);
		available = Boolean(rows[0]?.ok);
	} catch {
		available = false;
	}
});

afterAll(async () => {
	await client.end().catch(() => {});
});

const TABLES = [
	"contact",
	"channel_subscription",
	"contact_group",
	"contact_property_value",
	"automation_enrollment",
	"campaign_recipient",
];

async function seed(): Promise<void> {
	for (const t of TABLES) {
		await client.query(`drop table if exists pg_temp.${t}`);
		await client.query(
			`create temp table ${t} (like public.${t} including defaults including constraints including indexes)`,
		);
	}
	await client.query(`
		insert into contact (id, email, status, organization_id, user_id, first_name, created_at, deleted_at, suppression_reason, suppressed_at)
		values
			('A', 'Bob@X.com', 'subscribed', 'o1', 'u', 'Bob', now() - interval '2 days', null, null, null),
			('B', 'bob@x.com', 'blocked', 'o1', 'u', null, now() - interval '1 day', now(), 'hard_bounce', now()),
			('C', ' Carol@Y.com', 'subscribed', 'o1', 'u', null, now(), null, null, null),
			('D', 'BOB@x.com', 'subscribed', 'o2', 'u', null, now(), null, null, null);
		insert into channel_subscription (id, contact_id, channel_id, organization_id, status)
		values ('s1', 'A', 'ch1', 'o1', 'enrolled'), ('s2', 'B', 'ch1', 'o1', 'unenrolled'),
			('s3', 'B', 'ch2', 'o1', 'unenrolled');
		insert into contact_group (id, contact_id, group_id, organization_id, user_id)
		values ('g1a', 'A', 'g1', 'o1', 'u'), ('g1b', 'B', 'g1', 'o1', 'u');
		insert into contact_property_value (id, contact_id, property_id, value, organization_id, user_id)
		values ('pa', 'A', 'p1', 'a', 'o1', 'u'), ('pb', 'B', 'p1', 'b', 'o1', 'u');
		insert into automation_enrollment (id, organization_id, automation_id, version_id, contact_id)
		values ('e1', 'o1', 'auto', 'v', 'B');
	`);
}

describe("normalize-contact-emails.sql", () => {
	test("merges case duplicates keeping the most restrictive state", async () => {
		if (!available) {
			console.warn("Postgres not reachable; skipping SQL cleanup test");
			return;
		}
		await seed();
		await client.query(script);

		const contacts = await client.query(
			"select id, email, organization_id, status, suppression_reason, deleted_at, first_name from contact order by organization_id, email",
		);
		expect(contacts.rows).toEqual([
			{
				id: "A",
				email: "bob@x.com",
				organization_id: "o1",
				status: "blocked",
				suppression_reason: "hard_bounce",
				deleted_at: null,
				first_name: "Bob",
			},
			{
				id: "C",
				email: "carol@y.com",
				organization_id: "o1",
				status: "subscribed",
				suppression_reason: null,
				deleted_at: null,
				first_name: null,
			},
			{
				id: "D",
				email: "bob@x.com",
				organization_id: "o2",
				status: "subscribed",
				suppression_reason: null,
				deleted_at: null,
				first_name: null,
			},
		]);

		const subs = await client.query(
			"select contact_id, channel_id, status from channel_subscription order by channel_id",
		);
		expect(subs.rows).toEqual([
			{ contact_id: "A", channel_id: "ch1", status: "unenrolled" },
			{ contact_id: "A", channel_id: "ch2", status: "unenrolled" },
		]);

		const groups = await client.query("select contact_id from contact_group");
		expect(groups.rows).toEqual([{ contact_id: "A" }]);

		const props = await client.query(
			"select contact_id, value from contact_property_value",
		);
		expect(props.rows).toEqual([{ contact_id: "A", value: "a" }]);

		const enrollments = await client.query(
			"select contact_id from automation_enrollment",
		);
		expect(enrollments.rows).toEqual([{ contact_id: "A" }]);

		// Idempotent: a second run changes nothing.
		await client.query(script);
		const again = await client.query("select count(*)::int as n from contact");
		expect(again.rows[0].n).toBe(3);
	});
});
