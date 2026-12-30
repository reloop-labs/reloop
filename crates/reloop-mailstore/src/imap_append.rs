//! Minimal IMAP client for one job (`imap-append.ts`): APPEND a message to a
//! mailbox folder on Dovecot's internal listener (port 1430, TLS, never
//! published). The doveadm HTTP API cannot take messages over 32 KiB, so
//! saves go through IMAP.

use std::{
	sync::{Arc, LazyLock},
	time::Duration,
};

use regex::Regex;
use rustls::{
	ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme,
	client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
	pki_types::{CertificateDer, ServerName, UnixTime},
};
use tokio::{
	io::{AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader},
	net::TcpStream,
};
use tokio_rustls::TlsConnector;

#[derive(Debug, Clone)]
pub struct ImapAppendConfig {
	pub host: String,
	pub port: u16,
	/// Name the TLS certificate is checked against (the public IMAP host).
	pub servername: String,
	/// Accept any certificate. Local development only (self-signed).
	pub insecure_tls: bool,
	/// Default 30 s.
	pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ImapAppendError(pub String);

fn err(message: impl Into<String>) -> ImapAppendError {
	ImapAppendError(message.into())
}

static FLAG_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\\?[A-Za-z0-9$_]+$").unwrap());
static NEWLINE_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\r?\n").unwrap());

/// `quote`: an IMAP quoted string; CR, LF and NUL are refused.
pub fn quote(value: &str) -> Result<String, ImapAppendError> {
	if value.contains(['\r', '\n', '\0']) {
		return Err(err("invalid IMAP string"));
	}
	let mut out = String::with_capacity(value.len() + 2);
	out.push('"');
	for c in value.chars() {
		if c == '\\' || c == '"' {
			out.push('\\');
		}
		out.push(c);
	}
	out.push('"');
	Ok(out)
}

/// Flags that are safe to send (`/^\\?[A-Za-z0-9$_]+$/`), space-separated.
pub fn flag_list(flags: &[String]) -> String {
	flags
		.iter()
		.filter(|f| FLAG_RE.is_match(f))
		.map(String::as_str)
		.collect::<Vec<_>>()
		.join(" ")
}

/// CRLF line endings, as IMAP requires.
pub fn crlf(source: &str) -> String {
	NEWLINE_RE.replace_all(source, "\r\n").into_owned()
}

/// The JS `slice(0, n)` of a line, on a char boundary.
fn head(line: &str, n: usize) -> &str {
	match line.char_indices().nth(n) {
		Some((i, _)) => &line[..i],
		None => line,
	}
}

#[derive(Debug)]
struct AcceptAnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl ServerCertVerifier for AcceptAnyCertificate {
	fn verify_server_cert(
		&self,
		_: &CertificateDer<'_>,
		_: &[CertificateDer<'_>],
		_: &ServerName<'_>,
		_: &[u8],
		_: UnixTime,
	) -> Result<ServerCertVerified, rustls::Error> {
		Ok(ServerCertVerified::assertion())
	}

	fn verify_tls12_signature(
		&self,
		message: &[u8],
		cert: &CertificateDer<'_>,
		dss: &DigitallySignedStruct,
	) -> Result<HandshakeSignatureValid, rustls::Error> {
		rustls::crypto::verify_tls12_signature(
			message,
			cert,
			dss,
			&self.0.signature_verification_algorithms,
		)
	}

	fn verify_tls13_signature(
		&self,
		message: &[u8],
		cert: &CertificateDer<'_>,
		dss: &DigitallySignedStruct,
	) -> Result<HandshakeSignatureValid, rustls::Error> {
		rustls::crypto::verify_tls13_signature(
			message,
			cert,
			dss,
			&self.0.signature_verification_algorithms,
		)
	}

	fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
		self.0.signature_verification_algorithms.supported_schemes()
	}
}

#[allow(deprecated)]
fn connector(insecure: bool) -> Result<TlsConnector, ImapAppendError> {
	let provider = Arc::new(rustls::crypto::ring::default_provider());
	let builder = ClientConfig::builder_with_provider(provider.clone())
		.with_safe_default_protocol_versions()
		.map_err(|e| err(format!("IMAP connection failed: {e}")))?;
	let config = if insecure {
		builder
			.dangerous()
			.with_custom_certificate_verifier(Arc::new(AcceptAnyCertificate(provider)))
			.with_no_client_auth()
	} else {
		let mut roots = RootCertStore::empty();
		roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
		// Self-hosted deployments may use a persistent, installation-local
		// CA when the reverse proxy has no public certificate yet. Keep
		// normal chain and hostname verification enabled. Read the root on
		// every new connection so certificate renewal requires no restart.
		if let Some(path) = std::env::var_os("MAILSTORE_IMAP_CA_FILE") {
			match std::fs::read(path) {
				Ok(der) => roots.add(CertificateDer::from(der)).map_err(|e| {
					err(format!("Invalid mail-store CA certificate: {e}"))
				})?,
				// A public certificate can be installed before the local CA
				// is ever needed; public roots are sufficient in that case.
				Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
				Err(e) => return Err(err(format!("Could not read mail-store CA: {e}"))),
			}
		}
		builder.with_root_certificates(roots).with_no_client_auth()
	};
	Ok(TlsConnector::from(Arc::new(config)))
}

/// `imapAppend`: appends `source` to `folder` of `user`'s mailbox with
/// `flags` set, logging in with the doveadm API key as the master password.
pub async fn imap_append(
	config: &ImapAppendConfig,
	key: &str,
	user: &str,
	folder: &str,
	source: &str,
	flags: &[String],
) -> Result<(), ImapAppendError> {
	let timeout = config.timeout.unwrap_or(Duration::from_secs(30));
	match tokio::time::timeout(timeout, append(config, key, user, folder, source, flags)).await {
		Ok(result) => result,
		Err(_) => Err(err("IMAP append timed out")),
	}
}

async fn append(
	config: &ImapAppendConfig,
	key: &str,
	user: &str,
	folder: &str,
	source: &str,
	flags: &[String],
) -> Result<(), ImapAppendError> {
	// Validate before connecting, as nothing could be sent anyway.
	let login = format!("a1 LOGIN {} {}\r\n", quote(user)?, quote(key)?);
	let mailbox = quote(folder)?;

	let tcp = TcpStream::connect((config.host.as_str(), config.port))
		.await
		.map_err(|e| err(format!("IMAP connection failed: {e}")))?;
	let name = ServerName::try_from(config.servername.clone())
		.map_err(|e| err(format!("IMAP connection failed: {e}")))?;
	let tls = connector(config.insecure_tls)?
		.connect(name, tcp)
		.await
		.map_err(|e| err(format!("IMAP connection failed: {e}")))?;
	let (read, mut write) = tokio::io::split(tls);
	let mut lines = Lines(BufReader::new(read));

	let greeting = lines.next().await?;
	if !greeting.starts_with("* OK") {
		return Err(err(format!(
			"unexpected IMAP greeting: {}",
			head(&greeting, 80)
		)));
	}
	send(&mut write, login.as_bytes()).await?;
	lines.tagged("a1").await?;

	// The literal length is in bytes.
	let body = crlf(source);
	let command = format!(
		"a2 APPEND {mailbox} ({}) {{{}}}\r\n",
		flag_list(flags),
		body.len()
	);
	send(&mut write, command.as_bytes()).await?;
	loop {
		let line = lines.next().await?;
		if line.starts_with('+') {
			break;
		}
		if let Some(rest) = line.strip_prefix("a2 ") {
			return Err(err(format!("IMAP {}", head(rest, 197))));
		}
	}
	send(&mut write, body.as_bytes()).await?;
	send(&mut write, b"\r\n").await?;
	lines.tagged("a2").await?;
	send(&mut write, b"a3 LOGOUT\r\n").await?;
	let _ = write.shutdown().await;
	Ok(())
}

async fn send<W: AsyncWrite + Unpin>(write: &mut W, bytes: &[u8]) -> Result<(), ImapAppendError> {
	write
		.write_all(bytes)
		.await
		.map_err(|e| err(format!("IMAP connection failed: {e}")))
}

struct Lines<R>(BufReader<R>);

impl<R: tokio::io::AsyncRead + Unpin> Lines<R> {
	/// One CRLF-terminated line, without the terminator.
	async fn next(&mut self) -> Result<String, ImapAppendError> {
		let mut buf = Vec::new();
		let n = self
			.0
			.read_until(b'\n', &mut buf)
			.await
			.map_err(|e| err(format!("IMAP connection failed: {e}")))?;
		if n == 0 {
			return Err(err("IMAP connection closed"));
		}
		if buf.ends_with(b"\r\n") {
			buf.truncate(buf.len() - 2);
		} else if buf.ends_with(b"\n") {
			// A bare LF is part of the line in TS (it splits on CRLF only);
			// keep reading until the CRLF.
			loop {
				let more = self
					.0
					.read_until(b'\n', &mut buf)
					.await
					.map_err(|e| err(format!("IMAP connection failed: {e}")))?;
				if more == 0 {
					return Err(err("IMAP connection closed"));
				}
				if buf.ends_with(b"\r\n") {
					buf.truncate(buf.len() - 2);
					break;
				}
			}
		}
		Ok(String::from_utf8_lossy(&buf).into_owned())
	}

