//! `POST /v1/onboarding/dashboard`, called when the user clicks "Go to
//! Dashboard" after the onboarding test send.
//!
//! The platform transport logs the onboarding email (and its activity row)
//! under the platform organization. This moves them, or inserts them, under
//! the customer workspace and API key, so they show in `GET /v1/emails` and
//! `GET /v1/list`. The workspace is the API key's, not the session's active
//! organization (which may still be an older workspace).
//!
//! What can be claimed is narrow on purpose, since claiming moves an email
//! (body, raw message, IPs) between organizations:
//! - only emails the platform sent from `onboarding@<ONBOARDING_TEST_DOMAIN>`
//!   to the user's own address (`db::onboarding_candidates`);
//! - only from the organization they were found in (`db::claim_email_log`);
//! - only that email's activity rows, in that organization
//!   (`db::attribute_activity`).
//!
//! Without `ONBOARDING_TEST_DOMAIN` nothing is claimed.

use std::{collections::HashMap, sync::Once};

use axum::{
	Form, Json,
	body::Bytes,
	extract::{FromRequest, Multipart, Request, State},
	http::header,
};
use chrono::Utc;
use reloop_service::{ApiError, ApiResult, auth::Auth, auth::apikey::validate_api_key};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use crate::{
	app::AppState,
	db::{self, ActivityAttribution, NewOnboardingEmail, OnboardingClaim},
	errors,
	ingest::audit_log::{self, AuditLogEntry},
	js::iso_utc,
	models::OnboardingDashboardResponse,
	scope::{self, sender_address},
	validate,
};

const OBJECT: &str = "onboarding.dashboard";
/// The subject older onboarding sends were logged under.
const LEGACY_SUBJECT: &str = "Hello World!";
/// Form fields read from a multipart body before giving up on `apiKey`.
const MAX_FORM_FIELDS: usize = 16;

/// Matches the email service's `onboarding.constants.ts`.
pub fn test_subject(app_name: &str) -> String {
	format!("Your {app_name} account is ready to send")
}

pub fn test_text(app_name: &str) -> String {
	format!("This email confirms your {app_name} account can send.")
}

