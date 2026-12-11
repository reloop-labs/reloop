import { describe, expect, test } from "bun:test";
import { buildRfcMessage } from "../src/lib/kumomta-client";

const base = {
	from: "agent@example.com",
	to: "customer@example.org",
	bcc: "audit@example.org",
	subject: "Hello",
	html: '<p>Hi</p><img src="https://link.reloop.sh/open/abc" />',
	text: "Hi",
	customHeaders: {
		"X-Api-Key": "rl_prod_secret",
		"X-Org-ID": "org_1",
		"X-Email-Log-ID": "eml_1",
		"X-Reloop-TLS-Mode": "opportunistic",
		"In-Reply-To": "<root@example.org>",
	},
	maxAttachmentBytes: 1024,
	planId: "free",
};

const header = (source: string, name: string): string | undefined =>
	new RegExp(`^${name}:\\s*(.+)$`, "im").exec(source)?.[1]?.trim();

describe("buildRfcMessage sent copy", () => {
	test("no sent copy unless asked", async () => {
		const built = await buildRfcMessage(base);
		expect(built.sentCopy).toBeNull();
		expect(header(built.content, "Message-ID")).toBe(built.rfcMessageId);
	});

	test("sent copy shares the Message-ID, keeps Bcc, drops internal headers and tracking", async () => {
		const built = await buildRfcMessage({
			...base,
			sentCopy: { html: "<p>Hi</p>", text: "Hi" },
		});
		const copy = built.sentCopy ?? "";

		expect(built.rfcMessageId).toMatch(/^<[0-9a-f-]{36}@example\.com>$/);
		expect(header(built.content, "Message-ID")).toBe(built.rfcMessageId);
		expect(header(copy, "Message-ID")).toBe(built.rfcMessageId);

		// Bcc never goes out on the wire, but stays on the sender's copy.
		expect(header(built.content, "Bcc")).toBeUndefined();
		expect(header(copy, "Bcc")).toBe("audit@example.org");

		// The outbound MTA needs the routing headers; the mailbox must never see them.
		expect(header(built.content, "X-Api-Key")).toBe("rl_prod_secret");
		for (const name of [
			"X-Api-Key",
			"X-Org-ID",
			"X-Email-Log-ID",
			"X-Reloop-TLS-Mode",
		]) {
			expect(header(copy, name)).toBeUndefined();
		}
		expect(header(copy, "In-Reply-To")).toBe("<root@example.org>");

		// The copy is what the sender wrote, without the tracking pixel.
		expect(built.content).toContain("link.reloop.sh/open");
		expect(copy).not.toContain("link.reloop.sh/open");
	});
});
