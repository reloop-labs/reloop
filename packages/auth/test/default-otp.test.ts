import { describe, expect, test } from "bun:test";
import {
	createDefaultOtpPolicy,
	type DefaultOtpIgnoredReason,
	type DefaultOtpPolicyDeps,
	defaultOtpIgnoredMessage,
} from "@reloop/auth/setup/default-otp";

const CODE = "424242";

function policy(overrides: Partial<DefaultOtpPolicyDeps> = {}) {
	const ignored: DefaultOtpIgnoredReason[] = [];
	let lookups = 0;
	let anyUser = false;
	const instance = createDefaultOtpPolicy({
		defaultOtp: CODE,
		nodeEnv: "production",
		setupMode: "true",
		hasAnyUser: async () => {
			lookups += 1;
			return anyUser;
		},
		onIgnored: (reason) => ignored.push(reason),
		...overrides,
	});
	return {
		instance,
		ignored,
		lookups: () => lookups,
		createUser: () => {
			anyUser = true;
		},
		deleteUsers: () => {
			anyUser = false;
		},
	};
}

describe("DEFAULT_OTP policy", () => {
	test("is honoured in development without touching the database", async () => {
		const { instance, lookups, ignored } = policy({
			nodeEnv: "development",
			setupMode: undefined,
			hasAnyUser: async () => true,
		});
		expect(await instance.refresh()).toBe(true);
		expect(instance.generateOtp()).toBe(CODE);
		expect(instance.isRejectedOtp(CODE)).toBe(false);
		expect(lookups()).toBe(0);
		expect(ignored).toEqual([]);
	});

	test("is honoured during setup before any account exists", async () => {
		const { instance, ignored } = policy();
		expect(await instance.refresh()).toBe(true);
		expect(instance.generateOtp()).toBe(CODE);
		expect(instance.isRejectedOtp(CODE)).toBe(false);
		expect(ignored).toEqual([]);
	});

	test("is ignored once setup has created an account", async () => {
		const { instance, ignored, createUser } = policy();
		expect(await instance.refresh()).toBe(true);
		createUser();
		expect(await instance.refresh()).toBe(false);

		const otp = instance.generateOtp();
		expect(otp).not.toBe(CODE);
		expect(otp).toMatch(/^\d{6}$/);
		expect(instance.isRejectedOtp(CODE)).toBe(true);
		expect(instance.isRejectedOtp(otp)).toBe(false);
		expect(ignored).toEqual(["setup_complete"]);
	});

	test("stays ignored after setup, even if every account is deleted", async () => {
		const { instance, ignored, createUser, deleteUsers, lookups } = policy();
		createUser();
		await instance.refresh();
		deleteUsers();
		expect(await instance.refresh()).toBe(false);
		expect(await instance.refresh()).toBe(false);
		expect(lookups()).toBe(1);
		expect(ignored).toEqual(["setup_complete"]);
	});

	test("is ignored in production when setup mode is off", async () => {
		const { instance, ignored, lookups } = policy({ setupMode: "false" });
		expect(await instance.refresh()).toBe(false);
		expect(instance.generateOtp()).not.toBe(CODE);
		expect(instance.isRejectedOtp(CODE)).toBe(true);
		expect(lookups()).toBe(0);
		expect(ignored).toEqual(["setup_mode_off"]);
	});

	test("fails closed before the first refresh and when the lookup fails", async () => {
		const { instance } = policy({
			hasAnyUser: async () => {
				throw new Error("database down");
			},
		});
		expect(instance.isHonoured()).toBe(false);
		expect(instance.generateOtp()).not.toBe(CODE);
		expect(await instance.refresh()).toBe(false);
		expect(instance.generateOtp()).not.toBe(CODE);
	});

	test("random codes never collide with the fixed code", async () => {
		const { instance } = policy({ setupMode: "false" });
		await instance.refresh();
		for (let i = 0; i < 2000; i += 1) {
			const otp = instance.generateOtp();
			expect(otp).not.toBe(CODE);
			expect(otp).toMatch(/^[1-9]\d{5}$/);
		}
	});

	test("an empty value counts as unset", async () => {
		const { instance, ignored } = policy({ defaultOtp: "  " });
		expect(instance.configured).toBe(false);
		expect(await instance.refresh()).toBe(false);
		expect(instance.isDefaultOtp("")).toBe(false);
		expect(instance.isRejectedOtp("")).toBe(false);
		expect(ignored).toEqual([]);
	});

	test("the warning never contains the code", async () => {
		const { instance, ignored, createUser } = policy();
		createUser();
		await instance.refresh();
		for (const reason of ignored) {
			const message = defaultOtpIgnoredMessage(reason);
			expect(message).toContain("Remove DEFAULT_OTP");
			expect(message).not.toContain(CODE);
		}
		expect(defaultOtpIgnoredMessage("setup_mode_off")).not.toContain(CODE);
	});
});
