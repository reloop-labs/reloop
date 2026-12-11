//! `api_key.created`, published by the `api-key` service: a security notice
//! to the key's creator. Everything shown comes from the database.

use super::Ctx;
use crate::{
	db,
	errors::{Outcome, Skip, skip},
	format::utc_naive,
	models::{ApiKeyCreated, present},
	render::{Template, contexts::ApiKeyCreatedContext},
	subjects::{API_KEY_CREATED, queues},
	worker::Route,
};

pub fn routes(ctx: &Ctx) -> Vec<Route> {
	vec![Route::with_default_timeout(
		API_KEY_CREATED,
		queues::API_KEY,
		ctx.clone(),
		api_key_created,
	)]
}

async fn api_key_created(ctx: Ctx, payload: ApiKeyCreated) -> anyhow::Result<Outcome> {
	let Some(api_key_id) = present(&payload.api_key_id) else {
		return skip(Skip::InvalidPayload("api_key_id"));
	};
	let Some(key) = db::api_key_with_user(&ctx.db, api_key_id).await? else {
		return skip(Skip::NotFound("API key or its user"));
	};
	// The payload's organization must be the key's.
	if let (Some(claimed), Some(actual)) = (
		present(&payload.organization_id),
		key.organization_id.as_deref(),
	) && claimed != actual
	{
		return skip(Skip::NotFound("API key in this organization"));
	}
	if !reloop_service::mail::is_plain_address(key.user_email.trim()) {
		return skip(Skip::InvalidPayload("user email"));
	}
	let key_name = key
		.name
		.as_deref()
		.filter(|n| !n.is_empty())
		.unwrap_or("Unnamed Key");
	let context = ApiKeyCreatedContext {
		full_name: Some(
			Some(key.user_name.as_str())
				.filter(|n| !n.is_empty())
				.unwrap_or("User")
				.to_string(),
		),
		key_name: key_name.to_string(),
		key_prefix: key
			.prefix
			.clone()
			.filter(|p| !p.is_empty())
			.unwrap_or_else(|| "re_live_".into()),
		created_at: utc_naive(key.created_at),
		ip_address: "Unknown".into(),
		location: "Unknown".into(),
		manage_keys_url: ctx.url("/dashboard/api-keys"),
		base_url: ctx.config.base_url.clone(),
	};
	ctx.deliver(
		Template::ApiKeyCreated,
		&context,
		"security",
		&ctx.app_name,
		&key.user_email,
		format!("A new API key \"{key_name}\" was created"),
	)
	.await?;
	Ok(Outcome::Sent(1))
}
