//! Platform ("system") mail: OTPs, invites, security and billing notices
//! sent from `*@RELOOP_SENDER_DOMAIN`. Port of the email service's
//! `utils/{email,email-transport,address,sender-domain,tls}.ts`.
//!
//! One transport is resolved at boot, in this order:
//!
//! 1. `RELOOP_API_KEY`: `POST {BASE_URL}/api/mail/v1/send` (the public mail
//!    API, as the `reloop-email` SDK did), with a per-attempt timeout, an
//!    `Idempotency-Key` and backoff on 429 / 5xx / network errors.
//! 2. `SMTP_HOST`: an SMTP relay through `lettre`, pooled. `SMTP_SECURE`
//!    uses implicit TLS; otherwise STARTTLS is *required* whenever
//!    credentials are configured, so AUTH is never sent in the clear.
//! 3. Mailpit, outside `NODE_ENV=production` only.
//!
//! Every header value built from user-chosen text (org names, inviter
//! names, key names) goes through [`format_from`] / [`sanitize_subject`]:
//! control characters (CR/LF, NUL, U+2028/9) can neither inject headers nor
//! change the address the `From` parses to. Non-ASCII names are RFC 2047
//! encoded on the wire: by `lettre` on the SMTP path and by the mail API's
//! MIME composer on the API path.
//!
//! TLS certificates are always verified, except with the development-only
//! escape hatch [`allow_insecure_tls`] (an explicit flag *and* an explicit
//! `NODE_ENV` of `development` or `test`).

use std::{fmt, time::Duration};

use anyhow::{Context, anyhow, bail};
use futures_util::future::BoxFuture;
use lettre::{
	AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
	message::{Mailbox, MultiPart},
	transport::smtp::{
		PoolConfig,
		authentication::Credentials,
		client::{Tls, TlsParameters},
	},
};
use serde::Deserialize;
use serde_json::json;

/// Longest display name we emit; long enough for "<org> via <app>".
pub const MAX_DISPLAY_NAME_LENGTH: usize = 120;
/// Longest subject we emit; well under the 998-octet header line limit.
pub const MAX_SUBJECT_LENGTH: usize = 250;

/// Deadline for one attempt (one HTTP request, or one SMTP transaction).
pub const SEND_TIMEOUT: Duration = Duration::from_secs(20);
/// Deadline for a whole send, retries and backoff included. A caller's
/// worker slot is never held longer than this by the mailer.
pub const SEND_DEADLINE: Duration = Duration::from_secs(45);
/// Attempts against the mail API (the first one plus retries).
pub const API_MAX_ATTEMPTS: u32 = 3;
/// Longest `Retry-After` we honour before retrying.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(10);
/// SMTP connections kept open per relay.
const SMTP_POOL_SIZE: u32 = 8;

pub const SYSTEM_EMAIL_UNCONFIGURED_MESSAGE: &str = "No system email transport is configured. Set RELOOP_API_KEY to send through Reloop, \
	or SMTP_HOST (with SMTP_PORT, SMTP_USER, SMTP_PASSWORD) to relay through your own SMTP server. \
	Mailpit is a development-only fallback and is never used when NODE_ENV=production.";

// ── Header-safe formatting ──────────────────────────────────────────────

/// C0/C1 controls plus U+2028/U+2029, which some parsers treat as breaks.
fn is_header_break(c: char) -> bool {
	matches!(c, '\u{0}'..='\u{1f}' | '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}')
}

/// Cuts to `max` characters (code points), ending in `…` when cut.
fn truncate(value: &str, max: usize) -> String {
	if value.chars().count() <= max {
		return value.to_string();
	}
	let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
	out.push('…');
	out
}

/// Replaces control characters with spaces, collapses whitespace, trims and
/// caps at `max_length` characters.
pub fn sanitize_header_text(value: &str, max_length: usize) -> String {
	let replaced: String = value
		.chars()
		.map(|c| if is_header_break(c) { ' ' } else { c })
		.collect();
	let collapsed = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
	truncate(&collapsed, max_length)
}

/// A display name without control characters and without `" \ < >` (which
/// end or escape a quoted-string or open an address), capped at
/// [`MAX_DISPLAY_NAME_LENGTH`]. They are dropped rather than escaped because
/// the mail API's From parsing does not honour RFC 5322 escapes.
pub fn sanitize_display_name(name: &str) -> String {
	let stripped: String = name
		.chars()
		.filter(|c| !matches!(c, '"' | '\\' | '<' | '>'))
		.collect();
	sanitize_header_text(&stripped, MAX_DISPLAY_NAME_LENGTH)
}

/// A subject that may contain user-chosen text, capped at
/// [`MAX_SUBJECT_LENGTH`].
pub fn sanitize_subject(subject: &str) -> String {
	sanitize_header_text(subject, MAX_SUBJECT_LENGTH)
}

