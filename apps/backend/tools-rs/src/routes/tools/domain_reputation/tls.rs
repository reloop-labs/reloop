//! The web TLS probe (`checkSsl` in `domain-reputation.service.ts`): one
//! TLS handshake on port 443 of an address that came from public DNS, with
//! SNI and certificate verification for the domain (Mozilla roots, as Node
//! bundles), then the leaf certificate's expiry and issuer.
//!
//! The address is checked again here (`is_public_ip`) because this is a raw
//! connection: an internal address would let an anonymous caller probe our
//! network and read back internal certificate issuers. Nothing is sent after
//! the handshake. Connect and handshake share one 4 s deadline.

use std::{
	net::{IpAddr, SocketAddr},
	sync::{Arc, LazyLock},
	time::Duration,
};

use chrono::{DateTime, NaiveDate, Utc};
use reloop_dns::filter::is_public_ip;
use rustls::{ClientConfig, RootCertStore, pki_types::ServerName};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const DEADLINE: Duration = Duration::from_secs(4);
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SslInfo {
	pub valid: bool,
	pub days_remaining: Option<i64>,
	pub issuer: Option<String>,
}

// `ring` without the post-quantum key exchange is fine for a one-shot
// certificate probe that sends no data.
#[allow(deprecated)]
static CONNECTOR: LazyLock<Option<TlsConnector>> = LazyLock::new(|| {
	let mut roots = RootCertStore::empty();
	roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
	let config =
		ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
			.with_safe_default_protocol_versions()
			.ok()?
			.with_root_certificates(roots)
			.with_no_client_auth();
	Some(TlsConnector::from(Arc::new(config)))
});

/// `checkSsl(domain, ip)`.
pub async fn check_ssl(domain: &str, ip: Option<IpAddr>) -> SslInfo {
	let Some(ip) = ip.filter(|ip| is_public_ip(*ip)) else {
		return SslInfo::default();
	};
	match tokio::time::timeout(DEADLINE, leaf_certificate(domain, ip)).await {
		Ok(Some(der)) => from_certificate(&der, Utc::now()),
		_ => SslInfo::default(),
	}
}

/// The verified leaf certificate, or `None` on any failure (refused,
/// timeout, invalid chain or name).
async fn leaf_certificate(domain: &str, ip: IpAddr) -> Option<Vec<u8>> {
	let connector = CONNECTOR.as_ref()?;
	let name = ServerName::try_from(domain.to_string()).ok()?;
	let stream = TcpStream::connect(SocketAddr::new(ip, 443)).await.ok()?;
	let tls = connector.connect(name, stream).await.ok()?;
	let (_, session) = tls.get_ref();
	let leaf = session.peer_certificates()?.first()?.as_ref().to_vec();
	Some(leaf)
}

/// Expiry and issuer of a verified certificate: `valid` when it has more
/// than 0 whole days left.
pub fn from_certificate(der: &[u8], now: DateTime<Utc>) -> SslInfo {
	let Some(cert) = parse_certificate(der) else {
		return SslInfo::default();
	};
	let days = (cert.not_after.timestamp_millis() - now.timestamp_millis()).div_euclid(DAY_MS);
	SslInfo {
		valid: days > 0,
		days_remaining: Some(days),
		issuer: Some(
			cert.issuer_o
				.or(cert.issuer_cn)
				.filter(|s| !s.is_empty())
				.unwrap_or_else(|| "Unknown".into()),
		),
	}
}

struct Certificate {
	not_after: DateTime<Utc>,
	issuer_o: Option<String>,
	issuer_cn: Option<String>,
}

/// One DER TLV: `(tag, contents, rest)`.
fn tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
	let (&tag, rest) = input.split_first()?;
	let (&first, rest) = rest.split_first()?;
	let (len, rest) = if first < 0x80 {
		(usize::from(first), rest)
	} else {
		let count = usize::from(first & 0x7f);
		if count == 0 || count > 4 || rest.len() < count {
			return None;
		}
		let len = rest[..count]
			.iter()
			.fold(0usize, |acc, b| (acc << 8) | usize::from(*b));
		(len, &rest[count..])
	};
	if rest.len() < len {
		return None;
	}
	Some((tag, &rest[..len], &rest[len..]))
}

