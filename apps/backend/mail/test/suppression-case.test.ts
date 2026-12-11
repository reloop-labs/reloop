import { describe, expect, test } from "bun:test";
import { PgDialect } from "drizzle-orm/pg-core";
import { contactEmailMatches } from "../src/routes/mail/send-email/steps/step-2b-check-suppressions";

describe("send-time suppression lookup", () => {
	test("compares lower(email) so mixed-case stored suppressions still match", () => {
		const query = new PgDialect().sqlToQuery(
			contactEmailMatches(["bounced@x.com"]),
		);
		expect(query.sql).toBe('lower("contact"."email") in ($1)');
		expect(query.params).toEqual(["bounced@x.com"]);
	});
});
