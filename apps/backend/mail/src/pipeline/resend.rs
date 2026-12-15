//! `resendEmailController` (`resend-email.controllers.ts`): rebuild the
//! body from the `email_log` row and send it again through the normal
//! pipeline.

use serde_json::Value;

use super::{SendContext, controller::send_email_controller, db};
use crate::{
	errors::{SendResult, email_log_not_found},
	models::{HeaderMap, OneOrMany, SendEmailBody, SendEmailResponse, Tag},
	state::AppState,
};

/// `resendEmailController({ emailId, ...ctx })`.
pub async fn resend_email_controller(
	state: &AppState,
	ctx: &SendContext,
	email_id: &str,
) -> SendResult<SendEmailResponse> {
	let organization_id = ctx.organization_id.as_str();
	tracing::info!(email_id, organization_id, "Initiating email resend process");

	let Some(row) = db::find_resend_source(&state.db, email_id, organization_id).await? else {
		tracing::warn!(email_id, organization_id, "Email log not found for resend");
		return Err(email_log_not_found(email_id).into());
	};

	let from = match row.from_name.as_deref().filter(|name| !name.is_empty()) {
		Some(name) => format!("{name} <{}>", row.from_email),
		None => row.from_email.clone(),
	};
	let tags: Vec<Tag> = json_or_default(row.tags)?;
	let body = SendEmailBody {
		from,
		to: OneOrMany::Many(json_or_default(row.to_emails)?),
		subject: row.subject,
		cc: row
			.cc_emails
			.filter(|v| !v.is_null())
			.map(json_or_default)
			.transpose()?
			.map(OneOrMany::Many),
		bcc: row
			.bcc_emails
			.filter(|v| !v.is_null())
			.map(json_or_default)
			.transpose()?
			.map(OneOrMany::Many),
		text: row.text_body,
		html: row.html_body,
		reply_to: row.reply_to.map(OneOrMany::One),
		scheduled_at: None,
		headers: row
			.headers
			.filter(|v| !v.is_null())
			.map(json_or_default::<HeaderMap>)
			.transpose()?,
		channel_id: None,
		attachments: None,
		tags: (!tags.is_empty()).then_some(tags),
		template: None,
		thread_id: None,
		idempotency_key: None,
	};

	let ctx = SendContext {
		// `apiKeyId || emailLogEntry.apikeyId || undefined`
		api_key_id: ctx
			.api_key_id
			.clone()
			.filter(|id| !id.is_empty())
			.or(row.apikey_id.filter(|id| !id.is_empty())),
		// `userId || emailLogEntry.userId || undefined`
		user_id: ctx
			.user_id
			.clone()
			.filter(|id| !id.is_empty())
			.or(row.user_id.filter(|id| !id.is_empty())),
		..ctx.clone()
	};
	Ok(send_email_controller(state, &ctx, body, None)
		.await?
		.response)
}

/// A JSON column as the type drizzle declared for it; JSON `null` is the
/// type's default (what the TS spread of `null ?? undefined` amounted to).
fn json_or_default<T: serde::de::DeserializeOwned + Default>(value: Value) -> SendResult<T> {
	if value.is_null() {
		return Ok(T::default());
	}
	serde_json::from_value(value)
		.map_err(|e| anyhow::anyhow!("email_log column has an unexpected shape: {e}").into())
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn json_columns_parse_in_key_order() {
		let headers: HeaderMap = json_or_default(json!({"X-B": "2", "X-A": "1"})).unwrap();
		assert_eq!(headers.0[0].0, "X-B");
		let list: Vec<String> = json_or_default(Value::Null).unwrap();
		assert!(list.is_empty());
		let tags: Vec<Tag> = json_or_default(json!([{"name": "a", "value": "b"}])).unwrap();
		assert_eq!(tags[0].name, "a");
	}
}