const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;
const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
const OID_O: &[u8] = &[0x55, 0x04, 0x0a];

/// `Certificate → tbsCertificate → issuer, validity`.
fn parse_certificate(der: &[u8]) -> Option<Certificate> {
	let (tag, cert, _) = tlv(der)?;
	if tag != SEQUENCE {
		return None;
	}
	let (tag, tbs, _) = tlv(cert)?;
	if tag != SEQUENCE {
		return None;
	}
	let mut rest = tbs;
	// Optional [0] version.
	let (tag, _, after) = tlv(rest)?;
	if tag == 0xa0 {
		rest = after;
	}
	let (_, _, rest) = tlv(rest)?; // serialNumber
	let (_, _, rest) = tlv(rest)?; // signature algorithm
	let (tag, issuer, rest) = tlv(rest)?;
	if tag != SEQUENCE {
		return None;
	}
	let (tag, validity, _) = tlv(rest)?;
	if tag != SEQUENCE {
		return None;
	}
	let (_, _, after_not_before) = tlv(validity)?;
	let (time_tag, not_after, _) = tlv(after_not_before)?;
	let not_after = parse_time(time_tag, not_after)?;

	let (mut issuer_o, mut issuer_cn) = (None, None);
	let mut rdns = issuer;
	while !rdns.is_empty() {
		let (tag, set, next) = tlv(rdns)?;
		rdns = next;
		if tag != SET {
			continue;
		}
		let mut attributes = set;
		while !attributes.is_empty() {
			let (_, attribute, next) = tlv(attributes)?;
			attributes = next;
			let (oid_tag, oid, value) = tlv(attribute)?;
			if oid_tag != 0x06 {
				continue;
			}
			let (string_tag, bytes, _) = tlv(value)?;
			let text = decode_string(string_tag, bytes);
			if oid == OID_O && issuer_o.is_none() {
				issuer_o = text;
			} else if oid == OID_CN && issuer_cn.is_none() {
				issuer_cn = text;
			}
		}
	}
	Some(Certificate {
		not_after,
		issuer_o,
		issuer_cn,
	})
}

fn decode_string(tag: u8, bytes: &[u8]) -> Option<String> {
	match tag {
		// UTF8String, PrintableString, IA5String, VisibleString.
		0x0c | 0x13 | 0x16 | 0x1a => Some(String::from_utf8_lossy(bytes).into_owned()),
		// T61String: Latin-1 in practice.
		0x14 => Some(bytes.iter().map(|b| char::from(*b)).collect()),
		// BMPString: UTF-16BE.
		0x1e => {
			let units: Vec<u16> = bytes
				.as_chunks::<2>()
				.0
				.iter()
				.map(|pair| u16::from_be_bytes(*pair))
				.collect();
			Some(String::from_utf16_lossy(&units))
		}
		_ => None,
	}
}

/// UTCTime (`YYMMDDHHMMSSZ`, 1950–2049) or GeneralizedTime
/// (`YYYYMMDDHHMMSSZ`).
fn parse_time(tag: u8, bytes: &[u8]) -> Option<DateTime<Utc>> {
	let text = std::str::from_utf8(bytes).ok()?;
	let text = text.strip_suffix('Z')?;
	let (year, rest) = match tag {
		0x17 => {
			let yy: i32 = text.get(..2)?.parse().ok()?;
			(if yy < 50 { 2000 + yy } else { 1900 + yy }, text.get(2..)?)
		}
		0x18 => (text.get(..4)?.parse().ok()?, text.get(4..)?),
		_ => return None,
	};
	let field = |range: std::ops::Range<usize>| rest.get(range)?.parse::<u32>().ok();
	let date = NaiveDate::from_ymd_opt(year, field(0..2)?, field(2..4)?)?;
	let time = date.and_hms_opt(field(4..6)?, field(6..8)?, field(8..10)?)?;
	Some(DateTime::from_naive_utc_and_offset(time, Utc))
}

