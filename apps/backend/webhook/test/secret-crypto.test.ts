/**
 * Webhook secret encryption must fail closed: no silent plaintext storage,
 * and a decryption failure must never hand back the stored string (which
 * would then become the HMAC signing key).
 */
import { afterEach, beforeEach, describe, expect, test } from "bun:test";
import {
	assertSecretEncryptionConfigured,
	decryptSecret,
	decryptSecretStrict,
	encryptSecret,
	encryptSecretStrict,
	isLegacyPlaintextSecret,
} from "../../../../packages/db/src/utils/crypto";

const KEY_A = "a".repeat(64);
const KEY_B = "b".repeat(64);

const saved = {
	key: process.env.WEBHOOK_ENCRYPTION_KEY,
	env: process.env.NODE_ENV,
	optOut: process.env.WEBHOOK_ALLOW_PLAINTEXT_SECRETS,
};

function setEnv(name: string, value: string | undefined): void {
	if (value === undefined) delete process.env[name];
	else process.env[name] = value;
}

beforeEach(() => {
	setEnv("WEBHOOK_ENCRYPTION_KEY", KEY_A);
	setEnv("NODE_ENV", "production");
	setEnv("WEBHOOK_ALLOW_PLAINTEXT_SECRETS", undefined);
});

afterEach(() => {
	setEnv("WEBHOOK_ENCRYPTION_KEY", saved.key);
	setEnv("NODE_ENV", saved.env);
	setEnv("WEBHOOK_ALLOW_PLAINTEXT_SECRETS", saved.optOut);
});

describe("encryptSecret", () => {
	test("round-trips with a valid key", () => {
		const enc = encryptSecret("whsec_abc");
		expect(enc.startsWith("enc:")).toBe(true);
		expect(decryptSecret(enc)).toBe("whsec_abc");
	});

	test("throws instead of storing plaintext when the key is missing", () => {
		setEnv("WEBHOOK_ENCRYPTION_KEY", undefined);
		expect(() => encryptSecret("whsec_abc")).toThrow();
	});

	test("throws when the key has the wrong length", () => {
		setEnv("WEBHOOK_ENCRYPTION_KEY", "too-short");
		expect(() => encryptSecret("whsec_abc")).toThrow();
	});

	test("an unset NODE_ENV does not enable the plaintext opt-out", () => {
		setEnv("WEBHOOK_ENCRYPTION_KEY", undefined);
		setEnv("NODE_ENV", undefined);
		setEnv("WEBHOOK_ALLOW_PLAINTEXT_SECRETS", "true");
		expect(() => encryptSecret("whsec_abc")).toThrow();
	});

	test("production ignores the plaintext opt-out", () => {
		setEnv("WEBHOOK_ENCRYPTION_KEY", undefined);
		setEnv("WEBHOOK_ALLOW_PLAINTEXT_SECRETS", "true");
		expect(() => encryptSecret("whsec_abc")).toThrow();
		expect(() => assertSecretEncryptionConfigured()).toThrow();
	});

	test("development may explicitly opt out", () => {
		setEnv("WEBHOOK_ENCRYPTION_KEY", undefined);
		setEnv("NODE_ENV", "development");
		setEnv("WEBHOOK_ALLOW_PLAINTEXT_SECRETS", "true");
		expect(encryptSecret("whsec_abc")).toBe("whsec_abc");
		expect(() => assertSecretEncryptionConfigured()).not.toThrow();
	});

	test("refuses an empty secret", () => {
		expect(() => encryptSecret("")).toThrow();
	});
});

describe("assertSecretEncryptionConfigured", () => {
	test("passes with a valid key and fails without one", () => {
		expect(() => assertSecretEncryptionConfigured()).not.toThrow();
		setEnv("WEBHOOK_ENCRYPTION_KEY", undefined);
		expect(() => assertSecretEncryptionConfigured()).toThrow();
	});
});

describe("decryptSecret", () => {
	test("throws on a wrong key instead of returning the ciphertext", () => {
		const enc = encryptSecret("whsec_abc");
		setEnv("WEBHOOK_ENCRYPTION_KEY", KEY_B);
		expect(() => decryptSecret(enc)).toThrow();
	});

	test("throws on tampered ciphertext", () => {
		const enc = encryptSecret("whsec_abc");
		const last = enc.at(-1) === "0" ? "1" : "0";
		expect(() => decryptSecret(`${enc.slice(0, -1)}${last}`)).toThrow();
	});

	test("throws on a malformed or truncated-tag value", () => {
		expect(() => decryptSecret("enc:zz")).toThrow();
		const [iv, , ct] = encryptSecret("whsec_abc").slice(4).split(":");
		expect(() => decryptSecret(`enc:${iv}:00:${ct}`)).toThrow();
	});

	test("throws when the key is missing for an encrypted value", () => {
		const enc = encryptSecret("whsec_abc");
		setEnv("WEBHOOK_ENCRYPTION_KEY", undefined);
		expect(() => decryptSecret(enc)).toThrow();
	});

	test("throws on an empty stored value", () => {
		expect(() => decryptSecret("")).toThrow();
	});

	test("still reads legacy plaintext rows (compatibility path)", () => {
		expect(isLegacyPlaintextSecret("whsec_legacy")).toBe(true);
		expect(decryptSecret("whsec_legacy")).toBe("whsec_legacy");
	});
});

describe("strict variants keep their contract", () => {
	test("encryptSecretStrict throws without a key even in development", () => {
		setEnv("WEBHOOK_ENCRYPTION_KEY", undefined);
		setEnv("NODE_ENV", "development");
		setEnv("WEBHOOK_ALLOW_PLAINTEXT_SECRETS", "true");
		expect(() => encryptSecretStrict("hunter2")).toThrow();
	});

	test("decryptSecretStrict round-trips and rejects plaintext", () => {
		expect(decryptSecretStrict(encryptSecretStrict("hunter2"))).toBe("hunter2");
		expect(() => decryptSecretStrict("hunter2")).toThrow();
	});
});
