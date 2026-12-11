//! Webhook secrets at rest, a port of `packages/db/src/utils/crypto.ts`.
//! Rust and Bun read and write the same rows, so the format and the
//! failure rules must match exactly.
//!
//! - Stored form: `enc:<iv hex>:<tag hex>:<ciphertext hex>`, AES-256-GCM
//!   with a 12-byte IV and a 16-byte tag, no associated data.
//! - Key: `WEBHOOK_ENCRYPTION_KEY`, either 64 hex characters or a raw
//!   32-byte string. Read on every call, like TS, so a reloaded env applies.
//! - Fails closed: a missing or invalid key, a malformed value, a wrong key
//!   and tampering are all errors. Never fall back to the stored string: it
//!   would become the HMAC signing key.
//! - Rows written before encryption was mandatory have no `enc:` prefix and
//!   are returned as is, with a warning, so existing webhooks keep working.
//! - Development may store new secrets in plaintext with
//!   `WEBHOOK_ALLOW_PLAINTEXT_SECRETS=true`, only when `NODE_ENV` is
//!   explicitly `development` or `test`.

use std::sync::atomic::{AtomicU64, Ordering};

use ring::{
	aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey},
	rand::{SecureRandom, SystemRandom},
};

pub const KEY_ENV: &str = "WEBHOOK_ENCRYPTION_KEY";
pub const PLAINTEXT_OPT_OUT_ENV: &str = "WEBHOOK_ALLOW_PLAINTEXT_SECRETS";

const PREFIX: &str = "enc:";
const IV_LENGTH: usize = 12;
const TAG_LENGTH: usize = 16;
const KEY_HELP: &str =
	"Set WEBHOOK_ENCRYPTION_KEY to 64 hex characters (32 bytes), e.g. `openssl rand -hex 32`.";

/// Any failure to store or read a secret. The messages are the TS ones.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct SecretCryptoError(pub String);

fn invalid_format() -> SecretCryptoError {
	SecretCryptoError("Encrypted secret has an invalid format.".into())
}

/// What `WEBHOOK_ENCRYPTION_KEY` holds.
#[derive(Clone, PartialEq, Eq)]
pub enum KeyState {
	Ok([u8; 32]),
	Missing,
	/// Set, but neither 64 hex characters nor 32 bytes; holds its length.
	Invalid(usize),
}

impl std::fmt::Debug for KeyState {
	// Never print the key.
	fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
		match self {
			Self::Ok(_) => f.write_str("Ok(<redacted>)"),
			Self::Missing => f.write_str("Missing"),
			Self::Invalid(len) => write!(f, "Invalid({len})"),
		}
	}
}

impl KeyState {
	/// Interprets a key value: 64 hex characters, else a raw 32-byte string.
	pub fn parse(value: Option<&str>) -> Self {
		let Some(value) = value.filter(|v| !v.is_empty()) else {
			return Self::Missing;
		};
		let mut key = [0u8; 32];
		if value.len() == 64 && hex::decode_to_slice(value, &mut key).is_ok() {
			return Self::Ok(key);
		}
		match <[u8; 32]>::try_from(value.as_bytes()) {
			Ok(raw) => Self::Ok(raw),
			Err(_) => Self::Invalid(value.len()),
		}
	}

	fn from_env() -> Self {
		match std::env::var(KEY_ENV) {
			Ok(value) => Self::parse(Some(&value)),
			Err(std::env::VarError::NotPresent) => Self::Missing,
			// Not UTF-8: certainly not a valid key.
			Err(std::env::VarError::NotUnicode(raw)) => Self::Invalid(raw.len()),
		}
	}
}

/// The key and the plaintext opt-out, read once. [`SecretCodec::from_env`]
/// reads the environment; tests build one with [`SecretCodec::new`].
#[derive(Debug, Clone)]
pub struct SecretCodec {
	key: KeyState,
	plaintext_opt_out: bool,
}

impl SecretCodec {
	pub fn new(key: KeyState, plaintext_opt_out: bool) -> Self {
		Self {
			key,
			plaintext_opt_out,
		}
	}

	pub fn from_env() -> Self {
		let node_env = std::env::var("NODE_ENV").ok();
		let opt_out = matches!(node_env.as_deref(), Some("development" | "test"))
			&& std::env::var(PLAINTEXT_OPT_OUT_ENV).is_ok_and(|v| v == "true");
		Self::new(KeyState::from_env(), opt_out)
	}