/// `local@domain` with no whitespace, quotes, angle brackets, separators or
/// a second `@`: the only shape system mail sends from or to.
pub fn is_plain_address(address: &str) -> bool {
	let forbidden =
		|c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '@' | ',' | ';' | ':' | '\\');
	let Some((local, domain)) = address.split_once('@') else {
		return false;
	};
	!local.is_empty()
		&& !domain.is_empty()
		&& !local.chars().any(forbidden)
		&& !domain.chars().any(forbidden)
		&& !address.chars().any(is_header_break)
}

/// `"Display Name" <local@domain>`, or the bare address when the name is
/// empty after sanitizing. The name is always a quoted-string, so `,`, `;`,
/// `:`, `@` and `(` inside it are inert.
pub fn format_from(display_name: &str, address: &str) -> anyhow::Result<String> {
	let address = address.trim();
	if !is_plain_address(address) {
		bail!("Invalid From address for system mail");
	}
	let name = sanitize_display_name(display_name);
	Ok(if name.is_empty() {
		address.to_string()
	} else {
		format!("\"{name}\" <{address}>")
	})
}

// ── Transport resolution ────────────────────────────────────────────────

/// The environment the transport is resolved from (`email.config.ts`).
#[derive(Clone, Default)]
pub struct TransportConfig {
	pub node_env: String,
	pub reloop_api_key: String,
	pub smtp_host: String,
	pub smtp_port: u16,
	pub smtp_user: String,
	pub smtp_password: String,
	pub smtp_secure: bool,
	pub mailpit_host: String,
	pub mailpit_port: u16,
}

impl TransportConfig {
	/// Same names and defaults as the TypeScript service.
	pub fn from_env() -> Self {
		use crate::config::{env_or, env_parse};
		Self {
			node_env: env_or("NODE_ENV", "development"),
			reloop_api_key: env_or("RELOOP_API_KEY", ""),
			smtp_host: env_or("SMTP_HOST", ""),
			smtp_port: env_parse("SMTP_PORT", 587),
			smtp_user: env_or("SMTP_USER", ""),
			smtp_password: env_or("SMTP_PASSWORD", ""),
			smtp_secure: std::env::var("SMTP_SECURE").is_ok_and(|v| v == "true"),
			mailpit_host: env_or("MAILPIT_HOST", "localhost"),
			mailpit_port: env_parse("MAILPIT_PORT", 1025),
		}
	}
}

#[derive(Clone, PartialEq, Eq)]
pub enum Transport {
	Reloop {
		api_key: String,
	},
	Smtp {
		host: String,
		port: u16,
		secure: bool,
		user: Option<String>,
		pass: Option<String>,
	},
	Mailpit {
		host: String,
		port: u16,
	},
}

/// Never prints the API key or the SMTP password.
impl fmt::Debug for Transport {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		f.write_str(&describe_transport(self))
	}
}

/// Anything but `production` counts as development, as in TypeScript, so
/// an unset `NODE_ENV` keeps the Mailpit fallback.
pub fn is_development_env(node_env: &str) -> bool {
	node_env.trim().to_lowercase() != "production"
}

/// The transport for `config`: the API key (or `api_key_override`), else
/// SMTP, else Mailpit outside production. Errors with
/// [`SYSTEM_EMAIL_UNCONFIGURED_MESSAGE`] in an unconfigured production.
pub fn resolve_transport(
	config: &TransportConfig,
	api_key_override: Option<&str>,
) -> anyhow::Result<Transport> {
	let api_key = api_key_override
		.map(str::trim)
		.filter(|k| !k.is_empty())
		.unwrap_or_else(|| config.reloop_api_key.trim());
	if !api_key.is_empty() {
		return Ok(Transport::Reloop {
			api_key: api_key.to_string(),
		});
	}
	let host = config.smtp_host.trim();
	if !host.is_empty() {
		let non_empty = |v: &str| Some(v.trim().to_string()).filter(|v| !v.is_empty());
		return Ok(Transport::Smtp {
			host: host.to_string(),
			port: config.smtp_port,
			secure: config.smtp_secure,
			user: non_empty(&config.smtp_user),
			pass: non_empty(&config.smtp_password),
		});
	}
	if !is_development_env(&config.node_env) {
		bail!(SYSTEM_EMAIL_UNCONFIGURED_MESSAGE);
	}
	Ok(Transport::Mailpit {
		host: config.mailpit_host.clone(),
		port: config.mailpit_port,
	})
}

/// A log-safe description of `transport`.
pub fn describe_transport(transport: &Transport) -> String {
	match transport {
		Transport::Reloop { .. } => "Reloop API".to_string(),
		Transport::Smtp {
			host, port, user, ..
		} => format!(
			"SMTP {host}:{port}{}",
			if user.is_some() {
				" (authenticated)"
			} else {
				" (no auth)"
			}
		),
		Transport::Mailpit { host, port } => {
			format!("Mailpit {host}:{port} (development only)")
		}
	}
}