#[cfg(test)]
mod tests {
	use super::*;

	fn der(tag: u8, contents: &[u8]) -> Vec<u8> {
		let mut out = vec![tag];
		if contents.len() < 0x80 {
			out.push(contents.len() as u8);
		} else {
			out.push(0x82);
			out.extend_from_slice(&(contents.len() as u16).to_be_bytes());
		}
		out.extend_from_slice(contents);
		out
	}

	fn attribute(oid: &[u8], tag: u8, value: &[u8]) -> Vec<u8> {
		let mut seq = der(0x06, oid);
		seq.extend(der(tag, value));
		der(SET, &der(SEQUENCE, &seq))
	}

	/// A certificate skeleton: version, serial, algorithm, issuer, validity.
	fn certificate(issuer: Vec<u8>, not_after: (u8, &[u8])) -> Vec<u8> {
		let mut tbs = der(0xa0, &der(0x02, &[2]));
		tbs.extend(der(0x02, &[1, 2, 3]));
		tbs.extend(der(SEQUENCE, &der(0x06, &[0x2a, 0x86, 0x48])));
		tbs.extend(der(SEQUENCE, &issuer));
		let mut validity = der(0x17, b"250101000000Z");
		validity.extend(der(not_after.0, not_after.1));
		tbs.extend(der(SEQUENCE, &validity));
		tbs.extend(der(SEQUENCE, &[]));
		der(SEQUENCE, &der(SEQUENCE, &tbs))
	}

	fn now() -> DateTime<Utc> {
		DateTime::parse_from_rfc3339("2026-12-11T00:00:00Z")
			.unwrap()
			.with_timezone(&Utc)
	}

	#[test]
	fn reads_expiry_and_issuer() {
		let mut issuer = attribute(&[0x55, 0x04, 0x06], 0x13, b"US");
		issuer.extend(attribute(OID_O, 0x13, b"Let's Encrypt"));
		issuer.extend(attribute(OID_CN, 0x13, b"R11"));
		let info = from_certificate(&certificate(issuer, (0x17, b"270110120000Z")), now());
		assert_eq!(
			info,
			SslInfo {
				valid: true,
				days_remaining: Some(30),
				issuer: Some("Let's Encrypt".into())
			}
		);

		let issuer = attribute(OID_CN, 0x0c, "Ünïcode CA".as_bytes());
		let info = from_certificate(&certificate(issuer, (0x18, b"20261211120000Z")), now());
		assert_eq!(info.days_remaining, Some(0));
		assert!(!info.valid);
		assert_eq!(info.issuer.as_deref(), Some("Ünïcode CA"));

		let info = from_certificate(&certificate(Vec::new(), (0x17, b"261201000000Z")), now());
		assert_eq!(
			(info.valid, info.days_remaining, info.issuer.as_deref()),
			(false, Some(-10), Some("Unknown"))
		);
	}

	#[test]
	fn garbage_is_not_a_certificate() {
		assert_eq!(from_certificate(&[], now()), SslInfo::default());
		assert_eq!(
			from_certificate(&[0x30, 0x84, 0xff, 0xff, 0xff, 0xff], now()),
			SslInfo::default()
		);
		assert_eq!(
			from_certificate(&[0x30, 0x03, 0x30, 0x01], now()),
			SslInfo::default()
		);
	}

	#[tokio::test]
	async fn never_connects_to_private_addresses() {
		for ip in [
			"127.0.0.1",
			"10.0.0.1",
			"169.254.169.254",
			"::1",
			"64:ff9b::a00:1",
		] {
			let started = std::time::Instant::now();
			let info = check_ssl("example.com", Some(ip.parse().unwrap())).await;
			assert_eq!(info, SslInfo::default(), "{ip}");
			assert!(
				started.elapsed() < Duration::from_millis(50),
				"{ip} was dialled"
			);
		}
		assert_eq!(check_ssl("example.com", None).await, SslInfo::default());
	}
}
