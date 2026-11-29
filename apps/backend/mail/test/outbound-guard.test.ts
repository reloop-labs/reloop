import { describe, expect, test } from "bun:test";
import {
	assertDisplayNameNotSpoofed,
	assertReplyToValid,
} from "../src/lib/outbound-guard";

describe("assertReplyToValid", () => {
	test("allows the same domain, a parent domain and a sibling subdomain", () => {
		expect(() =>
			assertReplyToValid("hi@example.com", "support@example.com"),
		).not.toThrow();
		expect(() =>
			assertReplyToValid("Acme <hi@mail.example.com>", "support@example.com"),
		).not.toThrow();
		expect(() =>
			assertReplyToValid("hi@send.example.com", [
				"a@example.com",
				"b@help.example.com",
			]),
		).not.toThrow();
		expect(() =>
			assertReplyToValid("hi@mail.example.co.uk", "support@example.co.uk"),
		).not.toThrow();
	});

	test("blocks a different registrable domain", () => {
		expect(() =>
			assertReplyToValid("hi@mail.example.com", "support@other.com"),
		).toThrow();
		expect(() =>
			assertReplyToValid("hi@example.co.uk", "support@other.co.uk"),
		).toThrow();
	});

	test("keeps private suffixes apart", () => {
		expect(() =>
			assertReplyToValid("hi@alice.github.io", "support@bob.github.io"),
		).toThrow();
	});

	test("rejects an invalid address", () => {
		expect(() =>
			assertReplyToValid("hi@example.com", "not-an-email"),
		).toThrow();
	});
});

describe("assertDisplayNameNotSpoofed", () => {
	test("allows generic role names on the sender's own domain", () => {
		for (const name of [
			"Support",
			"Excaliclaw Support",
			"Billing",
			"Security Team",
		]) {
			expect(() =>
				assertDisplayNameNotSpoofed(`${name} <support@excaliclaw.com>`),
			).not.toThrow();
		}
	});

	test("blocks third-party brand impersonation", () => {
		expect(() =>
			assertDisplayNameNotSpoofed("PayPal Support <help@excaliclaw.com>"),
		).toThrow();
		expect(() =>
			assertDisplayNameNotSpoofed("UPS <track@startups.io>"),
		).toThrow();
	});

	test("allows a brand sending from its own domain", () => {
		expect(() =>
			assertDisplayNameNotSpoofed("Stripe <notify@stripe.com>"),
		).not.toThrow();
		expect(() =>
			assertDisplayNameNotSpoofed("Bank of America <a@mail.bankofamerica.com>"),
		).not.toThrow();
	});
});
