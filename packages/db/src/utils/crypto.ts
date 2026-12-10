import crypto from "node:crypto";

const ALGORITHM = "aes-256-gcm";
const IV_LENGTH = 12; // 12 bytes for GCM
const TAG_LENGTH = 16;
const PREFIX = "enc:";

/**
 * Development-only escape hatch: store new secrets in plaintext when no key
 * is configured. Honored only when NODE_ENV is explicitly "development" or
 * "test", so an unset NODE_ENV in a production container still fails closed.
 */
const PLAINTEXT_OPT_OUT_ENV = "WEBHOOK_ALLOW_PLAINTEXT_SECRETS";

const KEY_HELP =
	"Set WEBHOOK_ENCRYPTION_KEY to 64 hex characters (32 bytes), e.g. `openssl rand -hex 32`.";

class SecretCryptoError extends Error {
	constructor(message: string) {
		super(message);
		this.name = "SecretCryptoError";
	}
}

type KeyState =
	| { kind: "ok"; key: Buffer }
	| { kind: "missing" }
	| { kind: "invalid"; length: number };

// Read on every call (not cached) so tests and key rotation via env reload work.
function readEncryptionKey(): KeyState {
	const keyStr = process.env.WEBHOOK_ENCRYPTION_KEY;
	if (!keyStr) return { kind: "missing" };

	// A 64-character hex string (representing 32 bytes)
	if (/^[0-9a-fA-F]{64}$/.test(keyStr)) {
		return { kind: "ok", key: Buffer.from(keyStr, "hex") };
	}

	// Or a raw 32-byte string
	const buffer = Buffer.from(keyStr, "utf8");
	if (buffer.length === 32) return { kind: "ok", key: buffer };

	return { kind: "invalid", length: buffer.length };
}

function requireKey(): Buffer {
	const state = readEncryptionKey();
	if (state.kind === "ok") return state.key;
	if (state.kind === "invalid") {
		// A misconfigured key is always an error: silently falling back to
		// plaintext is how secrets end up unencrypted in production.
		throw new SecretCryptoError(
			`WEBHOOK_ENCRYPTION_KEY is ${state.length} bytes; expected 32 bytes or 64 hex chars. ${KEY_HELP}`,
		);
	}
	throw new SecretCryptoError(
		`WEBHOOK_ENCRYPTION_KEY is not set, so secrets cannot be stored or read. ${KEY_HELP}`,
	);
}

function plaintextOptOutAllowed(): boolean {
	const env = process.env.NODE_ENV;
	return (
		(env === "development" || env === "test") &&
		process.env[PLAINTEXT_OPT_OUT_ENV] === "true"
	);
}

function encryptWithKey(plaintext: string, key: Buffer): string {
	const iv = crypto.randomBytes(IV_LENGTH);
	const cipher = crypto.createCipheriv(ALGORITHM, key, iv);
	let ciphertext = cipher.update(plaintext, "utf8", "hex");
	ciphertext += cipher.final("hex");
	const tag = cipher.getAuthTag();
	return `${PREFIX}${iv.toString("hex")}:${tag.toString("hex")}:${ciphertext}`;
}

function decryptWithKey(value: string, key: Buffer): string {
	const parts = value.slice(PREFIX.length).split(":");
	const [ivHex, tagHex, encryptedTextHex] = parts;
	if (parts.length !== 3 || !ivHex || !tagHex || !encryptedTextHex) {
		throw new SecretCryptoError("Encrypted secret has an invalid format.");
	}
	const iv = Buffer.from(ivHex, "hex");
	const tag = Buffer.from(tagHex, "hex");
	// Reject truncated tags: GCM would otherwise accept a shortened tag.
	if (iv.length !== IV_LENGTH || tag.length !== TAG_LENGTH) {
		throw new SecretCryptoError("Encrypted secret has an invalid format.");
	}
	try {
		const decipher = crypto.createDecipheriv(ALGORITHM, key, iv);
		decipher.setAuthTag(tag);
		let decrypted = decipher.update(
			Buffer.from(encryptedTextHex, "hex"),
			undefined,
			"utf8",
		);
		decrypted += decipher.final("utf8");
		return decrypted;
	} catch {
		// Wrong key or tampered ciphertext. Never fall back to the stored
		// string: it would become the HMAC signing key.
		throw new SecretCryptoError(
			"Failed to decrypt secret (wrong WEBHOOK_ENCRYPTION_KEY or corrupted value).",
		);
	}
}

let legacyPlaintextReads = 0;

/**
 * Compatibility path for rows written before encryption was mandatory.
 * Kept so existing webhooks keep delivering; logged so operators can find
 * and rotate them. Logs the first read and then every 1000th to avoid
 * flooding delivery workers.
 */
function readLegacyPlaintextSecret(value: string): string {
	legacyPlaintextReads++;
	if (legacyPlaintextReads === 1 || legacyPlaintextReads % 1000 === 0) {
		console.warn(
			`[secret-crypto] Read a legacy plaintext secret (${legacyPlaintextReads} so far in this process). Rotate the webhook secret to store it encrypted.`,
		);
	}
	return value;
}

/** True when a stored value predates encryption (no `enc:` prefix). */
export function isLegacyPlaintextSecret(stored: string): boolean {
	return stored.length > 0 && !stored.startsWith(PREFIX);
}

/**
 * Throws when secrets cannot be encrypted in this environment. Call at
 * service startup so a missing key fails the deploy instead of the first
 * write. Development may opt out with WEBHOOK_ALLOW_PLAINTEXT_SECRETS=true.
 */
export function assertSecretEncryptionConfigured(): void {
	const state = readEncryptionKey();
	if (state.kind === "ok") return;
	if (state.kind === "missing" && plaintextOptOutAllowed()) return;
	requireKey();
}

/**
 * Encrypt a webhook secret for storage. Throws when the key is missing or
 * invalid, unless development explicitly opted out of encryption.
 */
export function encryptSecret(plaintext: string): string {
	if (!plaintext) {
		throw new SecretCryptoError("Refusing to store an empty secret.");
	}
	const state = readEncryptionKey();
	if (state.kind === "missing" && plaintextOptOutAllowed()) {
		console.warn(
			`[secret-crypto] Storing a secret in plaintext because ${PLAINTEXT_OPT_OUT_ENV}=true (development only).`,
		);
		return plaintext;
	}
	return encryptWithKey(plaintext, requireKey());
}

/**
 * Decrypt a stored webhook secret. Throws on any failure (missing key, bad
 * format, wrong key, tampering). Values without the `enc:` prefix are legacy
 * plaintext rows and are returned through a logged compatibility path.
 */
export function decryptSecret(stored: string): string {
	if (!stored) {
		// An empty HMAC key would make every signature trivially forgeable.
		throw new SecretCryptoError("Stored secret is empty.");
	}
	if (!stored.startsWith(PREFIX)) return readLegacyPlaintextSecret(stored);
	return decryptWithKey(stored, requireKey());
}

/**
 * Fail-closed variant for credentials that must never sit in plaintext
 * (e.g. customer SMTP passwords). Throws without a key, even in development.
 */
export function encryptSecretStrict(plaintext: string): string {
	return encryptWithKey(plaintext, requireKey());
}

/** Throws if the value is not encrypted or cannot be decrypted. */
export function decryptSecretStrict(ciphertext: string): string {
	if (!ciphertext.startsWith(PREFIX)) {
		throw new SecretCryptoError("Secret is not encrypted.");
	}
	return decryptWithKey(ciphertext, requireKey());
}