	/// Waits for the tagged reply to `tag`, skipping untagged lines.
	async fn tagged(&mut self, tag: &str) -> Result<(), ImapAppendError> {
		let prefix = format!("{tag} ");
		loop {
			let line = self.next().await?;
			let Some(rest) = line.strip_prefix(&prefix) else {
				continue;
			};
			if rest.starts_with("OK") {
				return Ok(());
			}
			// TS: line.slice(tag.length + 1, 200)
			let n = 200usize.saturating_sub(prefix.chars().count());
			return Err(err(format!("IMAP {}", head(rest, n))));
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn quotes_like_typescript() {
		assert_eq!(quote(r#"a"b\c"#).unwrap(), r#""a\"b\\c""#);
		assert_eq!(quote("user@example.com").unwrap(), "\"user@example.com\"");
		assert!(quote("a\r\nb").is_err());
		assert!(quote("a\0").is_err());
	}

	#[test]
	fn only_safe_flags_are_sent() {
		let flags = [
			"\\Seen".to_string(),
			"$Label_x1".into(),
			"bad flag".into(),
			"\\\\Double".into(),
			"(evil)".into(),
		];
		assert_eq!(flag_list(&flags), "\\Seen $Label_x1");
		assert_eq!(flag_list(&[]), "");
	}

	#[test]
	fn line_endings_become_crlf() {
		assert_eq!(crlf("a\nb\r\nc\rd"), "a\r\nb\r\nc\rd");
	}

	#[tokio::test]
	async fn reads_crlf_lines_and_tagged_replies() {
		let input: &[u8] =
			b"* OK ready\r\n* 1 EXISTS\r\na1 OK done\r\na2 NO [TRYCREATE] no such folder\r\n";
		let mut lines = Lines(BufReader::new(input));
		assert_eq!(lines.next().await.unwrap(), "* OK ready");
		lines.tagged("a1").await.unwrap();
		assert_eq!(
			lines.tagged("a2").await.unwrap_err(),
			err("IMAP NO [TRYCREATE] no such folder")
		);
		assert_eq!(
			lines.next().await.unwrap_err(),
			err("IMAP connection closed")
		);
	}
}
