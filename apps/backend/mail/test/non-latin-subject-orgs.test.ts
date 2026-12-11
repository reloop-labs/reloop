import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { assertSubjectScript } from "@reloop/be-mail/lib/outbound-guard";

beforeAll(() => {
	process.env.ALLOW_NON_LATIN_SUBJECT_ORGS = " org_allowed , org_other ";
});
afterAll(() => {
	delete process.env.ALLOW_NON_LATIN_SUBJECT_ORGS;
});

const SUBJECT = "BeaComm - 登录验证码";

describe("non-Latin subject org allowlist", () => {
	test("allowlisted org can send a CJK subject", () => {
		expect(() => assertSubjectScript(SUBJECT, "org_allowed")).not.toThrow();
		expect(() => assertSubjectScript(SUBJECT, "org_other")).not.toThrow();
	});

	test("other orgs are still blocked", () => {
		expect(() => assertSubjectScript(SUBJECT, "org_blocked")).toThrow(
			"Suspicious email subject",
		);
		expect(() => assertSubjectScript(SUBJECT, "ORG_ALLOWED")).toThrow();
		expect(() => assertSubjectScript(SUBJECT)).toThrow();
	});

	test("Latin subjects are unaffected", () => {
		expect(() => assertSubjectScript("Your code", "org_blocked")).not.toThrow();
	});
});
