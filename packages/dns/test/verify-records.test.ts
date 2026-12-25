import { describe, expect, test } from "bun:test";
import {
	checkDkimRecord,
	checkSpfRecord,
	classifyDnsError,
	countSpfRecords,
	dkimRecordMatches,
	dmarcRecordMatches,
	duplicateSpfReason,
	mxRecordMatches,
	normalizeMxLookupName,
	ownershipRecordMatches,
	spfRecordMatches,
} from "@reloop/dns/verify-records";

describe("spfRecordMatches", () => {
	test("skips a self-include on the host domain only", () => {
		const own = ["v=spf1 ip4:46.62.131.111 ip4:65.109.252.254 ~all"];
		const expected = "v=spf1 include:reloop.sh -all";
		expect(spfRecordMatches(own, expected, "reloop.sh")).toBe(true);
		expect(spfRecordMatches(own, expected, "Reloop.sh.")).toBe(true);
		expect(spfRecordMatches(own, expected, "example.com")).toBe(false);
		expect(
			spfRecordMatches(
				["v=spf1 ip4:1.2.3.4 ~all", "v=spf1 a ~all"],
				expected,
				"reloop.sh",
			),
		).toBe(false);
	});

	test("accepts an SPF record that still includes the required host", () => {
		expect(
			spfRecordMatches(
				["v=spf1 include:reloop.sh -all"],
				"v=spf1 include:reloop.sh -all",
			),
		).toBe(true);
	});

	test("rejects a record after the include is removed", () => {
		expect(
			spfRecordMatches(["v=spf1 -all"], "v=spf1 include:reloop.sh -all"),
		).toBe(false);
	});

	test("rejects duplicate SPF records (PermError, e.g. Orange OFR003_398)", () => {
		expect(
			spfRecordMatches(
				[
					"v=spf1 include:reloop.sh -all",
					"v=spf1 include:_spf.mail.hostinger.com ~all",
				],
				"v=spf1 include:reloop.sh -all",
			),
		).toBe(false);
	});

	test("rejects when no SPF record exists", () => {
		expect(
			spfRecordMatches(
				["brevo-code:bbdb9dc3f83166b4819fd4ccc4ebcc04"],
				"v=spf1 include:reloop.sh -all",
			),
		).toBe(false);
	});
});

describe("countSpfRecords / duplicateSpfReason", () => {
	test("counts only v=spf1 records", () => {
		expect(
			countSpfRecords([
				"v=spf1 include:reloop.sh -all",
				"v=spf1 include:_spf.mail.hostinger.com ~all",
				"brevo-code:bbdb9dc3f83166b4819fd4ccc4ebcc04",
			]),
		).toBe(2);
		expect(countSpfRecords(["v=spf1 include:reloop.sh -all"])).toBe(1);
		expect(countSpfRecords([])).toBe(0);
	});

	test("duplicate reason names the count and the fix", () => {
		const reason = duplicateSpfReason(2);
		expect(reason).toContain("2 SPF records");
		expect(reason).toContain("single TXT record");
	});
});

describe("dkimRecordMatches", () => {
	test("matches the published public key", () => {
		expect(
			dkimRecordMatches("v=DKIM1; k=rsa; p=abc123", "v=DKIM1; k=rsa; p=abc123"),
		).toBe(true);
	});

	test("rejects a replaced key", () => {
		expect(
			dkimRecordMatches("v=DKIM1; k=rsa; p=other", "v=DKIM1; k=rsa; p=abc123"),
		).toBe(false);
	});
});

describe("dmarcRecordMatches", () => {
	test("requires each expected tag", () => {
		expect(
			dmarcRecordMatches(
				"v=DMARC1; p=none; rua=mailto:dmarc@example.com",
				"v=DMARC1; p=none",
			),
		).toBe(true);
		expect(dmarcRecordMatches("v=DMARC1", "v=DMARC1; p=none")).toBe(false);
	});
});

describe("mxRecordMatches", () => {
	test("requires the exact exchange and priority", () => {
		expect(
			mxRecordMatches(
				[{ exchange: "inbound.reloop.sh", priority: 10 }],
				"inbound.reloop.sh",
				10,
			),
		).toBe(true);
		expect(
			mxRecordMatches(
				[{ exchange: "reloop.sh", priority: 10 }],
				"inbound.reloop.sh",
				10,
			),
		).toBe(false);
	});
});

describe("normalizeMxLookupName", () => {
	test("strips a legacy apex prefix", () => {
		expect(normalizeMxLookupName("@.example.com")).toBe("example.com");
	});
});

describe("live check outcomes", () => {
	test("treats a missing record as a mismatch", async () => {
		const outcome = await checkSpfRecord(
			"send.example.com",
			"v=spf1 include:reloop.sh -all",
			async () => {
				throw Object.assign(new Error("not found"), { code: "ENOTFOUND" });
			},
		);
		expect(outcome).toBe("mismatch");
	});

	test("treats a resolver timeout as a lookup failure", async () => {
		const outcome = await checkDkimRecord(
			"reloop._domainkey.example.com",
			"v=DKIM1; p=abc",
			async () => {
				throw Object.assign(new Error("DNS query timeout"), {
					code: "ETIMEOUT",
				});
			},
		);
		expect(outcome).toBe("lookup_failed");
	});

	test("classifies NXDOMAIN separately from a timeout", () => {
		expect(classifyDnsError({ code: "ENODATA" })).toBe("mismatch");
		expect(classifyDnsError({ code: "ETIMEOUT" })).toBe("lookup_failed");
	});
});

describe("ownershipRecordMatches", () => {
	const token = "reloop-verification=abc123";

	test("matches the exact token among other TXT values", () => {
		expect(
			ownershipRecordMatches([["google-site-verification=x"], [token]], token),
		).toBe(true);
	});

	test("joins TXT chunks before comparing", () => {
		expect(
			ownershipRecordMatches([["reloop-verification=", "abc123"]], token),
		).toBe(true);
	});

	test("rejects another org's token", () => {
		expect(
			ownershipRecordMatches([["reloop-verification=zzz999"]], token),
		).toBe(false);
	});
});
