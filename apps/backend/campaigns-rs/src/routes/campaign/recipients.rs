//! `GET /v1/{id}/recipients`: a campaign's recipients with their delivery
//! category, the per-category counts and the clicked links.

use std::sync::LazyLock;

use axum::{
	extract::{Path, Query, State, rejection::QueryRejection},
	response::Response,
};
use regex::Regex;
use reloop_service::{
	ApiError, ApiResult,
	auth::{Auth, AuthContext},
	pagination::{decode_cursor, encode_cursor},
};

use super::{Call, caller_scope, require_campaign};
use crate::{
	audit::RequestInfo,
	db::{self, RecipientFilter},
	errors,
	models::{
		CampaignRow, RecipientCounts, RecipientListResponse, RecipientListRow, RecipientResponse,
		iso,
	},
	state::AppState,
	validate::{self, RecipientParams, RecipientQuery},
};

static COMPLAINT_ERROR: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)spam|complaint|feedback").unwrap());
static BOUNCE_ERROR: LazyLock<Regex> =
	LazyLock::new(|| Regex::new(r"(?i)bounce|oob|expiration").unwrap());

/// List campaign recipients
///
/// Lists a campaign's recipients with their send status and delivery category (unsubscribed, bounced, suppressed, blocked, complained, clicked), per-category counts for the whole campaign, and the clicked links. Filter by status, category or a search on email and contact name. The clicked category is ordered by click count and paginates by page only.
#[utoipa::path(
	get,
	path = "/v1/{id}/recipients",
	tag = "Campaigns",
	operation_id = "getApiCampaignsV1ByIdRecipients",
	params(
		("id" = String, Path, description = "Campaign ID"),
		crate::models::ListRecipientsQueryDoc,
	),
	responses(
		(status = 200, body = RecipientListResponse),
		(status = 400, body = reloop_service::error::ApiErrorBody),
		(status = 401, body = reloop_service::error::ApiErrorBody),
		(status = 404, body = reloop_service::error::ApiErrorBody),
		(status = 422, body = reloop_service::error::ApiErrorBody),
		(status = 500, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []))
)]
pub async fn list_recipients(
	State(state): State<AppState>,
	Auth(ctx): Auth,
	request: RequestInfo,
	Path(id): Path<String>,
	params: Result<Query<RecipientParams>, QueryRejection>,
) -> Response {
	let call = Call::new(&state, &ctx, request);
	let result = async {
		let Ok(Query(params)) = params else {
			return Err(ApiError::validation("query", Vec::new()));
		};
		let query = validate::recipient_query(params)?;
		list(&state, &ctx, &id, query).await
	}
	.await;
	call.respond(result)
}

async fn list(
	state: &AppState,
	ctx: &AuthContext,
	id: &str,
	query: RecipientQuery,
) -> ApiResult<RecipientListResponse> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	// The clicked tab sorts by click count, which a createdAt cursor can't page.
	let sorts_by_created_at = query.category.as_deref() != Some("clicked");
	if query.cursor.is_some() && !sorts_by_created_at {
		return Err(errors::cursor_with_clicked());
	}
	let scope = caller_scope(state, ctx).await?;
	let campaign = require_campaign(&state.db, id, organization_id, &scope).await?;
	let after = query.cursor.as_deref().map(decode_cursor).transpose()?;
	let offset = match after {
		Some(_) => 0,
		None => (query.page - 1).saturating_mul(query.limit),
	};
	let filter = RecipientFilter {
		campaign_id: &campaign.id,
		organization_id,
		status: query.status.as_deref(),
		category: query.category.as_deref(),
		search: query.search.as_deref(),
	};
	let (mut rows, total, counts, links) = tokio::try_join!(
		db::list_recipients(&state.db, &filter, after.as_ref(), query.limit + 1, offset),
		db::count_recipients(&state.db, &filter),
		db::recipient_counts(&state.db, &campaign.id, organization_id),
		db::clicked_links(
			&state.db,
			&campaign.id,
			organization_id,
			query.search.as_deref()
		),
	)
	.map_err(ApiError::internal)?;
	let has_more = rows.len() as i64 > query.limit;
	rows.truncate(query.limit as usize);
	let next_cursor = match rows.last() {
		Some(last) if has_more && sorts_by_created_at => {
			Some(encode_cursor(last.created_at, &last.id))
		}
		_ => None,
	};
	Ok(RecipientListResponse {
		recipients: rows
			.iter()
			.map(|row| recipient_response(row, query.category.as_deref()))
			.collect(),
		links,
		total,
		page: query.page,
		limit: query.limit,
		has_more,
		next_cursor,
		counts: counts_response(counts, &campaign),
	})
}

