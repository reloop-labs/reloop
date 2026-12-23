import { describe, expect, test } from "bun:test";
import { isSmsGatewayAddress, scoreOutboundAbuse } from "../src/outbound-abuse";

describe("scoreOutboundAbuse", () => {
	test("a normal transactional send is not abuse", () => {
		const score = scoreOutboundAbuse({
			from: "billing@acme.com",
			to: "user@gmail.com",
			subject: "Your invoice for September",
			text: "Thanks for being a customer. https://acme.com/invoices/1",
		});
		expect(score.severity).toBe("none");
	});

	test("the CVE / Telus MMS campaign is blocked as high", () => {
		const score = scoreOutboundAbuse({
			from: "crypto.non-custodial-wallets@cve.patch-security.to",
			to: "4317342009@mms.mb.telus.com",
			subject: "CVE-2026-48291",
			text: "qiw.to/vHGDW CRITICAL Security Alert (CVE-2026-48291) bypasses crypto wallet security resulting to 51k+ losses in 8 hours",
		});
		expect(score.severity).toBe("high");
		expect(score.reasons).toContain("sms_gateway");
	});

	test("stacked phishing tokens without a gateway are still high", () => {
		const score = scoreOutboundAbuse({
			from: "alert@example.com",
			to: "victim@gmail.com",
			subject: "CVE-2026-48291 crypto wallet",
			text: "Non-custodial wallet drain. Connect your wallet.",
		});
		expect(score.severity).toBe("high");
	});

	test("one phishing token plus a URL is medium (notify, still send)", () => {
		const score = scoreOutboundAbuse({
			from: "alerts@exchange.com",
			to: "user@gmail.com",
			subject: "Wallet maintenance",
			text: "See https://exchange.com/status",
		});
		expect(score.severity).toBe("medium");
	});

	test("25 recipients is medium bulk", () => {
		const to = Array.from({ length: 25 }, (_, i) => `u${i}@gmail.com`);
		const score = scoreOutboundAbuse({
			from: "hello@acme.com",
			to,
			subject: "Product update",
			text: "We shipped a feature.",
		});
		expect(score.severity).toBe("medium");
		expect(score.reasons).toContain("bulk_recipients");
	});

	test("a verification code to a numeric QQ Mail inbox is not an SMS gateway", () => {
		const score = scoreOutboundAbuse({
			from: "noreply@mail.daziworks.com",
			to: "1234567890@qq.com",
			subject: "Yinjian device verification code",
			text: "Enter this code in the Yinjian app to verify your email address: 258111. This code expires in 5 minutes.",
		});
		expect(score.severity).toBe("none");
		expect(score.reasons).not.toContain("sms_gateway");
	});
});

describe("isSmsGatewayAddress", () => {
	test("carrier gateways stay blocked, with or without a display name", () => {
		expect(isSmsGatewayAddress("5551234567@vtext.com")).toBe(true);
		expect(isSmsGatewayAddress("someone@tmomail.net")).toBe(true);
		expect(isSmsGatewayAddress("Bob <x@tmomail.net>")).toBe(true);
		expect(isSmsGatewayAddress("Bob <5551234567@example.com>")).toBe(true);
	});

	test("numeric usernames at QQ and Chinese carrier mail are real inboxes", () => {
		expect(isSmsGatewayAddress("1234567890@qq.com")).toBe(false);
		expect(isSmsGatewayAddress("123456789012@vip.qq.com")).toBe(false);
		expect(isSmsGatewayAddress("1234567890@foxmail.com")).toBe(false);
		expect(isSmsGatewayAddress("Li <13800138000@139.com>")).toBe(false);
		expect(isSmsGatewayAddress("13300000000@189.cn")).toBe(false);
	});

	test("the exemption matches the exact host, not look-alikes", () => {
		expect(isSmsGatewayAddress("1234567890@qq.com.evil.io")).toBe(true);
		expect(isSmsGatewayAddress("1234567890@notqq.com")).toBe(true);
	});

	test("plain addresses are not gateways", () => {
		expect(isSmsGatewayAddress("bob@example.com")).toBe(false);
		expect(isSmsGatewayAddress("5551234567")).toBe(false);
	});
});