/// Whether system mail may skip TLS certificate checks: only with
/// `EMAIL_INSECURE_SKIP_TLS_VERIFY=true` *and* an explicit `NODE_ENV` of
/// `development` or `test`. Staging and an unset `NODE_ENV` stay strict.
pub fn allow_insecure_tls(node_env: Option<&str>, flag: Option<&str>) -> bool {
	let env = node_env.unwrap_or_default().trim().to_lowercase();
	flag.is_some_and(|f| f.trim() == "true") && (env == "development" || env == "test")
}

/// The From domain of system mail: `RELOOP_SENDER_DOMAIN`, or `reloop.sh`
/// when `NODE_ENV=development`. `None` means sends must fail: there is no
/// fallback to localhost or any default.
pub fn resolve_sender_domain(configured: &str, node_env: &str) -> Option<String> {
	let configured = configured.trim();
	if !configured.is_empty() {
		return Some(configured.to_string());
	}
	(node_env == "development").then(|| "reloop.sh".to_string())
}

// ── Mailer ──────────────────────────────────────────────────────────────

/// One system email. The From address is `<from_local>@<sender domain>`.
#[derive(Clone, Debug)]
pub struct SystemMail {
	/// Local part of the From address: `auth`, `security`, `invites`, …
	pub from_local: String,
	/// Display name; sanitized by the mailer, so user-chosen text is fine.
	pub display_name: String,
	pub to: Vec<String>,
	/// Sanitized by the mailer.
	pub subject: String,
	pub html: String,
	pub text: String,
}

/// What the transport reported back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SendReceipt {
	/// The mail API's email id, or the SMTP server's reply.
	pub id: Option<String>,
}

/// Sends system mail. Object-safe, so services hold an
/// `Arc<dyn SystemMailer>` and tests substitute a fake.
pub trait SystemMailer: Send + Sync {
	fn send(&self, mail: SystemMail) -> BoxFuture<'_, anyhow::Result<SendReceipt>>;
}

/// What [`Mailer::new`] needs.
#[derive(Clone, Default)]
pub struct MailerConfig {
	pub transport: TransportConfig,
	/// Public origin the mail API is reached at (`BASE_URL`).
	pub base_url: String,
	/// `RELOOP_SENDER_DOMAIN`, possibly empty.
	pub sender_domain: String,
	/// See [`allow_insecure_tls`].
	pub insecure_tls: bool,
}

impl MailerConfig {
	pub fn from_env(base_url: &str) -> Self {
		let transport = TransportConfig::from_env();
		Self {
			insecure_tls: allow_insecure_tls(
				std::env::var("NODE_ENV").ok().as_deref(),
				std::env::var("EMAIL_INSECURE_SKIP_TLS_VERIFY")
					.ok()
					.as_deref(),
			),
			sender_domain: crate::config::env_or("RELOOP_SENDER_DOMAIN", ""),
			base_url: base_url.trim_end_matches('/').to_string(),
			transport,
		}
	}
}

/// The production [`SystemMailer`].
pub struct Mailer {
	sender_domain: Option<String>,
	description: String,
	backend: Backend,
}

enum Backend {
	Api(ReloopApi),
	Smtp(AsyncSmtpTransport<Tokio1Executor>),
	/// Kept so the service still boots (and `/health` answers) when
	/// production has no transport; every send fails with this message.
	Unconfigured(String),
}

impl Mailer {
	/// Resolves the transport and builds its client. An unconfigured
	/// production is not an error here (sends fail instead), so the worker
	/// still boots and says why in its logs.
	pub fn new(config: &MailerConfig) -> anyhow::Result<Self> {
		let sender_domain =
			resolve_sender_domain(&config.sender_domain, &config.transport.node_env);
		let (backend, description) = match resolve_transport(&config.transport, None) {
			Ok(transport) => (
				build_backend(&transport, config)?,
				describe_transport(&transport),
			),
			Err(error) => (
				Backend::Unconfigured(error.to_string()),
				"unconfigured".to_string(),
			),
		};
		Ok(Self {
			sender_domain,
			description,
			backend,
		})
	}

	/// Log-safe description of the transport ("Reloop API", "SMTP host:587
	/// (authenticated)", …).
	pub fn description(&self) -> &str {
		&self.description
	}

	/// The configuration error, when sends cannot work at all.
	pub fn unconfigured_reason(&self) -> Option<&str> {
		match &self.backend {
			Backend::Unconfigured(reason) => Some(reason),
			_ => None,
		}
	}