/// The row's badge. In this order: complaints first (a spam complaint is
/// also a suppression reason), then unsubscribes, suppressions, manual
/// blocks and bounces.
pub fn recipient_category(row: &RecipientListRow, requested: Option<&str>) -> Option<&'static str> {
	if requested == Some("clicked") {
		return Some("clicked");
	}
	let error = row.error.as_deref();
	let suppression = row.contact_suppression_reason.as_deref();
	let contact_status = row.contact_status.as_deref();
	let skip_reason = row.skip_reason.as_deref();
	let log_status = row.email_log_status.as_deref();
	if log_status == Some("spam")
		|| suppression == Some("spam_complaint")
		|| error.is_some_and(|e| COMPLAINT_ERROR.is_match(e))
	{
		Some("complained")
	} else if skip_reason == Some("unsubscribed") || contact_status == Some("unsubscribed") {
		Some("unsubscribed")
	} else if skip_reason == Some("suppressed") || suppression.is_some_and(|s| !s.is_empty()) {
		Some("suppressed")
	} else if skip_reason == Some("blocked") || contact_status == Some("blocked") {
		Some("blocked")
	} else if log_status == Some("bounced")
		|| row.status == "failed"
		|| error.is_some_and(|e| BOUNCE_ERROR.is_match(e))
	{
		Some("bounced")
	} else {
		None
	}
}

/// `toRecipientResponse` with the joined extras.
pub fn recipient_response(row: &RecipientListRow, requested: Option<&str>) -> RecipientResponse {
	let contact_name = [
		row.contact_first_name.as_deref(),
		row.contact_last_name.as_deref(),
	]
	.into_iter()
	.flatten()
	.filter(|part| !part.is_empty())
	.collect::<Vec<_>>()
	.join(" ")
	.trim()
	.to_string();
	let events = i64::from(row.click_count);
	let unique_links = i64::from(row.unique_click_count);
	// A click recorded on the row counts even when its event is gone.
	let has_clicked = row.clicked_at.is_some() || events > 0;
	RecipientResponse {
		id: row.id.clone(),
		email: row.email.clone(),
		contact_id: row.contact_id.clone(),
		status: row.status.clone(),
		skip_reason: row.skip_reason.clone(),
		email_log_id: row.email_log_id.clone(),
		error: row.error.clone(),
		category: recipient_category(row, requested).map(str::to_string),
		contact_name: Some(contact_name).filter(|n| !n.is_empty()),
		opened_at: row.opened_at.map(iso),
		clicked_at: row.clicked_at.map(iso),
		click_count: Some(if has_clicked { events.max(1) } else { events }),
		unique_click_count: Some(if has_clicked {
			unique_links.max(1)
		} else {
			unique_links
		}),
		updated_at: Some(iso(row.updated_at)),
	}
}

