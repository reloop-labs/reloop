//! `user.created` (welcome), `otp.requested` (sign-in path) and
//! `signin.detected`, published by `packages/auth`.

use chrono::Utc;

use super::{Ctx, address};
use crate::{
	dedup::{claim_once, claim_otp, release},
	errors::{Outcome, Skip, skip},
	format::utc_datetime,
	models::{OtpRequested, SigninDetected, UserCreated, present},
	render::{
		Template,
		contexts::{OtpContext, SigninDetectedContext, WelcomeContext},
	},
	subjects::{OTP_REQUESTED, SIGNIN_DETECTED, USER_CREATED, queues},
	ua,
	worker::Route,
};

/// Dedup window of all three (seconds).
const DEDUP_TTL: u64 = 60;
/// Longest OTP accepted; ours are 6 digits.
const MAX_OTP_LENGTH: usize = 64;

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![
		Route::with_default_timeout(USER_CREATED, queues::AUTH, ctx.clone(), welcome),
		Route::with_default_timeout(OTP_REQUESTED, queues::AUTH, ctx.clone(), otp),
		Route::with_default_timeout(SIGNIN_DETECTED, queues::AUTH, ctx.clone(), signin_detected),
	]
}

async fn welcome(ctx: Ctx, payload: UserCreated) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.email) else {
		return skip(Skip::InvalidPayload("email"));
	};
	let key = format!(
		"email:welcome:{}",
		payload.email.as_deref().unwrap_or_default()
	);
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let context = WelcomeContext {
		full_name: Some(present(&payload.name).unwrap_or("User").to_string()),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::Welcome,
			&context,
			"onboarding",
			&ctx.app_name,
			to,
			format!("Welcome to {}!", ctx.app_name),
		)
		.await;
	if sent.is_err() {
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}

pub fn otp_subject(kind: &str, app_name: &str) -> String {
	match kind {
		"forget-password" => "Your password reset code".to_string(),
		"email-verification" => "Your email verification code".to_string(),
		_ => format!("Your {app_name} verification code"),
	}
}

async fn otp(ctx: Ctx, payload: OtpRequested) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.email) else {
		return skip(Skip::InvalidPayload("email"));
	};
	// The code exactly as published: never trimmed or parsed, so "012345"
	// keeps its leading zero.
	let code = payload.otp.as_deref().unwrap_or_default();
	if code.trim().is_empty() || code.len() > MAX_OTP_LENGTH || code.chars().any(char::is_control) {
		return skip(Skip::InvalidPayload("otp"));
	}
	let kind = payload.kind.as_deref().unwrap_or_default();
	// One key per (email, type), holding a hash of the code.
	let key = format!(
		"email:otp:{}:{}",
		payload.email.as_deref().unwrap_or_default(),
		payload.kind.as_deref().unwrap_or("undefined")
	);
	if !claim_otp(&ctx.cache, &key, code, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let context = OtpContext {
		otp: code.to_string(),
		email: to.to_string(),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::Otp,
			&context,
			"auth",
			&ctx.app_name,
			to,
			otp_subject(kind, &ctx.app_name),
		)
		.await;
	if sent.is_err() {
		// Free the slot so the user's "resend code" can go through.
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}

async fn signin_detected(ctx: Ctx, payload: SigninDetected) -> anyhow::Result<Outcome> {
	let Some(to) = address(&payload.email) else {
		return skip(Skip::InvalidPayload("email"));
	};
	let key = format!(
		"email:signin:{}",
		payload.email.as_deref().unwrap_or_default()
	);
	if !claim_once(&ctx.cache, &key, DEDUP_TTL).await {
		return skip(Skip::Duplicate);
	}
	let client = ua::describe(payload.browser.as_deref().unwrap_or_default());
	let context = SigninDetectedContext {
		full_name: present(&payload.full_name).map(str::to_string),
		email: to.to_string(),
		location: payload.location.clone().unwrap_or_default(),
		time: utc_datetime(Utc::now()),
		browser: client.browser,
		device: client.device,
		ip_address: payload.ip.clone().unwrap_or_default(),
		base_url: ctx.config.base_url.clone(),
	};
	let sent = ctx
		.deliver(
			Template::SigninDetected,
			&context,
			"security",
			&format!("{} Security", ctx.app_name),
			to,
			"New sign-in detected on your account".to_string(),
		)
		.await;
	if sent.is_err() {
		release(&ctx.cache, &key).await;
	}
	sent.map(|()| Outcome::Sent(1))
}

#[cfg(test)]
mod tests {
	use std::sync::Arc;

	use super::*;
	use crate::subscribers::tests::{FakeMailer, context};

	#[test]
	fn otp_subjects() {
		assert_eq!(
			otp_subject("forget-password", "Reloop"),
			"Your password reset code"
		);
		assert_eq!(
			otp_subject("email-verification", "Reloop"),
			"Your email verification code"
		);
		assert_eq!(
			otp_subject("sign-in", "Reloop"),
			"Your Reloop verification code"
		);
		assert_eq!(otp_subject("", "Acme"), "Your Acme verification code");
	}

	#[tokio::test]
	async fn invalid_payloads_are_skipped_before_touching_redis() {
		let mailer = Arc::new(FakeMailer::default());
		let ctx = context(mailer.clone());
		let no_email = OtpRequested {
			otp: Some("123456".into()),
			..Default::default()
		};
		assert_eq!(
			otp(ctx.clone(), no_email).await.unwrap(),
			Outcome::Skipped(Skip::InvalidPayload("email"))
		);
		let injected = OtpRequested {
			email: Some("a@b.c>, evil@x.y".into()),
			otp: Some("1".into()),
			..Default::default()
		};
		assert_eq!(
			otp(ctx.clone(), injected).await.unwrap(),
			Outcome::Skipped(Skip::InvalidPayload("email"))
		);
		let no_code = OtpRequested {
			email: Some("a@b.c".into()),
			otp: Some(" ".into()),
			..Default::default()
		};
		assert_eq!(
			otp(ctx, no_code).await.unwrap(),
			Outcome::Skipped(Skip::InvalidPayload("otp"))
		);
		assert!(mailer.sent.lock().unwrap().is_empty());
	}
}
