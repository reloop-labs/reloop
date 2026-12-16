//! What each template computed in TypeScript, under the names its Jinja
//! markers use (`jv("first_name", ...)` in the TSX reads `first_name` here).

use anyhow::{Result, bail};
use minijinja::{Value, context};

use super::contexts::*;
use super::format::{
	DEFAULT_APP_NAME, encode_uri_component, first_name, format_rate, group_thousands, js_number,
	preview_padding, preview_text,
};

/// A template's values plus the two things every template needs.
pub struct View {
	pub base_url: String,
	/// The `<Preview>` text before react-email cuts it to 200 units.
	pub preview: String,
	pub values: Value,
}

/// Values shared by all templates (wrapper, footer and preview).
pub fn common(base_url: String, preview: &str, app_name: &str) -> Value {
	let preview = preview_text(preview);
	context! {
		app_name,
		custom_brand => app_name != DEFAULT_APP_NAME,
		base_url,
		preview_padding => Value::from_safe_string(preview_padding(&preview)),
		preview,
	}
}

pub fn api_key_created(c: ApiKeyCreatedContext, app_name: &str) -> View {
	View {
		preview: format!("A new API key was created on your {app_name} account."),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			key_name => c.key_name,
			key_prefix => c.key_prefix,
			created_at => c.created_at,
			ip_address => c.ip_address,
			location => c.location,
			manage_keys_url => c.manage_keys_url,
		},
		base_url: c.base_url,
	}
}

pub fn dedicated_ip_assigned(c: DedicatedIpAssignedContext) -> View {
	let warmup = c.warmup.map(|w| {
		context! {
			total_days => w.total_days,
			day => w.day.max(1),
			shared => w.overflow == WarmupOverflow::Shared,
		}
	});
	View {
		preview: format!(
			"{} now sends from its own dedicated IP, {}.",
			c.organization_name, c.address
		),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			organization_name => c.organization_name,
			address => c.address,
			hostname => c.hostname,
			warmup,
			dashboard_url => c.dashboard_url,
		},
		base_url: c.base_url,
	}
}

fn dns_group(title: &str, description: String, records: Vec<DnsRecord>) -> Value {
	let records: Vec<Value> = records
		.into_iter()
		.map(|r| {
			let type_label = if r.record_type_name.is_empty() {
				r.record_type.clone()
			} else {
				r.record_type_name
			};
			context! {
				show_type_label => type_label != r.record_type,
				show_priority => r.priority.is_some() && r.record_type.to_uppercase() == "MX",
				type_label,
				record_type => r.record_type,
				ttl => r.ttl,
				priority => r.priority,
				name => r.name,
				value => r.value,
			}
		})
		.collect();
	context! { title, description, records }
}

pub fn dns_config(c: DnsConfigContext, app_name: &str) -> View {
	let sending = c.sending_records.or(c.spf_records).unwrap_or_default();
	let mut groups = Vec::new();
	if !c.dkim_records.is_empty() {
		groups.push(dns_group(
			"Domain Verification (DKIM)",
			format!("Proves {app_name} is authorized to sign mail for this domain."),
			c.dkim_records,
		));
	}
	if !sending.is_empty() {
		groups.push(dns_group(
			"Email Sending (SPF)",
			format!("Authorizes {app_name} to send mail from this domain."),
			sending,
		));
	}
	if !c.dmarc_records.is_empty() {
		groups.push(dns_group(
			"Reject Spoofed Emails (DMARC)",
			"Tells receivers how to handle forged mail using your domain.".into(),
			c.dmarc_records,
		));
	}
	if !c.receiving_records.is_empty() {
		groups.push(dns_group(
			"Email Receiving (MX)",
			format!("Delivers inbound mail for this domain to {app_name}."),
			c.receiving_records,
		));
	}
	if !c.tracking_records.is_empty() {
		groups.push(dns_group(
			"Tracking (CNAME)",
			"Enables open and click tracking under your brand.".into(),
			c.tracking_records,
		));
	}
	View {
		preview: format!(
			"Your DNS records for {} — add these to verify and start sending.",
			c.domain
		),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			domain => c.domain,
			groups,
			dashboard_url => c.dashboard_url,
		},
		base_url: c.base_url,
	}
}

