//! Platform mail templates.
//!
//! The templates are authored in react-email (`apps/backend/email/emails/*.tsx`)
//! and compiled to MiniJinja at build time by
//! `apps/backend/email/scripts/build-templates.ts` into `assets/templates/`.
//! Each template has a context struct in [`contexts`] that mirrors its TSX
//! props; [`views`] derives what the TSX computed (first names, formatted
//! numbers, labels) under the names the markers use.
//!
//! The HTML matches react-email's output byte for byte, minus React's
//! `<!-- -->` text separators (`tests/golden/`). Escaping matches React's:
//! every printed value is HTML-escaped unless a view marks it safe, so
//! user-controlled names, domains and URLs cannot inject markup.

pub mod contexts;
mod format;
mod views;

#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use anyhow::{Context, Result};
use minijinja::{
	AutoEscape, Environment, Error, ErrorKind, Output, State, UndefinedBehavior, Value,
};
use serde::Serialize;
use serde::de::DeserializeOwned;

pub use format::resolve_app_name;

/// A rendered mail: the HTML part and its plain-text alternative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
	pub html: String,
	pub text: String,
}

macro_rules! templates {
	($($variant:ident => $name:literal),+ $(,)?) => {
		/// One variant per react-email template.
		#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
		pub enum Template {
			$($variant),+
		}

		impl Template {
			pub const ALL: &'static [Template] = &[$(Template::$variant),+];

			/// The template's file name without extension, as in `emails/<name>.tsx`.
			pub fn name(self) -> &'static str {
				match self {
					$(Template::$variant => $name),+
				}
			}

			fn source(self) -> &'static str {
				match self {
					$(Template::$variant => include_str!(concat!("../assets/templates/", $name, ".html.j2"))),+
				}
			}
		}
	};
}

templates! {
	ApiKeyCreated => "api-key-created",
	DedicatedIpAssigned => "dedicated-ip-assigned",
	DnsConfig => "dns-config",
	DomainVerified => "domain-verified",
	ExportReady => "export-ready",
	Invite => "invite",
	OrgJoined => "org-joined",
	OrganizationRestricted => "organization-restricted",
	Otp => "otp",
	PaymentFailed => "payment-failed",
	QuotaWarning => "quota-warning",
	ReputationNotice => "reputation-notice",
	SigninDetected => "signin-detected",
	StartupApproved => "startup-approved",
	TrialEnding => "trial-ending",
	Welcome => "welcome",
}

/// The app name from `APP_NAME`, resolved once like `@reloop/brand` does.
static APP_NAME: LazyLock<String> =
	LazyLock::new(|| resolve_app_name(std::env::var("APP_NAME").ok().as_deref()));

static ENV: LazyLock<Environment<'static>> = LazyLock::new(|| {
	let mut env = Environment::new();
	env.set_undefined_behavior(UndefinedBehavior::Strict);
	env.set_auto_escape_callback(|_| AutoEscape::Html);
	env.set_formatter(react_formatter);
	env.add_filter("pad2", |n: i64| format::pad2(n));
	for template in Template::ALL {
		// The sources are compiled in and covered by tests, so this cannot fail
		// at runtime without failing CI first.
		env.add_template(template.name(), template.source())
			.unwrap_or_else(|e| panic!("template {}: {e:#}", template.name()));
	}
	env
});

/// Render `template` with `ctx`, which must serialize to the template's
/// context struct (see [`contexts`]). Uses the app name from `APP_NAME`.
pub fn render(template: Template, ctx: &impl Serialize) -> Result<Rendered> {
	render_with_app_name(template, ctx, &APP_NAME)
}

/// [`render`] with an explicit, already resolved app name.
pub fn render_with_app_name(
	template: Template,
	ctx: &impl Serialize,
	app_name: &str,
) -> Result<Rendered> {
	let ctx = serde_json::to_value(ctx).context("serialize email context")?;
	let view = match template {
		Template::ApiKeyCreated => views::api_key_created(parse(template, ctx)?, app_name),
		Template::DedicatedIpAssigned => views::dedicated_ip_assigned(parse(template, ctx)?),
		Template::DnsConfig => views::dns_config(parse(template, ctx)?, app_name),
		Template::DomainVerified => views::domain_verified(parse(template, ctx)?, app_name),
		Template::ExportReady => views::export_ready(parse(template, ctx)?)?,
		Template::Invite => views::invite(parse(template, ctx)?, app_name),
		Template::OrgJoined => views::org_joined(parse(template, ctx)?, app_name),
		Template::OrganizationRestricted => views::organization_restricted(parse(template, ctx)?),
		Template::Otp => views::otp(parse(template, ctx)?, app_name),
		Template::PaymentFailed => views::payment_failed(parse(template, ctx)?, app_name),
		Template::QuotaWarning => views::quota_warning(parse(template, ctx)?),
		Template::ReputationNotice => views::reputation_notice(parse(template, ctx)?)?,
		Template::SigninDetected => views::signin_detected(parse(template, ctx)?, app_name),
		Template::StartupApproved => views::startup_approved(parse(template, ctx)?, app_name),
		Template::TrialEnding => views::trial_ending(parse(template, ctx)?, app_name),
		Template::Welcome => views::welcome(parse(template, ctx)?),
	};
	let common = views::common(view.base_url, &view.preview, app_name);
	let tmpl = ENV.get_template(template.name())?;
	let render = |plain_text: bool| {
		// Later maps win on duplicate keys; the names never overlap.
		let ctx = minijinja::value::merge_maps([
			minijinja::context! { plain_text },
			common.clone(),
			view.values.clone(),
		]);
		tmpl.render(ctx)
			.with_context(|| format!("render email template {}", template.name()))
	};
	let html = render(false)?;
	let text = to_plain_text(&render(true)?)?;
	Ok(Rendered { html, text })
}

fn parse<T: DeserializeOwned>(template: Template, ctx: serde_json::Value) -> Result<T> {
	serde_json::from_value(ctx)
		.with_context(|| format!("invalid context for email template {}", template.name()))
}

/// Prints values the way React does: escaped with React's rules, `null` as
/// nothing. Booleans are a template bug (React prints nothing, Jinja `true`).
fn react_formatter(out: &mut Output, _state: &mut State, value: &Value) -> Result<(), Error> {
	if value.is_none() || value.is_undefined() {
		return Ok(());
	}
	if value.is_safe() {
		return out
			.write_str(value.as_str().unwrap_or_default())
			.map_err(Error::from);
	}
	if value.kind() == minijinja::value::ValueKind::Bool {
		return Err(Error::new(
			ErrorKind::InvalidOperation,
			"refusing to print a boolean",
		));
	}
	let mut escaped = String::new();
	format::escape_html(&value.to_string(), &mut escaped);
	out.write_str(&escaped).map_err(Error::from)
}

/// The `text/plain` part, wrapped at 80 columns with links as footnotes.
/// The hidden preview is already left out (the templates drop it when
/// `plain_text` is set). Raw mode reads layout tables as plain blocks instead
/// of drawing them.
fn to_plain_text(html: &str) -> Result<String> {
	let text = html2text::config::plain_no_decorate()
		.raw_mode(true)
		.link_footnotes(true)
		.string_from_read(html.as_bytes(), 80)
		.context("convert email html to text")?;
	let mut out = String::with_capacity(text.len());
	let mut blank_run = 0;
	for line in text.lines().map(str::trim_end) {
		blank_run = if line.is_empty() { blank_run + 1 } else { 0 };
		if blank_run < 2 {
			out.push_str(line);
			out.push('\n');
		}
	}
	Ok(out.trim().to_string() + "\n")
}
