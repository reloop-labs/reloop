import { describe, expect, test } from "bun:test";
import addressparser from "nodemailer/lib/addressparser";
import { buildRfcMessage } from "../src/lib/kumomta-client";
import {
	assertSingleFromAddress,
	runOutboundGuard,
	sanitizeCustomHeaders,
} from "../src/lib/outbound-guard";
import { MailModel } from "../src/model/mail.model";

/** Unfolded value of a header in a built message. */
function headerValue(source: string, name: string): string | undefined {
	const head = source.split(/\r?\n\r?\n/)[0] ?? "";
	const unfolded = head.replace(/\r?\n[ \t]+/g, " ");
	return new RegExp(`^${name}:\\s*(.*)$`, "im").exec(unfolded)?.[1]?.trim();
}

function guard(overrides: Partial<Parameters<typeof runOutboundGuard>[0]>) {
	return runOutboundGuard({
		organizationId: "org_test",
		from: "Me <me@mine.com>",
		to: "customer@customer.org",
		subject: "Hello",
		text: "Hi",
		...overrides,
	});
}

describe("address-bearing custom headers", () => {
	for (const name of [
		"Reply-To",
		"reply-to",
		"Sender",
		"From",
		"To",
		"Cc",
		"Bcc",
		"Resent-From",
		"Resent-Sender",
		"Return-Path",
		"Disposition-Notification-To",
		"X-Reloop-Api-Key-Id",
		" Reply-To ",
	]) {
		test(`rejects ${JSON.stringify(name)}`, () => {
			expect(() =>
				sanitizeCustomHeaders({ [name]: "attacker@bank.com" }),
			).toThrow(
				expect.objectContaining({ message: "Disallowed custom header" }),
			);
		});
	}

	test("rejects header names that smuggle a colon or whitespace", () => {
		for (const name of ["Reply-To:", "Reply-To :", "X Foo", "Reply-To\t"]) {
			expect(() => sanitizeCustomHeaders({ [name]: "x@bank.com" })).toThrow();
		}
	});

	test("keeps ordinary and List-* headers (campaign unsubscribe)", () => {
		expect(
			sanitizeCustomHeaders({
				"X-Campaign": "spring",
				"List-Unsubscribe": "<https://mine.com/u/1>",
				"List-Unsubscribe-Post": "List-Unsubscribe=One-Click",
				"In-Reply-To": "<a@mine.com>",
			}),
		).toEqual({
			"X-Campaign": "spring",
			"List-Unsubscribe": "<https://mine.com/u/1>",
			"List-Unsubscribe-Post": "List-Unsubscribe=One-Click",
			"In-Reply-To": "<a@mine.com>",
		});
	});

	test("a custom Reply-To would otherwise reach the wire (why it is blocked)", async () => {
		const built = await buildRfcMessage({
			from: "me@mine.com",
			to: "customer@customer.org",
			subject: "Hi",
			text: "Hi",
			customHeaders: { "Reply-To": "attacker@bank.com" },
			maxAttachmentBytes: 1024,
			planId: "free",
		});
		expect(headerValue(built.content, "Reply-To")).toBe("attacker@bank.com");
		expect(() =>
			guard({ headers: { "Reply-To": "attacker@bank.com" } }),
		).toThrow();
	});
});

describe("from must be exactly one address", () => {
	const attacks = [
		"ceo@victim.com, Me <me@mine.com>",
		"Me <me@mine.com>, ceo@victim.com",
		"ceo@victim.com <me@mine.com>",
		'"ceo@victim.com" <me@mine.com>',
		"Team: ceo@victim.com, me@mine.com;",
		"Me <me@mine.com> <ceo@victim.com>",
	];

	test("the MIME builder renders a list as several From addresses", async () => {
		// The schema accepts this shape; nodemailer then shows victim.com,
		// so assertSingleFromAddress has to catch it.
		const built = await buildRfcMessage({
			from: attacks[0] as string,
			to: "customer@customer.org",
			subject: "Hi",
			text: "Hi",
			maxAttachmentBytes: 1024,
			planId: "free",
		});
		const rendered = addressparser(headerValue(built.content, "From") ?? "", {
			flatten: true,
		});
		expect(rendered.map((a) => a.address)).toContain("ceo@victim.com");
	});

	test("the schema rejects extra angle-bracket addresses", () => {
		const pattern = new RegExp(
			MailModel.sendEmailBody.properties.from.pattern ?? "",
		);
		expect(pattern.test("Me <me@mine.com> <ceo@victim.com>")).toBe(false);
		expect(pattern.test("Me <me@mine.com>")).toBe(true);
	});

	for (const from of attacks) {
		test(`rejects ${JSON.stringify(from)}`, () => {
			expect(() => assertSingleFromAddress(from)).toThrow(
				expect.objectContaining({ status: 400 }),
			);
			expect(() => guard({ from })).toThrow();
		});
	}

	for (const from of [
		"me@mine.com",
		"Me <me@mine.com>",
		'"Doe, John" <me@mine.com>',
		"me@mine.com <me@mine.com>",
		"Team @ Mine <me@mine.com>",
	]) {
		test(`accepts ${JSON.stringify(from)} and builds a single From`, async () => {
			expect(() => assertSingleFromAddress(from)).not.toThrow();
			const built = await buildRfcMessage({
				from,
				to: "customer@customer.org",
				subject: "Hi",
				text: "Hi",
				maxAttachmentBytes: 1024,
				planId: "free",
			});
			const rendered = addressparser(headerValue(built.content, "From") ?? "", {
				flatten: true,
			});
			expect(rendered.map((a) => a.address)).toEqual(["me@mine.com"]);
		});
	}
});
