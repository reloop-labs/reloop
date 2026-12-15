//! The nodemailer transport of `lib/smtp-provider.ts` on `lettre` (group
//! `smtp_providers`): `testSmtpConnection`, `sendSmtpTestEmail`. Connect to
//! the vetted (pinned) IP, keep the host name for SNI and certificate checks.
//!
//! nodemailer options and their `lettre` counterparts:
//!
//! | nodemailer | lettre |
//! | --- | --- |
//! | `host: target.pinnedIp` | connect to the pinned IP (no second lookup) |
//! | `secure: false`, `requireTLS` (starttls) | `Tls::Required` (STARTTLS) |
//! | `ignoreTLS` (none) | `Tls::None` |
//! | `tls.servername: host` | `TlsParameters::new(host)` |
//! | `auth` when username and password, used only if the server advertises `AUTH` | `credentials`, same rule |
//! | `connectionTimeout`/`greetingTimeout` 10 s, `socketTimeout` 15 s | `timeout` 15 s (one deadline per step) |
//! | `transporter.verify()` | connect, STARTTLS, AUTH, `NOOP`, `QUIT` |

use std::{fmt, net::IpAddr, time::Duration};

use lettre::{
	Message,
	message::{Mailbox, MultiPart},
	transport::smtp::{
		Error as SmtpError,
		authentication::{Credentials, DEFAULT_MECHANISMS, Mechanism},
		client::{AsyncSmtpConnection, Tls, TlsParameters},
		extension::{ClientId, ServerInfo},
	},
};
use reloop_service::ApiResult;

use super::{models::SmtpSecurity, provider::resolve_smtp_host};
use crate::config::Config;

/// nodemailer's `socketTimeout`; lettre has one timeout for every step.
const SMTP_TIMEOUT: Duration = Duration::from_secs(15);

/// `SmtpConnectionConfig`.
#[derive(Debug, Clone)]
pub struct SmtpConnectionConfig {
	pub host: String,
	pub port: i32,
	pub security: SmtpSecurity,
	pub username: Option<String>,
	pub password: Option<String>,
}

/// `requireTLS` / `ignoreTLS` with `tls.servername: host`: certificates
/// are checked against the host name, not the pinned IP.
pub fn tls_for(config: &SmtpConnectionConfig, accept_invalid_certs: bool) -> Result<Tls, String> {
	Ok(match config.security {
		SmtpSecurity::Starttls => Tls::Required(
			TlsParameters::builder(config.host.clone())
				.dangerous_accept_invalid_certs(accept_invalid_certs)
				.build()
				.map_err(|e| e.to_string())?,
		),
		SmtpSecurity::Plain => Tls::None,
	})
}

/// The transport `createRelayTransport` built: the vetted address, TLS mode
/// and credentials.
pub struct RelayTransport {
	pub server: IpAddr,
	pub port: u16,
	pub tls: Tls,
	credentials: Option<Credentials>,
}

impl fmt::Debug for RelayTransport {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.debug_struct("RelayTransport")
			.field("server", &self.server.to_string())
			.field("port", &self.port)
			.field("tls", &self.tls)
			.field("credentials", &self.credentials.is_some())
			.finish()
	}
}

/// nodemailer's `allowsAuth`: the server advertised `AUTH` (with a
/// mechanism lettre speaks). Without it nodemailer skipped the login and
/// went on unauthenticated.
fn allows_auth(info: &ServerInfo) -> bool {
	[Mechanism::Plain, Mechanism::Login, Mechanism::Xoauth2]
		.into_iter()
		.any(|mechanism| info.supports_auth_mechanism(mechanism))
}

impl RelayTransport {
	/// Connect, EHLO, STARTTLS when required, and log in when the server
	/// offers it.
	async fn open(&self) -> Result<AsyncSmtpConnection, SmtpError> {
		let hello = ClientId::default();
		let mut conn = AsyncSmtpConnection::connect_tokio1(
			(self.server, self.port),
			Some(SMTP_TIMEOUT),
			&hello,
			None,
			None,
		)
		.await?;
		if let Tls::Required(parameters) = &self.tls {
			conn.starttls(parameters.clone(), &hello).await?;
		}
		if let Some(credentials) = &self.credentials
			&& allows_auth(conn.server_info())
			&& let Err(error) = conn.auth(DEFAULT_MECHANISMS, credentials).await
		{
			conn.abort().await;
			return Err(error);
		}
		Ok(conn)
	}

	/// `transporter.verify()`: `true` when the session is usable.
	async fn verify(&self) -> Result<bool, SmtpError> {
		let mut conn = self.open().await?;
		let connected = conn.test_connected().await;
		let _ = conn.quit().await;
		Ok(connected)
	}