/// The counts as the TS controller reported them, minus its invented
/// numbers: `clicked` is the campaign's unique-click counter when it has one
/// (else the recipients with a click), `bounced` at least the campaign's
/// failed count, and `clickedTotal` the real number of click events (TS
/// inflated it to 1.5 × clicked and redistributed the link counts to match;
/// porting plan §5.11).
pub fn counts_response(counts: RecipientCounts, campaign: &CampaignRow) -> RecipientCounts {
	let clicked_counter = i64::from(campaign.clicked_count);
	RecipientCounts {
		bounced: counts.bounced.max(i64::from(campaign.failed_count)),
		clicked: if clicked_counter > 0 {
			clicked_counter
		} else {
			counts.clicked
		},
		..counts
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn row() -> RecipientListRow {
		crate::tests::support::recipient_row()
	}

	#[test]
	fn categories_follow_the_ts_precedence() {
		let mut r = row();
		assert_eq!(recipient_category(&r, None), None);
		assert_eq!(recipient_category(&r, Some("clicked")), Some("clicked"));

		r.status = "failed".into();
		assert_eq!(recipient_category(&r, None), Some("bounced"));
		r.contact_status = Some("blocked".into());
		assert_eq!(recipient_category(&r, None), Some("blocked"));
		r.contact_suppression_reason = Some("hard_bounce".into());
		assert_eq!(recipient_category(&r, None), Some("suppressed"));
		r.skip_reason = Some("unsubscribed".into());
		assert_eq!(recipient_category(&r, None), Some("unsubscribed"));
		r.error = Some("550 Feedback loop report".into());
		assert_eq!(recipient_category(&r, None), Some("complained"));

		let mut r = row();
		r.contact_suppression_reason = Some("spam_complaint".into());
		assert_eq!(recipient_category(&r, None), Some("complained"));
		let mut r = row();
		r.error = Some("OOB: mailbox gone".into());
		assert_eq!(recipient_category(&r, None), Some("bounced"));
		let mut r = row();
		r.email_log_status = Some("bounced".into());
		assert_eq!(recipient_category(&r, None), Some("bounced"));
	}

	#[test]
	fn response_names_and_click_floors() {
		let mut r = row();
		let response = recipient_response(&r, None);
		assert_eq!(response.contact_name, None);
		assert_eq!(response.click_count, Some(0));
		assert_eq!(response.unique_click_count, Some(0));
		assert_eq!(
			response.updated_at.as_deref(),
			Some("2030-01-02T03:04:05.000Z")
		);

		r.contact_first_name = Some("Ada".into());
		r.contact_last_name = Some(String::new());
		r.clicked_at = r.created_at.into();
		let response = recipient_response(&r, None);
		assert_eq!(response.contact_name.as_deref(), Some("Ada"));
		assert_eq!(response.click_count, Some(1));
		assert_eq!(response.unique_click_count, Some(1));

		r.contact_last_name = Some("Lovelace".into());
		r.click_count = 5;
		r.unique_click_count = 2;
		let response = recipient_response(&r, None);
		assert_eq!(response.contact_name.as_deref(), Some("Ada Lovelace"));
		assert_eq!(response.click_count, Some(5));
		assert_eq!(response.unique_click_count, Some(2));
	}

	#[test]
	fn response_json_omits_absent_fields() {
		let json = serde_json::to_value(recipient_response(&row(), None)).unwrap();
		assert_eq!(
			json,
			serde_json::json!({
				"id": "crcp_1",
				"email": "a@x.test",
				"status": "pending",
				"clickCount": 0,
				"uniqueClickCount": 0,
				"updatedAt": "2030-01-02T03:04:05.000Z",
			})
		);
	}

	#[test]
	fn counts_use_the_campaign_counters_without_inventing_clicks() {
		let mut campaign = crate::tests::support::campaign_row();
		let counts = RecipientCounts {
			bounced: 1,
			clicked: 2,
			clicked_total: 3,
			..Default::default()
		};
		let same = counts_response(counts.clone(), &campaign);
		assert_eq!(same, counts);
		campaign.failed_count = 4;
		campaign.clicked_count = 10;
		let adjusted = counts_response(counts, &campaign);
		assert_eq!(
			(adjusted.bounced, adjusted.clicked, adjusted.clicked_total),
			(4, 10, 3)
		);
	}
}