	async fn send_inner(&self, mail: SystemMail) -> anyhow::Result<SendReceipt> {
		let domain = self.sender_domain.as_deref().ok_or_else(|| {
			anyhow!(
				"RELOOP_SENDER_DOMAIN is not configured. Set it in the email service environment (e.g. reloop.sh)."
			)
		})?;
		let address = format!("{}@{domain}", mail.from_local);
		let subject = sanitize_subject(&mail.subject);
		anyhow::ensure!(!mail.to.is_empty(), "System mail has no recipient");
		for to in &mail.to {
			anyhow::ensure!(is_plain_address(to), "Invalid recipient address");
		}
		match &self.backend {
			Backend::Unconfigured(reason) => bail!("{reason}"),
			Backend::Api(api) => {
				let from = format_from(&mail.display_name, &address)?;
				api.send(&from, &mail.to, &subject, &mail.html, &mail.text)
					.await
			}
			Backend::Smtp(transport) => {
				anyhow::ensure!(
					is_plain_address(&address),
					"Invalid From address for system mail"
				);
				let message = build_message(&mail, &address, &subject)?;
				let response = tokio::time::timeout(SEND_TIMEOUT, transport.send(message))
					.await
					.context("SMTP send timed out")?
					.context("SMTP send failed")?;
				Ok(SendReceipt {
					id: response.message().next().map(str::to_string),
				})
			}
		}
	}
}

impl SystemMailer for Mailer {
	fn send(&self, mail: SystemMail) -> BoxFuture<'_, anyhow::Result<SendReceipt>> {
		Box::pin(async move {
			tokio::time::timeout(SEND_DEADLINE, self.send_inner(mail))
				.await
				.context("System mail send timed out")?
		})
	}
}

fn build_backend(transport: &Transport, config: &MailerConfig) -> anyhow::Result<Backend> {
	Ok(match transport {
		Transport::Reloop { api_key } => Backend::Api(ReloopApi {
			client: crate::http::builder()
				.timeout(SEND_TIMEOUT)
				.connect_timeout(Duration::from_secs(10))
				.danger_accept_invalid_certs(config.insecure_tls)
				.build()?,
			url: format!("{}/api/mail/v1/send", config.base_url),
			api_key: api_key.clone(),
		}),
		Transport::Smtp {
			host,
			port,
			secure,
			user,
			pass,
		} => {
			let tls = TlsParameters::builder(host.clone())
				.dangerous_accept_invalid_certs(config.insecure_tls)
				.build_rustls()
				.context("SMTP TLS setup failed")?;
			let mut builder = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
				.port(*port)
				.tls(smtp_tls(*secure, user.is_some(), tls))
				.timeout(Some(SEND_TIMEOUT))
				.pool_config(PoolConfig::new().max_size(SMTP_POOL_SIZE));
			if let Some(user) = user {
				builder = builder.credentials(Credentials::new(
					user.clone(),
					pass.clone().unwrap_or_default(),
				));
			}
			Backend::Smtp(builder.build())
		}
		// Local Mailpit speaks plain SMTP and takes no credentials.
		Transport::Mailpit { host, port } => Backend::Smtp(
			AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
				.port(*port)
				.timeout(Some(SEND_TIMEOUT))
				.pool_config(PoolConfig::new().max_size(SMTP_POOL_SIZE))
				.build(),
		),
	})
}

/// The TLS mode of an SMTP relay: implicit TLS when `secure`; STARTTLS
/// required when credentials would otherwise go out (nodemailer's
/// `requireTLS`); opportunistic STARTTLS for an unauthenticated relay, as
/// nodemailer did, so internal port-25 relays without TLS keep working.
fn smtp_tls(secure: bool, authenticated: bool, params: TlsParameters) -> Tls {
	if secure {
		Tls::Wrapper(params)
	} else if authenticated {
		Tls::Required(params)
	} else {
		Tls::Opportunistic(params)
	}
}

/// `multipart/alternative` (text, then HTML). `lettre` RFC 2047-encodes a
/// non-ASCII display name and subject.
fn build_message(mail: &SystemMail, from: &str, subject: &str) -> anyhow::Result<Message> {
	let name = sanitize_display_name(&mail.display_name);
	let from = Mailbox::new(
		Some(name).filter(|n| !n.is_empty()),
		from.parse()
			.context("Invalid From address for system mail")?,
	);
	let mut builder = Message::builder().from(from).subject(subject);
	for to in &mail.to {
		builder = builder.to(Mailbox::new(
			None,
			to.parse().context("Invalid recipient address")?,
		));
	}
	Ok(builder.multipart(MultiPart::alternative_plain_html(
		mail.text.clone(),
		mail.html.clone(),
	))?)
}

/// The public mail API, as the `reloop-email` SDK called it.
struct ReloopApi {
	client: reqwest::Client,
	url: String,
	api_key: String,
}

#[derive(Deserialize)]
struct ApiSendResponse {
	id: Option<String>,
	#[serde(rename = "messageId")]
	message_id: Option<String>,
}

/// Whether a response status is worth another attempt: rate limited,
/// a server error, or a concurrent request holding our idempotency key.
fn is_retryable_status(status: reqwest::StatusCode) -> bool {
	status == reqwest::StatusCode::TOO_MANY_REQUESTS
		|| status == reqwest::StatusCode::CONFLICT
		|| status.is_server_error()
}