	/// `transporter.sendMail(message)`.
	async fn send(&self, message: &Message) -> Result<(), SmtpError> {
		let mut conn = self.open().await?;
		let result = conn.send(message.envelope(), &message.formatted()).await;
		let _ = conn.quit().await;
		result.map(|_| ())
	}
}

/// The transport `createRelayTransport` built, over an already vetted
/// address. TLS certificates are checked against `config.host`; only an
/// explicit `NODE_ENV=development` skips the check (RUST.md).
pub fn build_transport(
	pinned_ip: IpAddr,
	config: &SmtpConnectionConfig,
	accept_invalid_certs: bool,
) -> Result<RelayTransport, String> {
	let tls = tls_for(config, accept_invalid_certs)?;
	let port = u16::try_from(config.port).map_err(|_| format!("Invalid port {}", config.port))?;
	let credentials = match (
		config.username.as_deref().filter(|u| !u.is_empty()),
		config.password.as_deref().filter(|p| !p.is_empty()),
	) {
		(Some(user), Some(pass)) => Some(Credentials::new(user.to_string(), pass.to_string())),
		_ => None,
	};
	Ok(RelayTransport {
		server: pinned_ip,
		port,
		tls,
		credentials,
	})
}

/// `createRelayTransport`: vet the host (errors are the API's
/// `hostBlocked` / `hostUnresolvable`), then build the transport. A build
/// failure is the test's error message, as a nodemailer failure would be.
async fn create_relay_transport(
	app: &Config,
	config: &SmtpConnectionConfig,
) -> ApiResult<Result<RelayTransport, String>> {
	let target = resolve_smtp_host(app, &config.host).await?;
	Ok(build_transport(
		target.pinned_ip,
		config,
		app.node_env == "development",
	))
}

/// `testSmtpConnection`: connect, negotiate TLS and authenticate. `None` on
/// success, else the error message.
pub async fn test_smtp_connection(
	app: &Config,
	config: &SmtpConnectionConfig,
) -> ApiResult<Option<String>> {
	let transport = match create_relay_transport(app, config).await? {
		Ok(transport) => transport,
		Err(error) => return Ok(Some(error)),
	};
	Ok(match transport.verify().await {
		Ok(true) => None,
		Ok(false) => Some("Connection closed unexpectedly".to_string()),
		Err(error) => Some(error.to_string()),
	})
}

/// `"Your SMTP server works"` message parts: `(subject, text, html)`.
pub fn test_email_content(config: &SmtpConnectionConfig) -> (&'static str, String, String) {
	let (host, port) = (&config.host, config.port);
	(
		"Your SMTP server is connected to Reloop",
		format!(
			"This is a test email sent through {host}:{port}.\n\nIf you're reading this, your SMTP server works. Mail you send from Reloop will now go through it, with templates, tracking, logs and webhooks still in Reloop."
		),
		format!(
			"<div style=\"font-family:-apple-system,Segoe UI,Roboto,sans-serif;font-size:14px;line-height:1.6;color:#0e121b\"><p style=\"font-size:16px;font-weight:600;margin:0 0 12px\">Your SMTP server works 🎉</p><p style=\"margin:0 0 12px\">This test email was sent through <b>{host}:{port}</b>.</p><p style=\"margin:0;color:#525866\">Mail you send from Reloop will now go through it, with templates, tracking, logs and webhooks still in Reloop.</p></div>"
		),
	)
}

/// The test message: From `"Reloop" <from>`, To `to`, text and HTML.
pub fn build_test_message(
	config: &SmtpConnectionConfig,
	from: &str,
	to: &str,
) -> Result<Message, String> {
	let from = Mailbox::new(
		Some("Reloop".to_string()),
		from.parse()
			.map_err(|e| format!("Invalid From address: {e}"))?,
	);
	let to: Mailbox = to.parse().map_err(|e| format!("Invalid To address: {e}"))?;
	let (subject, text, html) = test_email_content(config);
	Message::builder()
		.from(from)
		.to(to)
		.subject(subject)
		.multipart(MultiPart::alternative_plain_html(text, html))
		.map_err(|e| e.to_string())
}

/// `sendSmtpTestEmail`: send a real message through the relay so the user
/// can see it land. Proves more than `verify()`: the server must also
/// accept this From address. `None` on success, else the server's error.
pub async fn send_smtp_test_email(
	app: &Config,
	config: &SmtpConnectionConfig,
	from: &str,
	to: &str,
) -> ApiResult<Option<String>> {
	let transport = match create_relay_transport(app, config).await? {
		Ok(transport) => transport,
		Err(error) => return Ok(Some(error)),
	};
	let message = match build_test_message(config, from, to) {
		Ok(message) => message,
		Err(error) => return Ok(Some(error)),
	};
	Ok(match transport.send(&message).await {
		Ok(()) => None,
		Err(error) => Some(error.to_string()),
	})
}