pub fn domain_verified(c: DomainVerifiedContext, app_name: &str) -> View {
	let is_sending = c.is_sending_email_enabled;
	let mut unlocked = Vec::new();
	let mut item = |title: &str, desc: String| unlocked.push(context! { title, desc });
	if is_sending {
		item(
			"Send Transactional Email",
			"Fire API calls and send from your own domain with full deliverability — SPF, DKIM, and DMARC all configured.".into(),
		);
		item(
			"Broadcast Campaigns",
			"Send newsletters and bulk campaigns to your audience under your own brand.".into(),
		);
	}
	if c.is_receiving_email_enabled {
		item(
			"Receive Inbound Email",
			format!(
				"Mail sent to addresses on this domain is delivered to {app_name} and available via the API and inbox."
			),
		);
	}
	if c.is_tracking_enabled {
		item(
			"Open & Click Tracking",
			"Track engagement on sends using your branded tracking hostname.".into(),
		);
	}
	item(
		"Track Reputation",
		"Monitor bounce rates, spam complaints, and delivery health per domain in your dashboard."
			.into(),
	);

	let summary: Vec<&str> = [
		(is_sending, "send"),
		(c.is_receiving_email_enabled, "receive"),
		(c.is_tracking_enabled, "track"),
	]
	.into_iter()
	.filter_map(|(on, word)| on.then_some(word))
	.collect();
	let capability_suffix = if summary.is_empty() {
		String::new()
	} else {
		format!(" for {}", summary.join(", "))
	};
	let preview = if is_sending {
		format!(
			"{} is verified you can now send emails through {app_name}.",
			c.domain
		)
	} else {
		format!("{} is verified on {app_name}.", c.domain)
	};
	View {
		preview,
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			domain => c.domain,
			is_sending,
			capability_suffix,
			unlocked,
			dashboard_url => c.dashboard_url,
		},
		base_url: c.base_url,
	}
}

/// `new Date(expiresAt).toLocaleDateString("en-US", { month: "long", day:
/// "numeric", year: "numeric" })`, in UTC.
fn expiry_label(expires_at: Option<&str>) -> String {
	let Some(raw) = expires_at.filter(|s| !s.is_empty()) else {
		return "in 7 days".into();
	};
	match chrono::DateTime::parse_from_rfc3339(raw) {
		Ok(at) => at
			.with_timezone(&chrono::Utc)
			.format("%B %-d, %Y")
			.to_string(),
		// The TS template printed "Invalid Date"; the default reads better.
		Err(_) => "in 7 days".into(),
	}
}

pub fn export_ready(c: ExportReadyContext) -> Result<View> {
	let total_rows = group_thousands(c.total_rows);
	Ok(View {
		preview: format!("Your contacts export ({total_rows} rows) is ready to download."),
		values: context! {
			total_rows,
			expiry_label => expiry_label(c.expires_at.as_deref()),
			file_name => c.file_name,
			download_url => c.download_url,
			dashboard_url => c.dashboard_url,
		},
		base_url: c.base_url,
	})
}

pub fn invite(c: InviteContext, app_name: &str) -> View {
	View {
		preview: format!("Join {} on {app_name}", c.team_name),
		values: context! {
			invitee_name => c.invitee_name.filter(|n| !n.is_empty()),
			inviter_name => c.inviter_name,
			inviter_email => c.inviter_email,
			team_name => c.team_name,
			invite_url => c.invite_url,
		},
		base_url: c.base_url,
	}
}

pub fn org_joined(c: OrgJoinedContext, app_name: &str) -> View {
	View {
		preview: format!(
			"You've joined {} on {app_name} — welcome to the team.",
			c.org_name
		),
		values: context! {
			first_name => first_name(c.member_name.as_deref(), "there"),
			org_name => c.org_name,
			role => c.role,
			inviter_name => c.inviter_name,
			dashboard_url => c.dashboard_url,
		},
		base_url: c.base_url,
	}
}

pub fn otp(c: OtpContext, app_name: &str) -> View {
	// The address is percent-encoded like `encodeURIComponent`; the result is
	// still HTML-escaped when printed into the `href`.
	let otp_url = format!(
		"{}/dashboard/verify?otpSent={}&otp={}",
		c.base_url,
		encode_uri_component(&c.email),
		c.otp
	);
	View {
		preview: format!("Your login code for {app_name} is {}", c.otp),
		values: context! { otp => c.otp, otp_url },
		base_url: c.base_url,
	}
}

pub fn payment_failed(c: PaymentFailedContext, app_name: &str) -> View {
	View {
		preview: format!(
			"Action required — your payment of {} for {app_name} {} failed.",
			c.amount, c.plan_name
		),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			plan_name => c.plan_name,
			amount => c.amount,
			failure_reason => c.failure_reason,
			next_retry_date => c.next_retry_date,
			update_billing_url => c.update_billing_url,
		},
		base_url: c.base_url,
	}
}

pub fn quota_warning(c: QuotaWarningContext) -> View {
	let is_over = c.percent_used >= 100.0;
	let percent_used = js_number(c.percent_used);
	let progress_fill = if is_over {
		"#ef4444"
	} else if c.percent_used >= 80.0 {
		"#f59e0b"
	} else {
		"#22c55e"
	};
	let preview = if is_over {
		"You've reached your sending limit — upgrade to keep sending.".to_string()
	} else {
		format!("You've used {percent_used}% of your monthly sending quota.")
	};
	View {
		preview,
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			is_over,
			percent_used,
			progress_width => format!("{}%", js_number(c.percent_used.min(100.0))),
			progress_fill,
			emails_sent => group_thousands(c.emails_sent),
			emails_limit => group_thousands(c.emails_limit),
			remaining => group_thousands(c.emails_limit - c.emails_sent),
			reset_date => c.reset_date,
			upgrade_url => c.upgrade_url,
			dashboard_url => c.dashboard_url,
		},
		base_url: c.base_url,
	}
}

