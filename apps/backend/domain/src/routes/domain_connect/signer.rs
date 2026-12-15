//! A port of `utils/domain-connect-signer.ts` (group `verify`): RSA-SHA256
//! over the query string with `DOMAIN_CONNECT_SIGNING_PRIVATE_KEY` (the `rsa`
//! crate with its `sha2` feature).
//!
//! The corresponding public key must be published as a TXT record at
//! `{keyId}.{syncPubKeyDomain}` (e.g. `_dc.reloop.sh`).
//!
//! Spec: the signature is standard Base64 (not base64url); the apply URL
//! builder URL-encodes it when appending `sig=`. Sign over the URL-encoded
//! query string excluding `sig` and `key`.

use anyhow::Context;
use base64::{Engine, engine::general_purpose::STANDARD};
use rsa::{
	RsaPrivateKey,
	pkcs1::DecodeRsaPrivateKey,
	pkcs1v15::SigningKey,
	pkcs8::DecodePrivateKey,
	signature::{SignatureEncoding, Signer},
};
use sha2::Sha256;

/// The RSA private key in a PEM, PKCS#8 (`BEGIN PRIVATE KEY`) or PKCS#1
/// (`BEGIN RSA PRIVATE KEY`), as Node's `createSign().sign(pem)` accepts.
fn private_key(pem: &str) -> anyhow::Result<RsaPrivateKey> {
	RsaPrivateKey::from_pkcs8_pem(pem)
		.or_else(|_| RsaPrivateKey::from_pkcs1_pem(pem))
		.context("Domain Connect signing key is not a valid RSA private key PEM")
}

/// `signDomainConnectRequest(queryString, privateKeyPem)`: the query string
/// (without a leading `?`) signed with RSA-SHA256 (PKCS#1 v1.5), as standard
/// Base64. Fails when the PEM is not an RSA private key (Node throws).
pub fn sign_domain_connect_request(
	query_string: &str,
	private_key_pem: &str,
) -> anyhow::Result<String> {
	let key = private_key(private_key_pem)?;
	let signing_key = SigningKey::<Sha256>::new(key);
	let signature = signing_key.sign(query_string.as_bytes());
	Ok(STANDARD.encode(signature.to_bytes()))
}

/// `test/domain-connect-signer.test.ts`.
#[cfg(test)]
mod tests {
	use rsa::{
		pkcs1::EncodeRsaPrivateKey,
		pkcs1v15::{Signature, VerifyingKey},
		pkcs8::{EncodePrivateKey, LineEnding},
		signature::Verifier,
	};

	use super::*;

	#[test]
	fn signs_query_strings_with_rsa_sha256_as_base64() {
		// 1. An ephemeral RSA key pair.
		let mut rng = rsa::rand_core::OsRng;
		let private = RsaPrivateKey::new(&mut rng, 2048).unwrap();
		let private_pem = private.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();
		let public = private.to_public_key();

		let query_string =
			"domain=example.com&host=send&domainKey=MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEA";

		// 2. Sign the query string.
		let signature_base64 = sign_domain_connect_request(query_string, &private_pem).unwrap();

		// Domain Connect uses standard base64 (URL-encoded in the apply URL).
		assert!(
			!signature_base64.is_empty()
				&& signature_base64
					.chars()
					.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
		);

		// 3. Verify it with the public key.
		let bytes = STANDARD.decode(&signature_base64).unwrap();
		let signature = Signature::try_from(bytes.as_slice()).unwrap();
		let verifying_key = VerifyingKey::<Sha256>::new(public);
		assert!(
			verifying_key
				.verify(query_string.as_bytes(), &signature)
				.is_ok()
		);

		// A PKCS#1 PEM (`BEGIN RSA PRIVATE KEY`) signs identically
		// (PKCS#1 v1.5 is deterministic).
		let pkcs1 = private.to_pkcs1_pem(LineEnding::LF).unwrap().to_string();
		assert_eq!(
			sign_domain_connect_request(query_string, &pkcs1).unwrap(),
			signature_base64
		);
	}

	#[test]
	fn a_bad_key_is_an_error() {
		assert!(sign_domain_connect_request("a=b", "not a pem").is_err());
	}
}