/// Delay before attempt `attempt + 1`: `Retry-After` (seconds, capped) when
/// the server sent one, else 0.5 s, 1 s, 2 s … with ±20% jitter.
fn retry_delay(attempt: u32, retry_after: Option<&str>) -> Duration {
	if let Some(seconds) = retry_after.and_then(|v| v.trim().parse::<u64>().ok()) {
		return Duration::from_secs(seconds).min(MAX_RETRY_AFTER);
	}
	let base = 500u64.saturating_mul(1 << attempt.saturating_sub(1).min(5));
	let jitter = 0.8 + rand::random::<f64>() * 0.4;
	Duration::from_millis((base as f64 * jitter) as u64)
}

impl ReloopApi {
	/// Up to [`API_MAX_ATTEMPTS`] attempts. One `Idempotency-Key` covers all
	/// of them, so retrying after a timeout or a 5xx that did go through
	/// cannot send the mail twice.
	async fn send(
		&self,
		from: &str,
		to: &[String],
		subject: &str,
		html: &str,
		text: &str,
	) -> anyhow::Result<SendReceipt> {
		let body =
			json!({ "from": from, "to": to, "subject": subject, "html": html, "text": text });
		let idempotency_key = format!("system-mail-{}", hex::encode(rand::random::<[u8; 16]>()));
		let mut attempt = 1;
		loop {
			let result = self
				.client
				.post(&self.url)
				.header("x-api-key", &self.api_key)
				.header("idempotency-key", &idempotency_key)
				.json(&body)
				.send()
				.await;
			let (error, retry_after) = match result {
				Ok(response) if response.status().is_success() => {
					let parsed = response.json::<ApiSendResponse>().await.ok();
					return Ok(SendReceipt {
						id: parsed.and_then(|r| r.id.or(r.message_id)),
					});
				}
				Ok(response) => {
					let status = response.status();
					let retry_after = response
						.headers()
						.get(reqwest::header::RETRY_AFTER)
						.and_then(|v| v.to_str().ok())
						.map(str::to_string);
					let message = response
						.json::<serde_json::Value>()
						.await
						.ok()
						.and_then(|v| {
							v.get("message")
								.and_then(|m| m.as_str())
								.map(str::to_string)
						})
						.map(|m| sanitize_header_text(&m, 200))
						.unwrap_or_default();
					let error = anyhow!("Reloop API error: {status} {message}");
					if !is_retryable_status(status) {
						return Err(error);
					}
					(error, retry_after)
				}
				// Connect failures, timeouts and dropped connections. Safe to
				// retry under the same idempotency key.
				Err(error) => (
					anyhow::Error::new(error.without_url()).context("Reloop API request failed"),
					None,
				),
			};
			if attempt >= API_MAX_ATTEMPTS {
				return Err(error.context(format!("gave up after {attempt} attempts")));
			}
			let delay = retry_delay(attempt, retry_after.as_deref());
			tracing::warn!(
				attempt,
				retry_in_ms = delay.as_millis() as u64,
				error = format!("{error:#}"),
				"System mail send failed; retrying"
			);
			tokio::time::sleep(delay).await;
			attempt += 1;
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn config() -> TransportConfig {
		TransportConfig {
			node_env: "production".into(),
			smtp_port: 587,
			mailpit_host: "localhost".into(),
			mailpit_port: 1025,
			..Default::default()
		}
	}

	// ── transport selection (email-transport.test.ts) ──

	#[test]
	fn the_platform_api_key_wins_when_set() {
		let transport = resolve_transport(
			&TransportConfig {
				reloop_api_key: "rl_prod_x".into(),
				smtp_host: "smtp.acme.test".into(),
				..config()
			},
			None,
		)
		.unwrap();
		assert_eq!(
			transport,
			Transport::Reloop {
				api_key: "rl_prod_x".into()
			}
		);
	}

	#[test]
	fn a_per_call_key_overrides_the_configured_one() {
		let transport = resolve_transport(
			&TransportConfig {
				reloop_api_key: "rl_prod_x".into(),
				..config()
			},
			Some("rl_prod_override"),
		)
		.unwrap();
		assert_eq!(
			transport,
			Transport::Reloop {
				api_key: "rl_prod_override".into()
			}
		);
	}

	#[test]
	fn smtp_is_used_when_there_is_no_api_key() {
		let transport = resolve_transport(
			&TransportConfig {
				smtp_host: "smtp.acme.test".into(),
				smtp_port: 465,
				smtp_secure: true,
				smtp_user: "postmaster".into(),
				smtp_password: "hunter2".into(),
				..config()
			},
			None,
		)
		.unwrap();
		assert_eq!(
			transport,
			Transport::Smtp {
				host: "smtp.acme.test".into(),
				port: 465,
				secure: true,
				user: Some("postmaster".into()),
				pass: Some("hunter2".into()),
			}
		);
		assert!(!format!("{transport:?}").contains("hunter2"));
	}

	#[test]
	fn smtp_without_credentials_stays_unauthenticated() {
		let transport = resolve_transport(
			&TransportConfig {
				smtp_host: "smtp.internal".into(),
				smtp_port: 25,
				..config()
			},
			None,
		)
		.unwrap();
		assert!(matches!(
			transport,
			Transport::Smtp {
				user: None,
				pass: None,
				..
			}
		));
	}

	#[test]
	fn whitespace_only_values_do_not_count_as_configured() {
		let error = resolve_transport(
			&TransportConfig {
				reloop_api_key: "   ".into(),
				smtp_host: "  ".into(),
				..config()
			},
			None,
		)
		.unwrap_err();
		assert_eq!(error.to_string(), SYSTEM_EMAIL_UNCONFIGURED_MESSAGE);
	}

	#[test]
	fn production_never_silently_uses_mailpit() {
		assert!(resolve_transport(&config(), None).is_err());
		assert!(SYSTEM_EMAIL_UNCONFIGURED_MESSAGE.contains("RELOOP_API_KEY"));
		assert!(SYSTEM_EMAIL_UNCONFIGURED_MESSAGE.contains("SMTP_HOST"));
		let smtp_only = TransportConfig {
			smtp_host: "smtp.acme.test".into(),
			..config()
		};
		assert!(matches!(
			resolve_transport(&smtp_only, None).unwrap(),
			Transport::Smtp { .. }
		));
	}

	#[test]
	fn development_keeps_the_mailpit_fallback() {
		let dev = TransportConfig {
			node_env: "development".into(),
			..config()
		};
		assert_eq!(
			resolve_transport(&dev, None).unwrap(),
			Transport::Mailpit {
				host: "localhost".into(),
				port: 1025
			}
		);
		let containerized = TransportConfig {
			mailpit_host: "reloop-mailpit".into(),
			mailpit_port: 1026,
			..dev
		};
		assert_eq!(
			resolve_transport(&containerized, None).unwrap(),
			Transport::Mailpit {
				host: "reloop-mailpit".into(),
				port: 1026
			}
		);
		let unset = TransportConfig {
			node_env: String::new(),
			..config()
		};
		assert!(matches!(
			resolve_transport(&unset, None).unwrap(),
			Transport::Mailpit { .. }
		));
	}

	#[test]
	fn descriptions_never_carry_secrets() {
		let smtp = Transport::Smtp {
			host: "smtp.acme.test".into(),
			port: 587,
			secure: false,
			user: Some("u".into()),
			pass: Some("secret".into()),
		};
		assert_eq!(
			describe_transport(&smtp),
			"SMTP smtp.acme.test:587 (authenticated)"
		);
		let api = Transport::Reloop {
			api_key: "rl_secret".into(),
		};
		assert_eq!(format!("{api:?}"), "Reloop API");
	}

	// ── TLS ──

	#[test]
	fn insecure_tls_needs_an_explicit_flag_and_a_development_node_env() {
		assert!(!allow_insecure_tls(None, None));
		assert!(!allow_insecure_tls(Some("staging"), None));
		assert!(!allow_insecure_tls(Some("development"), None));
		assert!(!allow_insecure_tls(None, Some("true")));
		assert!(!allow_insecure_tls(Some("staging"), Some("true")));
		assert!(!allow_insecure_tls(Some("production"), Some("true")));
		assert!(allow_insecure_tls(Some("development"), Some("true")));
		assert!(allow_insecure_tls(Some("test"), Some("true")));
	}

	#[test]
	fn smtp_requires_tls_whenever_credentials_would_go_out() {
		let params = || {
			TlsParameters::builder("smtp.acme.test".into())
				.build_rustls()
				.unwrap()
		};
		assert!(matches!(smtp_tls(true, true, params()), Tls::Wrapper(_)));
		assert!(matches!(smtp_tls(true, false, params()), Tls::Wrapper(_)));
		assert!(matches!(smtp_tls(false, true, params()), Tls::Required(_)));
		assert!(matches!(
			smtp_tls(false, false, params()),
			Tls::Opportunistic(_)
		));
	}

	#[test]
	fn sender_domain_has_no_fallback_outside_development() {
		assert_eq!(
			resolve_sender_domain(" acme.test ", "production").as_deref(),
			Some("acme.test")
		);
		assert_eq!(
			resolve_sender_domain("", "development").as_deref(),
			Some("reloop.sh")
		);
		assert_eq!(resolve_sender_domain("", "production"), None);
		assert_eq!(resolve_sender_domain("", "staging"), None);
	}

	// ── header safety (security.test.ts) ──

	/// The address a From header parses to the way the mail API does: the
	/// first `<…>`; and the number of top-level, unquoted commas.
	fn parsed_address(from: &str) -> (Option<&str>, usize) {
		let mut in_quotes = false;
		let mut commas = 0;
		let mut address = None;
		let mut start = None;
		for (i, c) in from.char_indices() {
			match c {
				'"' => in_quotes = !in_quotes,
				',' if !in_quotes => commas += 1,
				'<' if !in_quotes && address.is_none() => start = Some(i + 1),
				'>' if !in_quotes => {
					if let Some(s) = start.take() {
						address.get_or_insert(&from[s..i]);
					}
				}
				_ => {}
			}
		}
		(address, commas)
	}

	#[test]
	fn display_names_cannot_inject_headers_or_change_the_address() {
		let addr = "invites@reloop.sh";
		for name in [
			"Bob <ceo@bank.com>",
			"Evil\" <attacker@evil.com>, \"x",
			"Eve\r\nBcc: victim@example.com",
			"Eve\nX-Injected: 1",
			"a, b@evil.com",
			"Mallory\\",
			"Line\u{2028}Sep",
			"Nul\0byte",
		] {
			let from = format_from(&format!("{name} via Reloop"), addr).unwrap();
			assert!(!from.contains(['\r', '\n', '\u{2028}', '\0']), "{from}");
			let (address, commas) = parsed_address(&from);
			assert_eq!(address, Some(addr), "{from}");
			assert_eq!(commas, 0, "{from}");
			// Exactly one quoted-string: two quotes, both delimiters.
			assert_eq!(from.matches('"').count(), 2, "{from}");
		}
	}

	#[test]
	fn plain_and_non_ascii_names_stay_readable() {
		assert_eq!(
			format_from("Acme, Inc. via Reloop", "invites@reloop.sh").unwrap(),
			"\"Acme, Inc. via Reloop\" <invites@reloop.sh>"
		);
		assert_eq!(
			format_from("Zoë 株式会社", "a@reloop.sh").unwrap(),
			"\"Zoë 株式会社\" <a@reloop.sh>"
		);
		assert_eq!(format_from("  <> ", "a@reloop.sh").unwrap(), "a@reloop.sh");
	}

	#[test]
	fn names_and_subjects_are_length_capped() {
		let name = sanitize_display_name(&"x".repeat(5000));
		assert_eq!(name.chars().count(), MAX_DISPLAY_NAME_LENGTH);
		assert!(name.ends_with('…'));
		let subject = sanitize_subject(&"é".repeat(1000));
		assert_eq!(subject.chars().count(), MAX_SUBJECT_LENGTH);
	}

	#[test]
	fn rejects_a_malformed_address() {
		for bad in [
			"a@b.com>, c@d.com",
			"no-at",
			"a@b@c",
			"a b@c.d",
			"@c.d",
			"a@",
			"a@b\r\n.c",
		] {
			assert!(format_from("x", bad).is_err(), "{bad}");
		}
	}

	#[test]
	fn subjects_lose_cr_lf() {
		assert_eq!(
			sanitize_subject("Join Evil\r\nBcc: x@y.z on Reloop"),
			"Join Evil Bcc: x@y.z on Reloop"
		);
	}

	#[test]
	fn smtp_messages_encode_non_ascii_and_keep_the_address() {
		let mail = SystemMail {
			from_local: "invites".into(),
			display_name: "Zoë\r\nBcc: x@evil.test via Reloop".into(),
			to: vec!["user@example.com".into()],
			subject: "Join 株式会社".into(),
			html: "<p>Hi</p>".into(),
			text: "Hi".into(),
		};
		let message =
			build_message(&mail, "invites@reloop.sh", &sanitize_subject(&mail.subject)).unwrap();
		let raw = String::from_utf8(message.formatted()).unwrap();
		let headers = raw.split("\r\n\r\n").next().unwrap();
		assert!(!headers.contains("Bcc:"), "{headers}");
		let from = headers.lines().find(|l| l.starts_with("From:")).unwrap();
		assert!(from.contains("=?utf-8?"), "{from}");
		assert!(from.ends_with("<invites@reloop.sh>"), "{from}");
		let subject = headers.lines().find(|l| l.starts_with("Subject:")).unwrap();
		assert!(subject.contains("=?utf-8?b?"), "{subject}");
		assert!(raw.contains("multipart/alternative"));
	}

	// ── API transport ──

	#[test]
	fn retries_only_what_can_succeed_later() {
		use reqwest::StatusCode;
		for status in [
			StatusCode::TOO_MANY_REQUESTS,
			StatusCode::BAD_GATEWAY,
			StatusCode::CONFLICT,
		] {
			assert!(is_retryable_status(status));
		}
		for status in [
			StatusCode::BAD_REQUEST,
			StatusCode::UNAUTHORIZED,
			StatusCode::UNPROCESSABLE_ENTITY,
		] {
			assert!(!is_retryable_status(status));
		}
		assert_eq!(retry_delay(1, Some("3")), Duration::from_secs(3));
		assert_eq!(retry_delay(1, Some("3600")), MAX_RETRY_AFTER);
		let first = retry_delay(1, None);
		assert!(first >= Duration::from_millis(400) && first <= Duration::from_millis(600));
	}

	/// A one-route HTTP server answering with `statuses` in turn; returns
	/// its URL and the requests it saw.
	async fn fake_api(
		statuses: Vec<u16>,
	) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
		use tokio::io::{AsyncReadExt, AsyncWriteExt};
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
		let log = seen.clone();
		tokio::spawn(async move {
			for status in statuses {
				let (mut socket, _) = listener.accept().await.unwrap();
				let mut buf = vec![0u8; 65536];
				let n = socket.read(&mut buf).await.unwrap();
				log.lock()
					.unwrap()
					.push(String::from_utf8_lossy(&buf[..n]).to_lowercase());
				let body = if status == 200 {
					r#"{"id":"em_1"}"#
				} else {
					r#"{"message":"busy"}"#
				};
				let response = format!(
					"HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nRetry-After: 0\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
					body.len()
				);
				socket.write_all(response.as_bytes()).await.unwrap();
			}
		});
		(format!("http://{addr}"), seen)
	}

	fn api_mailer(base_url: String) -> Mailer {
		Mailer::new(&MailerConfig {
			transport: TransportConfig {
				reloop_api_key: "rl_test".into(),
				..config()
			},
			base_url,
			sender_domain: "reloop.test".into(),
			insecure_tls: false,
		})
		.unwrap()
	}

	fn mail() -> SystemMail {
		SystemMail {
			from_local: "auth".into(),
			display_name: "Reloop".into(),
			to: vec!["user@example.com".into()],
			subject: "Your code".into(),
			html: "<p>1</p>".into(),
			text: "1".into(),
		}
	}

	#[tokio::test]
	async fn api_backs_off_on_429_and_5xx_with_one_idempotency_key() {
		let (url, seen) = fake_api(vec![429, 503, 200]).await;
		let receipt = api_mailer(url).send(mail()).await.unwrap();
		assert_eq!(receipt.id.as_deref(), Some("em_1"));
		let seen = seen.lock().unwrap();
		assert_eq!(seen.len(), 3);
		let key = |r: &str| {
			r.lines()
				.find(|l| l.starts_with("idempotency-key:"))
				.map(str::to_string)
		};
		assert!(key(&seen[0]).is_some());
		assert!(seen.iter().all(|r| key(r) == key(&seen[0])));
		assert!(seen[0].starts_with("post /api/mail/v1/send"));
		assert!(seen[0].contains("x-api-key: rl_test"));
		assert!(seen[0].contains(r#""from":"\"reloop\" <auth@reloop.test>""#));
	}

	#[tokio::test]
	async fn api_does_not_retry_a_rejected_request() {
		let (url, seen) = fake_api(vec![422, 200]).await;
		assert!(api_mailer(url).send(mail()).await.is_err());
		assert_eq!(seen.lock().unwrap().len(), 1);
	}

	#[tokio::test]
	async fn bad_recipients_and_missing_sender_domain_fail_before_sending() {
		let mailer = api_mailer("http://127.0.0.1:1".into());
		let mut bad = mail();
		bad.to = vec![String::new()];
		assert!(mailer.send(bad).await.is_err());
		let mut injected = mail();
		injected.to = vec!["a@b.c>, evil@x.y".into()];
		assert!(mailer.send(injected).await.is_err());

		let no_domain = Mailer::new(&MailerConfig {
			transport: TransportConfig {
				reloop_api_key: "rl_test".into(),
				..config()
			},
			base_url: "http://127.0.0.1:1".into(),
			sender_domain: String::new(),
			insecure_tls: false,
		})
		.unwrap();
		let error = no_domain.send(mail()).await.unwrap_err();
		assert!(error.to_string().contains("RELOOP_SENDER_DOMAIN"));
	}

	#[tokio::test]
	async fn unconfigured_production_boots_but_refuses_to_send() {
		let mailer = Mailer::new(&MailerConfig {
			transport: config(),
			base_url: "https://reloop.test".into(),
			sender_domain: "reloop.test".into(),
			insecure_tls: false,
		})
		.unwrap();
		assert!(mailer.unconfigured_reason().is_some());
		let error = mailer.send(mail()).await.unwrap_err();
		assert!(error.to_string().contains("RELOOP_API_KEY"));
	}

	#[tokio::test]
	async fn sends_through_local_mailpit_when_it_is_running() {
		if tokio::net::TcpStream::connect("127.0.0.1:1025")
			.await
			.is_err()
		{
			eprintln!("skipping: Mailpit not reachable on 127.0.0.1:1025");
			return;
		}
		let mailer = Mailer::new(&MailerConfig {
			transport: TransportConfig {
				node_env: "development".into(),
				mailpit_host: "127.0.0.1".into(),
				..config()
			},
			base_url: "https://local.reloop.sh".into(),
			sender_domain: String::new(),
			insecure_tls: false,
		})
		.unwrap();
		assert!(mailer.description().starts_with("Mailpit"));
		let mut mail = mail();
		mail.display_name = "Zoë via Reloop".into();
		mail.subject = "reloop-service mail test".into();
		mailer.send(mail).await.unwrap();
	}
}