	fn require_key(&self) -> Result<LessSafeKey, SecretCryptoError> {
		match &self.key {
			KeyState::Ok(key) => {
				let unbound = UnboundKey::new(&AES_256_GCM, key)
					.map_err(|_| SecretCryptoError("Invalid AES key".into()))?;
				Ok(LessSafeKey::new(unbound))
			}
			// A misconfigured key is always an error: silently falling back
			// to plaintext is how secrets end up unencrypted in production.
			KeyState::Invalid(len) => Err(SecretCryptoError(format!(
				"WEBHOOK_ENCRYPTION_KEY is {len} bytes; expected 32 bytes or 64 hex chars. {KEY_HELP}"
			))),
			KeyState::Missing => Err(SecretCryptoError(format!(
				"WEBHOOK_ENCRYPTION_KEY is not set, so secrets cannot be stored or read. {KEY_HELP}"
			))),
		}
	}

	/// `assertSecretEncryptionConfigured`: call at startup so a missing key
	/// fails the deploy instead of the first write.
	pub fn assert_configured(&self) -> Result<(), SecretCryptoError> {
		match self.key {
			KeyState::Ok(_) => Ok(()),
			KeyState::Missing if self.plaintext_opt_out => Ok(()),
			_ => self.require_key().map(drop),
		}
	}

	/// `encryptSecret`: the stored form of a new secret. Refuses an empty
	/// secret, and needs a key unless development opted out.
	pub fn encrypt(&self, plaintext: &str) -> Result<String, SecretCryptoError> {
		if plaintext.is_empty() {
			return Err(SecretCryptoError(
				"Refusing to store an empty secret.".into(),
			));
		}
		if self.key == KeyState::Missing && self.plaintext_opt_out {
			tracing::warn!(
				"[secret-crypto] Storing a secret in plaintext because {PLAINTEXT_OPT_OUT_ENV}=true (development only)."
			);
			return Ok(plaintext.to_string());
		}
		encrypt_with_key(plaintext, &self.require_key()?)
	}

	/// `decryptSecret`: the secret from its stored form. Values without the
	/// `enc:` prefix are legacy plaintext rows, returned with a warning.
	pub fn decrypt(&self, stored: &str) -> Result<String, SecretCryptoError> {
		if stored.is_empty() {
			// An empty HMAC key would make every signature trivially forgeable.
			return Err(SecretCryptoError("Stored secret is empty.".into()));
		}
		if !stored.starts_with(PREFIX) {
			note_legacy_plaintext_read();
			return Ok(stored.to_string());
		}
		decrypt_with_key(stored, &self.require_key()?)
	}

	/// `encryptSecretStrict`: always encrypts, even in development, for
	/// credentials that must never sit in plaintext (SMTP passwords).
	pub fn encrypt_strict(&self, plaintext: &str) -> Result<String, SecretCryptoError> {
		encrypt_with_key(plaintext, &self.require_key()?)
	}

	/// `decryptSecretStrict`: fails on anything not encrypted.
	pub fn decrypt_strict(&self, ciphertext: &str) -> Result<String, SecretCryptoError> {
		if !ciphertext.starts_with(PREFIX) {
			return Err(SecretCryptoError("Secret is not encrypted.".into()));
		}
		decrypt_with_key(ciphertext, &self.require_key()?)
	}
}

/// `isLegacyPlaintextSecret`: a stored value from before encryption.
pub fn is_legacy_plaintext_secret(stored: &str) -> bool {
	!stored.is_empty() && !stored.starts_with(PREFIX)
}

/// [`SecretCodec::encrypt`] with the current environment.
pub fn encrypt_secret(plaintext: &str) -> Result<String, SecretCryptoError> {
	SecretCodec::from_env().encrypt(plaintext)
}

/// [`SecretCodec::decrypt`] with the current environment.
pub fn decrypt_secret(stored: &str) -> Result<String, SecretCryptoError> {
	SecretCodec::from_env().decrypt(stored)
}

/// [`SecretCodec::assert_configured`] with the current environment.
pub fn assert_secret_encryption_configured() -> Result<(), SecretCryptoError> {
	SecretCodec::from_env().assert_configured()
}

fn encrypt_with_key(plaintext: &str, key: &LessSafeKey) -> Result<String, SecretCryptoError> {
	let mut iv = [0u8; IV_LENGTH];
	SystemRandom::new()
		.fill(&mut iv)
		.map_err(|_| SecretCryptoError("No secure random source".into()))?;
	let mut buffer = plaintext.as_bytes().to_vec();
	let tag = key
		.seal_in_place_separate_tag(Nonce::assume_unique_for_key(iv), Aad::empty(), &mut buffer)
		.map_err(|_| SecretCryptoError("Failed to encrypt secret.".into()))?;
	Ok(format!(
		"{PREFIX}{}:{}:{}",
		hex::encode(iv),
		hex::encode(tag.as_ref()),
		hex::encode(&buffer)
	))
}