#[cfg(test)]
mod tests {
	use super::*;

	const PUBLIC_IP: &str = "93.184.216.34";

	fn config() -> SmtpConnectionConfig {
		SmtpConnectionConfig {
			host: "smtp.rebind.example".into(),
			port: 587,
			security: SmtpSecurity::Starttls,
			username: Some("user".into()),
			password: Some("pw".into()),
		}
	}

	/// `smtp-provider-rebinding.test.ts`: the client connects to the vetted
	/// IP and keeps the name for TLS SNI / certificate checks, so a second
	/// DNS answer is never used.
	#[tokio::test]
	async fn connects_to_the_vetted_ip_with_the_name_for_tls() {
		let transport = build_transport(PUBLIC_IP.parse().unwrap(), &config(), false).unwrap();
		let debug = format!("{transport:?}");
		assert!(
			debug.contains(&format!("server: \"{PUBLIC_IP}\"")),
			"{debug}"
		);
		assert!(debug.contains("tls: Required"), "{debug}");
		assert!(!debug.contains("pw"), "{debug}");
		match tls_for(&config(), false).unwrap() {
			Tls::Required(params) => assert_eq!(params.domain(), "smtp.rebind.example"),
			_ => panic!("STARTTLS must be required"),
		}
	}

	/// A host whose answer is loopback is refused before any transport is
	/// built.
	#[tokio::test]
	async fn refuses_loopback_targets() {
		let app = Config::for_tests();
		let mut config = config();
		config.host = "127.0.0.1".into();
		let error = test_smtp_connection(&app, &config).await.unwrap_err();
		assert_eq!(error.body.message, "SMTP host not allowed");
	}

	#[tokio::test]
	async fn plaintext_relays_skip_tls() {
		let mut config = config();
		config.security = SmtpSecurity::Plain;
		let transport = build_transport(PUBLIC_IP.parse().unwrap(), &config, false).unwrap();
		assert!(format!("{transport:?}").contains("tls: None"));
	}

	/// A one-connection SMTP server on loopback: advertises `AUTH PLAIN`
	/// when `auth`, accepts everything, and reports whether AUTH was sent.
	async fn fake_server(auth: bool) -> (u16, tokio::task::JoinHandle<bool>) {
		use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let port = listener.local_addr().unwrap().port();
		let task = tokio::spawn(async move {
			let (socket, _) = listener.accept().await.unwrap();
			let (read, mut write) = socket.into_split();
			let mut lines = BufReader::new(read).lines();
			write.write_all(b"220 fake ESMTP\r\n").await.unwrap();
			let mut saw_auth = false;
			while let Ok(Some(line)) = lines.next_line().await {
				let reply: &[u8] =
					match line.split(' ').next().unwrap_or("").to_uppercase().as_str() {
						"EHLO" if auth => b"250-fake\r\n250 AUTH PLAIN LOGIN\r\n",
						"EHLO" => b"250-fake\r\n250 8BITMIME\r\n",
						"AUTH" => {
							saw_auth = true;
							b"235 ok\r\n"
						}
						"QUIT" => {
							write.write_all(b"221 bye\r\n").await.unwrap();
							break;
						}
						_ => b"250 ok\r\n",
					};
				write.write_all(reply).await.unwrap();
			}
			saw_auth
		});
		(port, task)
	}

	/// nodemailer logs in only when the server advertises `AUTH`;
	/// otherwise it goes on without logging in.
	#[tokio::test]
	async fn logs_in_only_when_the_server_offers_auth() {
		let mut config = config();
		config.security = SmtpSecurity::Plain;
		for auth in [false, true] {
			let (port, server) = fake_server(auth).await;
			config.port = i32::from(port);
			let transport = build_transport("127.0.0.1".parse().unwrap(), &config, false).unwrap();
			assert!(transport.verify().await.unwrap(), "auth={auth}");
			assert_eq!(server.await.unwrap(), auth);
		}
	}

	#[test]
	fn test_message_matches_the_typescript_one() {
		let message = build_test_message(&config(), "hello@example.com", "to@example.org").unwrap();
		let raw = String::from_utf8(message.formatted()).unwrap();
		assert!(raw.contains("From: Reloop <hello@example.com>"), "{raw}");
		assert!(raw.contains("To: to@example.org"), "{raw}");
		assert!(raw.contains("Subject: Your SMTP server is connected to Reloop"));
		assert!(raw.contains("multipart/alternative"));
		let (_, text, html) = test_email_content(&config());
		assert!(text.starts_with("This is a test email sent through smtp.rebind.example:587.\n\n"));
		assert!(html.contains("<b>smtp.rebind.example:587</b>"));
		assert!(build_test_message(&config(), "not an address", "to@example.org").is_err());
	}
}