/// Attribute onboarding email log on Go to Dashboard
///
/// Session-authenticated. Body { apiKey }. Attributes onboarding email_log + activity_log to the API key's organizationId (not the session active org).
#[utoipa::path(
	post,
	path = "/v1/onboarding/dashboard",
	tags = ["Logs", "Onboarding"],
	operation_id = "postApiLogsV1OnboardingDashboard",
	request_body(
		content(
			(crate::models::OnboardingDashboardBody = "application/json"),
			(crate::models::OnboardingDashboardBody = "application/x-www-form-urlencoded"),
			(crate::models::OnboardingDashboardBody = "multipart/form-data"),
		)
	),
	responses(
		(status = 200, body = OnboardingDashboardResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 403, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn onboarding_dashboard(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: Request,
) -> ApiResult<Json<OnboardingDashboardResponse>> {
	scope::require_full_access(&state.db, &ctx, "the onboarding handoff").await?;
	let body = read_body(request).await?;
	let api_key = validate::onboarding_body(body.as_ref())?;
	let db = &state.db;

	let to = db::user_email(db, &ctx.user_id)
		.await
		.map_err(ApiError::internal)?
		.map(|email| email.trim().to_string())
		.filter(|email| !email.is_empty())
		.ok_or_else(errors::onboarding_no_email)?;

	let key = validate_api_key(&api_key, &state.credential_cache, db)
		.await
		.ok_or_else(errors::onboarding_invalid_api_key)?;
	let organization_id = key.organization_id;
	let apikey_id = key.api_key_id;

	if !db::is_member(db, &ctx.user_id, &organization_id)
		.await
		.map_err(ApiError::internal)?
	{
		return Err(errors::onboarding_foreign_api_key());
	}

	let response = |updated: bool, reason: Option<&'static str>, ids: Vec<String>| {
		OnboardingDashboardResponse {
			object: OBJECT,
			updated,
			reason,
			organization_id: organization_id.clone(),
			apikey_id: apikey_id.clone(),
			count: ids.len(),
			ids,
		}
	};
	let not_found = || response(false, Some("email_log_not_found"), Vec::new());

	let config = &state.config;
	let (Some(domain), Some(sender)) = (
		config.onboarding_test_domain.as_deref(),
		config.onboarding_sender(),
	) else {
		warn_onboarding_domain_unset();
		return Ok(Json(not_found()));
	};
	let claim = Claim {
		db,
		organization_id: &organization_id,
		apikey_id: &apikey_id,
		user_id: &ctx.user_id,
		to: &to,
		sender: &sender,
		domain,
		app_name: &config.app_name,
		environment: config.environment(),
	};

	match claim.run().await {
		Ok((ids, _)) if ids.is_empty() => {
			tracing::warn!(
				organization_id,
				"No onboarding email_log found or created on dashboard handoff"
			);
			Ok(Json(not_found()))
		}
		Ok((ids, updated_count)) => {
			tracing::info!(
				count = ids.len(),
				updated_count,
				organization_id,
				apikey_id,
				"Onboarding logs attributed to customer workspace"
			);
			Ok(Json(response(true, None, ids)))
		}
		Err(error) => {
			tracing::error!(error = %error, organization_id, "Failed to attribute onboarding email logs");
			Ok(Json(response(false, Some("update_failed"), Vec::new())))
		}
	}
}

fn warn_onboarding_domain_unset() {
	static WARNED: Once = Once::new();
	WARNED.call_once(|| {
		tracing::warn!(
			"ONBOARDING_TEST_DOMAIN is not set: the onboarding handoff claims no emails until it is"
		);
	});
}

/// The body as a JSON value, whichever way it was sent: JSON (with or
/// without a Content-Type), a URL-encoded form or a multipart form, as
/// Elysia parsed them. Form fields become string properties. `None` for any
/// other content type (a 422 from validation then); invalid JSON is a 400.
async fn read_body(request: Request) -> ApiResult<Option<Value>> {
	let content_type = request
		.headers()
		.get(header::CONTENT_TYPE)
		.and_then(|value| value.to_str().ok())
		.map(str::to_ascii_lowercase);
	match content_type.as_deref() {
		Some(form) if form.starts_with("application/x-www-form-urlencoded") => {
			let Form(fields) = Form::<HashMap<String, String>>::from_request(request, &())
				.await
				.map_err(|_| ApiError::malformed_body())?;
			Ok(Some(fields_object(fields)))
		}
		Some(form) if form.starts_with("multipart/form-data") => {
			let multipart = Multipart::from_request(request, &())
				.await
				.map_err(|_| ApiError::malformed_body())?;
			multipart_fields(multipart).await.map(Some)
		}
		declared => {
			let bytes = Bytes::from_request(request, &())
				.await
				.map_err(|_| ApiError::malformed_body())?;
			let is_json = match declared {
				Some(content_type) => content_type.contains("json"),
				None => !bytes.is_empty(),
			};
			if !is_json {
				return Ok(None);
			}
			serde_json::from_slice(&bytes)
				.map(Some)
				.map_err(|_| ApiError::malformed_body())
		}
	}
}

fn fields_object(fields: impl IntoIterator<Item = (String, String)>) -> Value {
	Value::Object(
		fields
			.into_iter()
			.map(|(name, value)| (name, Value::String(value)))
			.collect::<Map<_, _>>(),
	)
}

/// The text fields of a multipart body (files are skipped), up to
/// [`MAX_FORM_FIELDS`].
async fn multipart_fields(mut multipart: Multipart) -> ApiResult<Value> {
	let mut fields = Vec::new();
	while fields.len() < MAX_FORM_FIELDS {
		let field = multipart
			.next_field()
			.await
			.map_err(|_| ApiError::malformed_body())?;
		let Some(field) = field else { break };
		let Some(name) = field.name().map(str::to_string) else {
			continue;
		};
		if field.file_name().is_some() {
			continue;
		}
		let value = field.text().await.map_err(|_| ApiError::malformed_body())?;
		fields.push((name, value));
	}
	Ok(fields_object(fields))
}

struct Claim<'a> {
	db: &'a PgPool,
	organization_id: &'a str,
	apikey_id: &'a str,
	user_id: &'a str,
	to: &'a str,
	/// `onboarding@<domain>`, lowercase.
	sender: &'a str,
	/// `ONBOARDING_TEST_DOMAIN`.
	domain: &'a str,
	app_name: &'a str,
	environment: &'static str,
}

