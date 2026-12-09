import { describe, expect, test } from "bun:test";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { hasEventType } from "@reloop/logs/routes/logs/list-email-logs/list-email-logs.controllers";
import { and, eq } from "drizzle-orm";

describe("hasEventType", () => {
	const where = and(
		eq(schema.emailLog.organizationId, "org_1"),
		hasEventType("opened"),
	);

	test("correlates to the aliased table in relational queries", () => {
		const { sql } = db.query.emailLog
			.findMany({
				where,
				limit: 11,
				with: { events: { columns: { type: true } } },
			})
			.toSQL();
		expect(sql).toContain('"ev"."email_log_id" = "emailLog"."id"');
		expect(sql).not.toContain('"email_log"."id"');
	});

	test("correlates to the plain table in the count query", () => {
		const { sql, params } = db
			.select({ id: schema.emailLog.id })
			.from(schema.emailLog)
			.where(where)
			.toSQL();
		expect(sql).toContain('"ev"."email_log_id" = "email_log"."id"');
		expect(params).toContain("opened");
	});
});