fn decrypt_with_key(value: &str, key: &LessSafeKey) -> Result<String, SecretCryptoError> {
	let parts: Vec<&str> = value[PREFIX.len()..].split(':').collect();
	let [iv_hex, tag_hex, ciphertext_hex] = parts[..] else {
		return Err(invalid_format());
	};
	if iv_hex.is_empty() || tag_hex.is_empty() || ciphertext_hex.is_empty() {
		return Err(invalid_format());
	}
	// Exact lengths: GCM would otherwise accept a truncated tag.
	let mut iv = [0u8; IV_LENGTH];
	let mut tag = [0u8; TAG_LENGTH];
	hex::decode_to_slice(iv_hex, &mut iv).map_err(|_| invalid_format())?;
	hex::decode_to_slice(tag_hex, &mut tag).map_err(|_| invalid_format())?;
	// Node's hex decoder silently drops bad digits; this one refuses them.
	// Either way the tag check below fails on a damaged ciphertext.
	let mut buffer = hex::decode(ciphertext_hex).map_err(|_| invalid_format())?;
	buffer.extend_from_slice(&tag);
	let plaintext = key
		.open_in_place(Nonce::assume_unique_for_key(iv), Aad::empty(), &mut buffer)
		.map_err(|_| {
			SecretCryptoError(
				"Failed to decrypt secret (wrong WEBHOOK_ENCRYPTION_KEY or corrupted value)."
					.into(),
			)
		})?;
	Ok(String::from_utf8_lossy(plaintext).into_owned())
}

static LEGACY_PLAINTEXT_READS: AtomicU64 = AtomicU64::new(0);

