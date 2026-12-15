//! `GET /v1/transactions`.

use axum::{Json, extract::State};
use reloop_service::{ApiResult, auth::Auth};

use crate::models::credits::TransactionItem;
use crate::{db::credits as db, errors, state::AppState};

/// List credit ledger entries
///
/// Retrieves the credit transactions ledger history for the authenticated user's organization
#[utoipa::path(
	get,
	path = "/v1/transactions",
	tag = "Credits",
	operation_id = "getApiCreditsV1Transactions",
	responses(
		(status = 200, body = Vec<TransactionItem>),
		(status = 401, body = reloop_service::error::ApiErrorBody),
	),
	security(("apiKey" = []), ("cookieAuth" = []))
)]
pub async fn list_transactions(
	State(state): State<AppState>,
	Auth(ctx): Auth,
) -> ApiResult<Json<Vec<TransactionItem>>> {
	let organization_id = ctx.organization_id.as_deref().unwrap_or_default();
	let rows = db::list_ledger(&state.db, organization_id)
		.await
		.map_err(errors::database_error)?;
	Ok(Json(rows.into_iter().map(TransactionItem::from).collect()))
}