const BOUNCE_FIXES: [&str; 4] = [
	"Remove addresses that hard-bounced. Reloop suppresses them automatically, but drop them from your own lists and imports too.",
	"Stop sending to old, purchased or scraped lists. Addresses that haven't engaged in months are the usual source of bounces.",
	"Validate new addresses at signup, and use double opt-in so typos never reach your list.",
	"Slow down large sends. Send to your most engaged contacts first, then widen the audience gradually.",
];

const COMPLAINT_FIXES: [&str; 4] = [
	"Only email people who explicitly opted in to hear from you.",
	"Put a clear unsubscribe link in every marketing email, and honor it right away.",
	"Make the sender name and subject recognizable, so recipients know who is writing to them.",
	"Send less often to contacts who haven't opened anything recently.",
];

pub fn organization_restricted(c: OrganizationRestrictedContext) -> View {
	View {
		preview: format!(
			"Sending is paused on {}. Message our team to review it.",
			c.organization_name
		),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			organization_name => c.organization_name,
			message => c.message,
			support_url => c.support_url,
		},
		base_url: c.base_url,
	}
}

pub fn reputation_notice(c: ReputationNoticeContext) -> Result<View> {
	let is_complaint = c.reason == NoticeReason::ComplaintRate;
	let (heading_lead, heading_muted) = match (c.level, is_complaint) {
		(1, false) => ("Your bounce rate", "is climbing."),
		(2, false) => ("Your bounce rate", "is still rising."),
		(1, true) => ("Spam complaints", "are climbing."),
		(2, true) => ("Spam complaints", "are still rising."),
		(3, _) => ("Sending will pause", "if this continues."),
		(4, _) => ("Sending is paused", "for this domain."),
		(level, _) => bail!("reputation notice level must be 1-4, got {level}"),
	};
	let is_paused = c.level == 4;
	let metric = if is_complaint {
		"spam complaint rate"
	} else {
		"bounce rate"
	};
	let (rate, limit, count) = if is_complaint {
		(c.complaint_rate, c.complaint_block_rate, c.complaint)
	} else {
		(c.bounce_rate, c.bounce_block_rate, c.bounced)
	};
	let rate_pct = format_rate(rate);
	let limit_pct = format_rate(limit);
	let preview = if is_paused {
		format!(
			"{}'s {metric} reached {rate_pct}, so we paused sending from it.",
			c.domain
		)
	} else {
		format!(
			"{}'s {metric} is {rate_pct}. Sending from it pauses automatically at {limit_pct}.",
			c.domain
		)
	};
	Ok(View {
		preview,
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			organization_name => c.organization_name,
			domain => c.domain,
			level => c.level,
			is_complaint,
			is_paused,
			metric,
			heading_lead,
			heading_muted,
			count => group_thousands(count),
			sent => group_thousands(c.sent),
			rate_pct,
			limit_pct,
			paused_until => c.paused_until.filter(|s| !s.is_empty()),
			fixes => if is_complaint { COMPLAINT_FIXES } else { BOUNCE_FIXES },
			dashboard_url => c.dashboard_url,
		},
		base_url: c.base_url,
	})
}

pub fn signin_detected(c: SigninDetectedContext, app_name: &str) -> View {
	View {
		preview: format!("New sign-in detected on your {app_name} account"),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "User"),
			email => c.email,
			location => c.location,
			time => c.time,
			browser => c.browser,
			device => c.device,
			ip_address => c.ip_address,
		},
		base_url: c.base_url,
	}
}

pub fn startup_approved(c: StartupApprovedContext, app_name: &str) -> View {
	let signup_step = match c.email.as_deref().filter(|e| !e.is_empty()) {
		Some(email) => {
			format!("Sign up with {email} so we can match your workspace to this approval.")
		}
		None => {
			"Sign up with the same email you applied with so we can match your workspace.".into()
		}
	};
	View {
		preview: format!("Your {app_name} for Startups application is approved."),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			company => c.company.unwrap_or_else(|| "your startup".into()),
			signup_step,
		},
		base_url: c.base_url,
	}
}

pub fn trial_ending(c: TrialEndingContext, app_name: &str) -> View {
	let plural = c.days_left != 1;
	View {
		preview: format!(
			"Your {app_name} trial ends in {} day{} — upgrade to keep access.",
			c.days_left,
			if plural { "s" } else { "" }
		),
		values: context! {
			first_name => first_name(c.full_name.as_deref(), "there"),
			days_left => c.days_left,
			plural,
			trial_end_date => c.trial_end_date,
			current_plan => c.current_plan,
			upgrade_url => c.upgrade_url,
		},
		base_url: c.base_url,
	}
}

pub fn welcome(c: WelcomeContext) -> View {
	View {
		preview: "Open-source email infrastructure. Deliverability is on us.".into(),
		values: context! {},
		base_url: c.base_url,
	}
}