/// Logs the first legacy plaintext read and then every 1000th, so
/// operators find and rotate them without flooding delivery workers.
fn note_legacy_plaintext_read() {
	let count = LEGACY_PLAINTEXT_READS.fetch_add(1, Ordering::Relaxed) + 1;
	if count == 1 || count.is_multiple_of(1000) {
		tracing::warn!(
			count,
			"[secret-crypto] Read a legacy plaintext secret. Rotate the webhook secret to store it encrypted."
		);
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	const HEX_KEY: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
	const RAW_KEY: &str = "abcdefghijklmnopqrstuvwxyz012345";

	fn codec(key: &str) -> SecretCodec {
		SecretCodec::new(KeyState::parse(Some(key)), false)
	}

	/// Values written by the TS `encryptSecret` with the keys above.
	#[test]
	fn decrypts_values_written_by_typescript() {
		let hex_codec = codec(HEX_KEY);
		assert_eq!(
			hex_codec
				.decrypt("enc:eb035116cef1dd9a0e09d57c:b9d50f31d0e06a5bc742690bc75711a1:502eaf2263471aa82f7b2faa33f43cea8d6ecf40860d222759")
				.unwrap(),
			"whsec_golden_secret_value"
		);
		assert_eq!(
			hex_codec
				.decrypt("enc:f75c7c3915306b91b6019f34:8847ada9f59bddd499d39dd4122798e8:99b564a9cf617baff4d7daa74efffbe7c974659cda")
				.unwrap(),
			"ünïcode 😀 secret"
		);
		assert_eq!(
			codec(RAW_KEY)
				.decrypt(
					"enc:26dc6e0d8d1998edc692773b:6b0611c119508607d39bd73e3a73738c:1c3b4726e1237cebfc09e0929b85"
				)
				.unwrap(),
			"raw-key-secret"
		);
		// Upper-case hex decodes too (Node accepts it).
		assert_eq!(
			hex_codec
				.decrypt("enc:EB035116CEF1DD9A0E09D57C:B9D50F31D0E06A5BC742690BC75711A1:502EAF2263471AA82F7B2FAA33F43CEA8D6ECF40860D222759")
				.unwrap(),
			"whsec_golden_secret_value"
		);
	}

	#[test]
	fn round_trips_with_a_fresh_iv() {
		let codec = codec(HEX_KEY);
		let a = codec.encrypt("whsec_x").unwrap();
		let b = codec.encrypt("whsec_x").unwrap();
		assert_ne!(a, b);
		assert!(a.starts_with("enc:"));
		assert_eq!(a.split(':').nth(1).unwrap().len(), 24);
		assert_eq!(a.split(':').nth(2).unwrap().len(), 32);
		assert_eq!(codec.decrypt(&a).unwrap(), "whsec_x");
		assert_eq!(codec.decrypt_strict(&b).unwrap(), "whsec_x");
	}

	#[test]
	fn fails_closed_without_a_valid_key() {
		let stored = codec(HEX_KEY).encrypt("whsec_x").unwrap();
		let missing = SecretCodec::new(KeyState::Missing, false);
		assert!(
			missing
				.encrypt("whsec_x")
				.unwrap_err()
				.0
				.contains("not set")
		);
		assert!(missing.decrypt(&stored).is_err());
		assert!(missing.assert_configured().is_err());
		let invalid = codec("too-short");
		assert_eq!(
			invalid.encrypt("whsec_x").unwrap_err().0,
			format!(
				"WEBHOOK_ENCRYPTION_KEY is 9 bytes; expected 32 bytes or 64 hex chars. {KEY_HELP}"
			)
		);
		assert!(invalid.assert_configured().is_err());
		// The plaintext opt-out covers a missing key, never an invalid one.
		let opted_out = SecretCodec::new(KeyState::Missing, true);
		assert_eq!(opted_out.encrypt("whsec_x").unwrap(), "whsec_x");
		assert!(opted_out.assert_configured().is_ok());
		assert!(opted_out.encrypt_strict("whsec_x").is_err());
		assert!(
			SecretCodec::new(KeyState::Invalid(3), true)
				.encrypt("whsec_x")
				.is_err()
		);
	}

	#[test]
	fn rejects_wrong_keys_tampering_and_bad_formats() {
		let codec = codec(HEX_KEY);
		let stored = codec.encrypt("whsec_x").unwrap();
		let wrong = super::tests::codec(&"f".repeat(64));
		assert!(
			wrong
				.decrypt(&stored)
				.unwrap_err()
				.0
				.starts_with("Failed to decrypt")
		);

		let parts: Vec<&str> = stored.split(':').collect();
		let mut flipped = parts[3].to_string();
		flipped.replace_range(0..1, if &flipped[0..1] == "0" { "1" } else { "0" });
		let tampered = format!("enc:{}:{}:{flipped}", parts[1], parts[2]);
		assert!(codec.decrypt(&tampered).is_err());

		let short_tag = format!("enc:{}:{}:{}", parts[1], &parts[2][..24], parts[3]);
		let short_iv = format!("enc:{}:{}:{}", &parts[1][..16], parts[2], parts[3]);
		for bad in [
			"enc:".to_string(),
			"enc:a:b".into(),
			"enc:::".into(),
			"enc:a:b:c:d".into(),
			short_tag,
			short_iv,
			format!("enc:{}:{}:", parts[1], parts[2]),
			format!("enc:{}:{}:zz", parts[1], parts[2]),
		] {
			assert_eq!(codec.decrypt(&bad).unwrap_err(), invalid_format(), "{bad}");
		}
	}

	#[test]
	fn legacy_plaintext_and_empty_values() {
		let codec = codec(HEX_KEY);
		assert_eq!(codec.decrypt("whsec_legacy").unwrap(), "whsec_legacy");
		// Even without a key: these rows predate encryption.
		assert_eq!(
			SecretCodec::new(KeyState::Missing, false)
				.decrypt("whsec_legacy")
				.unwrap(),
			"whsec_legacy"
		);
		assert!(codec.decrypt("").is_err());
		assert!(codec.encrypt("").is_err());
		assert!(codec.decrypt_strict("whsec_legacy").is_err());
		assert!(is_legacy_plaintext_secret("whsec_legacy"));
		assert!(!is_legacy_plaintext_secret("enc:a:b:c"));
		assert!(!is_legacy_plaintext_secret(""));
	}

	#[test]
	fn key_parsing() {
		assert!(matches!(KeyState::parse(Some(HEX_KEY)), KeyState::Ok(k) if k[1] == 1));
		assert!(matches!(
			KeyState::parse(Some(&HEX_KEY.to_uppercase())),
			KeyState::Ok(_)
		));
		assert!(matches!(KeyState::parse(Some(RAW_KEY)), KeyState::Ok(k) if k[0] == b'a'));
		assert_eq!(KeyState::parse(None), KeyState::Missing);
		assert_eq!(KeyState::parse(Some("")), KeyState::Missing);
		// 64 characters that are not hex: neither form.
		assert_eq!(
			KeyState::parse(Some(&"z".repeat(64))),
			KeyState::Invalid(64)
		);
		// Multi-byte UTF-8 counts bytes, as Buffer.from(key, "utf8") does.
		assert!(matches!(
			KeyState::parse(Some(&"é".repeat(16))),
			KeyState::Ok(_)
		));
		assert!(!format!("{:?}", KeyState::parse(Some(HEX_KEY))).contains("0001"));
	}
}
