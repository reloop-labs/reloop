//! A port of `src/utils/dkim-key-generator.ts`: an RSA key pair
//! (`KEY_LENGTH` bits) as PEM, the public key SPKI (`BEGIN PUBLIC KEY`) and
//! the private key PKCS#8 (`BEGIN PRIVATE KEY`), with `\n` line endings,
//! exactly as Node's `generateKeyPair("rsa", { spki/pkcs8 pem })` writes
//! them. KumoMTA signs with the stored private key.

use anyhow::Context;
use rsa::{
	RsaPrivateKey,
	pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding},
};

use crate::config::constants::KEY_LENGTH;

/// `DNSTypes.DKIMKeyPair`.
#[derive(Debug, Clone)]
pub struct DkimKeyPair {
	pub public_key: String,
	pub private_key: String,
}

/// Generates with `bits`; blocking (key generation takes a while), so call
/// [`generate_dkim_key_pair`] from async code.
pub fn generate_key_pair_blocking(bits: usize) -> anyhow::Result<DkimKeyPair> {
	let mut rng = rsa::rand_core::OsRng;
	let private = RsaPrivateKey::new(&mut rng, bits).context("generate RSA key")?;
	let public_key = private
		.to_public_key()
		.to_public_key_pem(LineEnding::LF)
		.context("encode public key")?;
	let private_key = private
		.to_pkcs8_pem(LineEnding::LF)
		.context("encode private key")?
		.to_string();
	Ok(DkimKeyPair {
		public_key,
		private_key,
	})
}

/// `generateDKIMKeyPair`: a [`KEY_LENGTH`]-bit pair, generated off the
/// async runtime.
pub async fn generate_dkim_key_pair() -> anyhow::Result<DkimKeyPair> {
	tokio::task::spawn_blocking(|| generate_key_pair_blocking(KEY_LENGTH))
		.await
		.context("DKIM key generation task")?
		.map_err(|error| anyhow::anyhow!("Failed to generate DKIM key pair: {error:#}"))
}

/// The public key's base64 body: PEM armor and all white space removed
/// (the DKIM `p=` value).
pub fn clean_public_key(pem: &str) -> String {
	pem.replace("-----BEGIN PUBLIC KEY-----", "")
		.replace("-----END PUBLIC KEY-----", "")
		.chars()
		.filter(|c| !c.is_whitespace())
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn pem_shapes_match_node() {
		// A small key keeps the test fast; the encoding is what matters.
		let pair = generate_key_pair_blocking(1024).unwrap();
		assert!(pair.public_key.starts_with("-----BEGIN PUBLIC KEY-----\n"));
		assert!(pair.public_key.ends_with("-----END PUBLIC KEY-----\n"));
		assert!(
			pair.private_key
				.starts_with("-----BEGIN PRIVATE KEY-----\n")
		);
		assert!(pair.private_key.ends_with("-----END PRIVATE KEY-----\n"));
		let body = clean_public_key(&pair.public_key);
		assert!(!body.contains('-') && !body.contains('\n'));
		assert!(body.starts_with("MIG"));
	}
}
