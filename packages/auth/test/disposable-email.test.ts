import { describe, expect, test } from "bun:test";
import {
	DISPOSABLE_EMAIL_MESSAGE,
	isDisposableEmail,
} from "@reloop/auth/disposable-email";

describe("isDisposableEmail", () => {
	test("flags throwaway inbox domains", () => {
		for (const email of [
			"someone@mailinator.com",
			"someone@yopmail.com",
			"someone@guerrillamail.com",
			"someone@10minutemail.com",
		]) {
			expect(isDisposableEmail(email)).toBe(true);
		}
	});

	test("ignores case, padding and plus tags", () => {
		expect(isDisposableEmail("  Someone+x@MAILINATOR.com ")).toBe(true);
	});

	test("allows real providers and company domains", () => {
		for (const email of [
			"someone@gmail.com",
			"someone@outlook.com",
			"someone@proton.me",
			"founder@reloop.sh",
		]) {
			expect(isDisposableEmail(email)).toBe(false);
		}
	});

	test("treats missing or unparseable input as not disposable", () => {
		for (const email of [undefined, null, "", "not-an-email@"]) {
			expect(isDisposableEmail(email)).toBe(false);
		}
	});
});

describe("disposable refusal message", () => {
	test("tells the user what to use instead", () => {
		expect(DISPOSABLE_EMAIL_MESSAGE.toLowerCase()).toContain("disposable");
		expect(DISPOSABLE_EMAIL_MESSAGE.toLowerCase()).toContain(
			"work or personal",
		);
	});
});