impl Claim<'_> {
	/// The attributed email ids and how many emails were moved or created.
	async fn run(&self) -> sqlx::Result<(Vec<String>, usize)> {
		let subject = test_subject(self.app_name);
		let subjects = [subject.clone(), LEGACY_SUBJECT.to_string()];
		let candidates = db::onboarding_candidates(
			self.db,
			&OnboardingClaim {
				subjects: &subjects,
				sender: self.sender,
				to: self.to,
				user_id: self.user_id,
				organization_id: self.organization_id,
			},
		)
		.await?;

		let mut ids = Vec::new();
		let mut updated = 0;
		for (id, from_org, key, from_email, subject) in candidates {
			let owned = from_org == self.organization_id && key.as_deref() == Some(self.apikey_id);
			if !owned {
				let moved = db::claim_email_log(
					self.db,
					&id,
					&from_org,
					self.organization_id,
					self.apikey_id,
					self.user_id,
				)
				.await?;
				if !moved {
					// Claimed by a concurrent request in between.
					continue;
				}
				updated += 1;
			}
			self.ensure_activity(&id, &from_org, sender_address(&from_email), &subject)
				.await?;
			ids.push(id);
		}

		if ids.is_empty() {
			match self.insert_email(&subject).await? {
				Some(id) => {
					updated += 1;
					self.ensure_activity(&id, self.organization_id, self.sender, &subject)
						.await?;
					ids.push(id);
				}
				None => tracing::warn!(
					domain = self.domain,
					organization_id = self.organization_id,
					"Onboarding domain row missing — skip customer email_log insert"
				),
			}
		}
		Ok((ids, updated))
	}

	/// Moves the email's activity rows from `claimed_from` to the customer,
	/// or logs a new one.
	async fn ensure_activity(
		&self,
		email_log_id: &str,
		claimed_from: &str,
		from: &str,
		subject: &str,
	) -> sqlx::Result<()> {
		let text = test_text(self.app_name);
		let request_body = json!({
			"from": from,
			"to": self.to,
			"subject": subject,
			"text": text,
			"html": text,
		});
		let metadata = json!({
			"id": email_log_id,
			"status": "sent",
			"success": true,
			"messageId": email_log_id,
			"timestamp": iso_utc(Utc::now()),
			"email_log_id": email_log_id,
		});
		let request_details = json!({
			"endpoint": "/api/mail/v1/send",
			"method": "POST",
			"statusCode": 200,
			"requestBody": request_body,
		});
		let updated = db::attribute_activity(
			self.db,
			email_log_id,
			&ActivityAttribution {
				claimed_from,
				organization_id: self.organization_id,
				user_id: self.user_id,
				apikey_id: self.apikey_id,
				request_body: &request_body,
				request_details: &request_details,
				metadata: &metadata,
			},
		)
		.await?;
		if updated > 0 {
			return Ok(());
		}
		// Like `insertAuditLog`, a failed insert is logged, not raised.
		let entry = AuditLogEntry {
			event: "email.sent".into(),
			level: "info".into(),
			service: "mail".into(),
			action: "sent".into(),
			actor_type: "api_key".into(),
			actor_id: Some(self.apikey_id.to_string()),
			resource_type: "email".into(),
			resource_id: Some(email_log_id.to_string()),
			organization_id: Some(self.organization_id.to_string()),
			user_id: Some(self.user_id.to_string()),
			status_code: Some(200),
			metadata,
			request_body: Some(request_body),
			request_details: Some(request_details),
			environment: Some(self.environment.to_string()),
			..Default::default()
		};
		if let Err(error) = audit_log::insert(self.db, entry, self.environment).await {
			tracing::error!(error = %format!("{error:#}"), email_log_id, "Failed to insert onboarding audit log");
		}
		Ok(())
	}

	/// Logs the onboarding email under the customer when the platform never
	/// logged one; `None` without the onboarding domain's row.
	async fn insert_email(&self, subject: &str) -> sqlx::Result<Option<String>> {
		let Some(domain_id) = db::domain_id_by_name(self.db, self.domain).await? else {
			return Ok(None);
		};
		let text = test_text(self.app_name);
		let id = format!("eml_{}", cuid2::create_id());
		let message_id = format!(
			"msg_onboarding_{}_{}",
			Utc::now().timestamp_millis(),
			base36(rand::random::<u64>())
		);
		let inserted = db::insert_onboarding_email(
			self.db,
			&NewOnboardingEmail {
				id: &id,
				message_id: &message_id,
				organization_id: self.organization_id,
				domain_id: &domain_id,
				user_id: self.user_id,
				apikey_id: self.apikey_id,
				from_email: self.sender,
				// The email service sends as `<appName> <onboarding@...>`.
				from_name: self.app_name,
				to: self.to,
				subject,
				text: &text,
				// UTF-16 length * 2, as the TypeScript service computed it.
				size: (text.encode_utf16().count() * 2) as i64,
			},
		)
		.await?;
		Ok(Some(inserted))
	}
}

/// Lowercase base 36, like `Math.random().toString(36).slice(2)`.
fn base36(mut value: u64) -> String {
	const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
	let mut out = Vec::new();
	loop {
		out.push(DIGITS[(value % 36) as usize]);
		value /= 36;
		if value == 0 {
			break;
		}
	}
	out.reverse();
	String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn subjects_follow_the_app_name() {
		assert_eq!(
			test_subject("Reloop"),
			"Your Reloop account is ready to send"
		);
		assert_eq!(
			test_text("Reloop"),
			"This email confirms your Reloop account can send."
		);
	}

	#[test]
	fn base36_digits() {
		assert_eq!(base36(0), "0");
		assert_eq!(base36(35), "z");
		assert_eq!(base36(36), "10");
	}

	fn request(content_type: Option<&str>, body: &'static str) -> Request {
		let mut builder = Request::builder().method("POST").uri("/");
		if let Some(content_type) = content_type {
			builder = builder.header(header::CONTENT_TYPE, content_type);
		}
		builder.body(axum::body::Body::from(body)).unwrap()
	}

	#[tokio::test]
	async fn reads_json_forms_and_multipart_like_elysia() {
		let expected = Some(json!({"apiKey": "rl_x"}));
		for (content_type, body) in [
			(Some("application/json"), r#"{"apiKey":"rl_x"}"#),
			(None, r#"{"apiKey":"rl_x"}"#),
			(
				Some("application/x-www-form-urlencoded; charset=utf-8"),
				"apiKey=rl_x",
			),
			(
				Some("multipart/form-data; boundary=XyZ"),
				"--XyZ\r\nContent-Disposition: form-data; name=\"apiKey\"\r\n\r\nrl_x\r\n--XyZ--\r\n",
			),
		] {
			assert_eq!(
				read_body(request(content_type, body)).await.unwrap(),
				expected,
				"{content_type:?}"
			);
		}
		assert_eq!(
			read_body(request(Some("text/plain"), "x")).await.unwrap(),
			None
		);
		assert_eq!(read_body(request(None, "")).await.unwrap(), None);
		assert_eq!(
			read_body(request(Some("application/json"), "{nope"))
				.await
				.unwrap_err()
				.status,
			400
		);
	}
}
