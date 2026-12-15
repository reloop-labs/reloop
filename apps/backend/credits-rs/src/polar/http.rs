//! Polar REST client, port of `lib/polar-http.ts`.
//!
//! Built on `reloop_service::http` (shared User-Agent, 10 s timeout; TLS
//! checks skipped only with an explicit `NODE_ENV=development`). Every call
//! sends `authorization: Bearer <token>` and `accept: application/json`.
//! Neither the token nor full response bodies are ever logged: a failed call
//! is a [`PolarError::Http`] whose `Display` is only status and path, and
//! whose body is kept (truncated) for classification.
//!
//! The payload parsers and body builders are pure functions so the TS tests
//! port as unit tests.

use std::sync::Arc;

use reqwest::Method;
use serde_json::{Map, Value, json};

use super::{
	CheckoutInput, PolarBilling, PolarCheckout, PolarCustomer, PolarError, PolarPortal,
	PolarProductRef, PolarResult,
};
use crate::config::Config;

/// How much of an error body is kept: enough to classify it
/// ("Customer does not exist"), bounded so a huge body is not held.
const ERROR_BODY_LIMIT: usize = 2_000;
/// Product listing stops here even if Polar keeps reporting more pages.
/// The TS looped until an empty page, forever on a bad `max_page`.
const MAX_PRODUCT_PAGES: u32 = 50;
/// Meter events per ingest request.
const INGEST_BATCH: i64 = 1_000;

#[derive(Clone)]
pub struct PolarHttp {
	pub(crate) http: reqwest::Client,
	/// `https://api.polar.sh` or `https://sandbox-api.polar.sh`.
	pub(crate) base_url: String,
	pub(crate) access_token: Arc<str>,
	pub(crate) enabled: bool,
}

impl PolarHttp {
	pub fn new(config: &Config, http: reqwest::Client) -> Self {
		Self {
			http,
			base_url: config.polar_server.api_base().to_string(),
			access_token: Arc::from(config.polar_access_token.as_str()),
			enabled: config.polar_enabled(),
		}
	}

	/// `polarRequest`: status and body (JSON when it parses, else the text).
	async fn request(
		&self,
		method: Method,
		path: &str,
		body: Option<&Value>,
	) -> PolarResult<(u16, Value)> {
		let mut request = self
			.http
			.request(method, format!("{}{path}", self.base_url))
			.bearer_auth(&*self.access_token)
			.header(reqwest::header::ACCEPT, "application/json");
		if let Some(body) = body {
			request = request.json(body);
		}
		let response = request
			.send()
			.await
			.map_err(|e| PolarError::Other(anyhow::anyhow!("Polar request {path} failed: {e}")))?;
		let status = response.status().as_u16();
		let text = response.text().await.map_err(|e| {
			PolarError::Other(anyhow::anyhow!("Polar response {path} unreadable: {e}"))
		})?;
		Ok((status, parse_body(&text)))
	}

	/// `polarJson`: the body, or [`PolarError::Http`] for a 4xx/5xx.
	async fn json(&self, method: Method, path: &str, body: Option<&Value>) -> PolarResult<Value> {
		let (status, json) = self.request(method, path, body).await?;
		if status >= 400 {
			return Err(http_error(status, path, &json));
		}
		Ok(json)
	}

	/// `polarJsonOrNotFound`: `None` for a 404.
	async fn json_or_not_found(&self, path: &str) -> PolarResult<Option<Value>> {
		let (status, json) = self.request(Method::GET, path, None).await?;
		if status == 404 {
			return Ok(None);
		}
		if status >= 400 {
			return Err(http_error(status, path, &json));
		}
		Ok(Some(json))
	}

	async fn list_products_by_kind(&self, recurring: bool) -> PolarResult<Vec<PolarProductRef>> {
		let mut products = Vec::new();
		let mut page: u32 = 1;
		loop {
			let path = format!(
				"/v1/products/?is_archived=false&is_recurring={recurring}&limit=100&page={page}"
			);
			let payload = self.json(Method::GET, &path, None).await?;
			let items = parse_product_refs(&payload);
			let empty = items.is_empty();
			products.extend(items);
			let max_page = pagination_max_page(&payload).unwrap_or(u64::from(page));
			if empty || u64::from(page) >= max_page || page >= MAX_PRODUCT_PAGES {
				break;
			}
			page += 1;
		}
		Ok(products)
	}

	/// `getPolarCustomerByExternalId`.
	async fn customer_by_external_id(
		&self,
		external_id: &str,
	) -> PolarResult<Option<PolarCustomer>> {
		let path = format!("/v1/customers/external/{}", encode_component(external_id));
		match self.json_or_not_found(&path).await? {
			Some(payload) => parse_customer(&payload).map(Some),
			None => Ok(None),
		}
	}

	/// `getPolarOwnerMemberId`: the team owner, else any member.
	async fn owner_member_id(&self, customer_id: &str) -> PolarResult<Option<String>> {
		let base = format!("/v1/customers/{}/members", encode_component(customer_id));
		let owners = self
			.json_or_not_found(&format!("{base}?role=owner&limit=10"))
			.await?;
		if let Some(id) = owners.as_ref().and_then(parse_owner_member_id) {
			return Ok(Some(id));
		}
		let members = self.json_or_not_found(&format!("{base}?limit=10")).await?;
		Ok(members.as_ref().and_then(parse_owner_member_id))
	}
}

impl PolarBilling for PolarHttp {
	fn enabled(&self) -> bool {
		self.enabled
	}

	async fn list_products(&self) -> PolarResult<Vec<PolarProductRef>> {
		self.list_products_by_kind(true).await
	}

	async fn list_one_time_products(&self) -> PolarResult<Vec<PolarProductRef>> {
		self.list_products_by_kind(false).await
	}

	async fn create_or_get_customer(
		&self,
		external_id: &str,
		email: &str,
		name: &str,
	) -> PolarResult<PolarCustomer> {
		if let Some(customer) = self.customer_by_external_id(external_id).await? {
			return Ok(customer);
		}
		let body = team_customer_create_body(external_id, email, name);
		let payload = self
			.json(Method::POST, "/v1/customers/", Some(&body))
			.await?;
		parse_customer(&payload)
	}

	async fn create_checkout(&self, input: &CheckoutInput) -> PolarResult<PolarCheckout> {
		let body = checkout_body(input);
		let payload = self
			.json(Method::POST, "/v1/checkouts/", Some(&body))
			.await?;
		parse_checkout(&payload)
	}

	async fn create_customer_portal(&self, customer_id: &str) -> PolarResult<PolarPortal> {
		let mut body = json!({ "customer_id": customer_id });
		if let Some(member_id) = self.owner_member_id(customer_id).await? {
			body["member_id"] = Value::String(member_id);
		}
		let payload = self
			.json(Method::POST, "/v1/customer-sessions/", Some(&body))
			.await?;
		parse_portal(&payload)
	}

	async fn update_subscription(
		&self,
		subscription_id: &str,
		product_id: &str,
	) -> PolarResult<String> {
		let path = format!("/v1/subscriptions/{}", encode_component(subscription_id));
		let body = subscription_update_body(product_id);
		let payload = self.json(Method::PATCH, &path, Some(&body)).await?;
		non_empty_str(payload.get("id"))
			.map(str::to_string)
			.ok_or_else(|| other("Polar subscription update did not return an id"))
	}

	async fn ingest_email_events(
		&self,
		external_customer_id: &str,
		count: i64,
		idempotency_key: &str,
	) -> PolarResult<()> {
		let mut offset = 0;
		while offset < count {
			let size = INGEST_BATCH.min(count - offset);
			let body = email_events_body(external_customer_id, offset, size, idempotency_key);
			self.json(Method::POST, "/v1/events/ingest", Some(&body))
				.await?;
			offset += size;
		}
		Ok(())
	}
}

/// `pagination.max_page ?? pagination.maxPage` as a whole number, from a
/// JSON number or a numeric string (the TS `Number(...)` took both).
fn pagination_max_page(payload: &Value) -> Option<u64> {
	let pagination = payload.get("pagination")?;
	let value = pagination
		.get("max_page")
		.filter(|v| !v.is_null())
		.or_else(|| pagination.get("maxPage"))?;
	value
		.as_u64()
		.or_else(|| value.as_str()?.trim().parse().ok())
		.or_else(|| {
			let f = value.as_f64()?;
			(f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f < 9.0e15).then_some(f as u64)
		})
}

fn other(message: &'static str) -> PolarError {
	PolarError::Other(anyhow::anyhow!(message))
}

fn parse_body(text: &str) -> Value {
	if text.is_empty() {
		return Value::Null;
	}
	serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string()))
}

/// `PolarHttpError`, with the body bounded.
fn http_error(status: u16, path: &str, json: &Value) -> PolarError {
	let mut body = match json {
		Value::String(s) => s.clone(),
		Value::Null => String::new(),
		other => other.to_string(),
	};
	if body.len() > ERROR_BODY_LIMIT {
		let mut cut = ERROR_BODY_LIMIT;
		while !body.is_char_boundary(cut) {
			cut -= 1;
		}
		body.truncate(cut);
	}
	PolarError::Http {
		status,
		path: path.split('?').next().unwrap_or(path).to_string(),
		body,
	}
}

/// `encodeURIComponent`.
pub fn encode_component(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for byte in value.bytes() {
		match byte {
			b'A'..=b'Z'
			| b'a'..=b'z'
			| b'0'..=b'9'
			| b'-'
			| b'_'
			| b'.'
			| b'!'
			| b'~'
			| b'*'
			| b'\''
			| b'('
			| b')' => out.push(byte as char),
			_ => out.push_str(&format!("%{byte:02X}")),
		}
	}
	out
}

/// `str`: a non-empty string.
fn non_empty_str(value: Option<&Value>) -> Option<&str> {
	value.and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// `field(data, camel, snake)`: `data[camel] ?? data[snake]`.
fn field<'a>(data: &'a Value, camel: &str, snake: &str) -> Option<&'a Value> {
	data.get(camel)
		.filter(|v| !v.is_null())
		.or_else(|| data.get(snake))
}

/// `parsePolarProductRefs`: rows without an id or name are skipped.
pub fn parse_product_refs(payload: &Value) -> Vec<PolarProductRef> {
	let Some(items) = payload.get("items").and_then(Value::as_array) else {
		return Vec::new();
	};
	items
		.iter()
		.filter(|item| item.is_object())
		.filter_map(|item| {
			let id = non_empty_str(item.get("id"))?;
			let name = non_empty_str(item.get("name"))?;
			Some(PolarProductRef {
				id: id.to_string(),
				name: name.to_string(),
				metadata: item
					.get("metadata")
					.and_then(Value::as_object)
					.cloned()
					.unwrap_or_default(),
			})
		})
		.collect()
}

/// `parsePolarCustomer`.
pub fn parse_customer(payload: &Value) -> PolarResult<PolarCustomer> {
	let id = non_empty_str(payload.get("id"))
		.ok_or_else(|| other("Polar customer response did not include an id"))?;
	Ok(PolarCustomer {
		id: id.to_string(),
		external_id: non_empty_str(field(payload, "externalId", "external_id")).map(str::to_string),
		email: non_empty_str(payload.get("email")).map(str::to_string),
	})
}

/// `parsePolarCheckout`.
pub fn parse_checkout(payload: &Value) -> PolarResult<PolarCheckout> {
	match (
		non_empty_str(payload.get("id")),
		non_empty_str(payload.get("url")),
	) {
		(Some(id), Some(url)) => Ok(PolarCheckout {
			id: id.to_string(),
			url: url.to_string(),
		}),
		_ => Err(other("Polar checkout did not return a URL")),
	}
}

/// `parsePolarOwnerMemberId`: the owner's member id, else the first member's.
pub fn parse_owner_member_id(payload: &Value) -> Option<String> {
	let items = payload.get("items")?.as_array()?;
	let mut fallback = None;
	for item in items {
		let Some(id) = non_empty_str(item.get("id")) else {
			continue;
		};
		if non_empty_str(item.get("role")) == Some("owner") {
			return Some(id.to_string());
		}
		fallback.get_or_insert_with(|| id.to_string());
	}
	fallback
}

/// `parsePolarPortal`.
pub fn parse_portal(payload: &Value) -> PolarResult<PolarPortal> {
	non_empty_str(field(payload, "customerPortalUrl", "customer_portal_url"))
		.map(|url| PolarPortal {
			url: url.to_string(),
		})
		.ok_or_else(|| other("Polar customer session did not return a portal URL"))
}

/// `polarTeamCustomerCreateBody`: the Polar customer is identified by the
/// Reloop organization id; the billing email lives on the team owner (no
/// top-level `email`, so two organizations can share one inbox).
pub fn team_customer_create_body(external_id: &str, email: &str, name: &str) -> Value {
	json!({
		"type": "team",
		"name": name,
		"external_id": external_id,
		"metadata": { "organization_id": external_id },
		"owner": { "email": email, "name": name, "external_id": external_id },
	})
}

/// The body of a subscription product change (upgrades only): applied now,
/// Polar prorates and charges at once.
pub fn subscription_update_body(product_id: &str) -> Value {
	json!({ "product_id": product_id, "proration_behavior": "invoice" })
}

/// `polarCheckoutBody`.
pub fn checkout_body(input: &CheckoutInput) -> Value {
	let metadata: Map<String, Value> = input
		.metadata
		.iter()
		.map(|(k, v)| (k.clone(), Value::String(v.clone())))
		.collect();
	let mut body = json!({
		"products": [input.product_id],
		"success_url": input.success_url,
		"metadata": metadata,
	});
	if input.allow_discount_codes == Some(false) {
		body["allow_discount_codes"] = Value::Bool(false);
	}
	if let Some(cents) = input.price_cents {
		let mut prices = Map::new();
		prices.insert(
			input.product_id.clone(),
			json!([{ "amount_type": "fixed", "price_amount": cents, "price_currency": "usd" }]),
		);
		body["prices"] = Value::Object(prices);
	}
	if let Some(return_url) = input.return_url.as_deref().filter(|u| !u.is_empty()) {
		body["return_url"] = Value::String(return_url.to_string());
	}
	match input.customer_id.as_deref().filter(|c| !c.is_empty()) {
		Some(customer_id) => body["customer_id"] = Value::String(customer_id.to_string()),
		None => body["external_customer_id"] = Value::String(input.external_customer_id.clone()),
	}
	body
}

/// `polarEmailEventsBody` for events `offset..offset + count`: each event's
/// `external_id` is `<idempotency_key>:<n>`, so Polar drops duplicates when
/// the same charge is metered twice.
pub fn email_events_body(
	external_customer_id: &str,
	offset: i64,
	count: i64,
	idempotency_key: &str,
) -> Value {
	let events: Vec<Value> = (offset..offset + count.max(0))
		.map(|n| {
			json!({
				"name": "email_sent",
				"external_customer_id": external_customer_id,
				"external_id": format!("{idempotency_key}:{n}"),
			})
		})
		.collect();
	json!({ "events": events })
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn subscription_updates_send_the_proration_behavior() {
		assert_eq!(
			subscription_update_body("prod_1"),
			json!({ "product_id": "prod_1", "proration_behavior": "invoice" })
		);
	}

	#[test]
	fn max_page_reads_numbers_and_numeric_strings() {
		let max = |p: Value| pagination_max_page(&json!({ "pagination": p }));
		assert_eq!(max(json!({ "max_page": 3 })), Some(3));
		assert_eq!(max(json!({ "max_page": "3" })), Some(3));
		assert_eq!(max(json!({ "max_page": " 4 " })), Some(4));
		assert_eq!(max(json!({ "maxPage": "2" })), Some(2));
		assert_eq!(max(json!({ "max_page": null, "maxPage": 5 })), Some(5));
		assert_eq!(max(json!({ "max_page": 3.0 })), Some(3));
		assert_eq!(max(json!({ "max_page": "x" })), None);
		assert_eq!(max(json!({ "max_page": -1 })), None);
		assert_eq!(pagination_max_page(&json!({})), None);
	}

	#[test]
	fn product_refs_keep_plans_with_unit_based_prices() {
		let payload = json!({
			"items": [
				{
					"id": "8e53cbbb-9106-4da5-90ca-252e1b0f0fe8",
					"name": "Pro",
					"metadata": { "plan_id": "individual" },
					"prices": [
						{ "amount_type": "fixed", "price_amount": 1000, "price_currency": "usd" },
						{ "amount_type": "unit_based", "tiers": [{ "lower": 1, "upper": null, "unit_amount": 0 }] },
					],
				},
				{
					"id": "705db322-5880-4801-9b32-ad42507259d0",
					"name": "Growth",
					"metadata": {},
					"prices": [{ "amount_type": "unit_based", "tiers": [] }],
				},
			],
			"pagination": { "total_count": 2, "max_page": 1 },
		});
		let products = parse_product_refs(&payload);
		assert_eq!(products.len(), 2);
		assert_eq!(products[0].id, "8e53cbbb-9106-4da5-90ca-252e1b0f0fe8");
		assert_eq!(products[0].name, "Pro");
		assert_eq!(products[0].metadata["plan_id"], "individual");
		assert_eq!(products[1].name, "Growth");
		assert!(products[1].metadata.is_empty());
	}

	#[test]
	fn product_refs_skip_malformed_rows() {
		let products = parse_product_refs(&json!({
			"items": [{ "name": "No id" }, null, { "id": "prod_1", "name": "Ok" }],
		}));
		assert_eq!(
			products,
			vec![PolarProductRef {
				id: "prod_1".into(),
				name: "Ok".into(),
				metadata: Map::new(),
			}]
		);
		assert!(parse_product_refs(&json!("nope")).is_empty());
	}

	#[test]
	fn checkout_url_is_read_whatever_the_product_holds() {
		let checkout = parse_checkout(&json!({
			"id": "chk_1",
			"url": "https://sandbox.polar.sh/checkout/chk_1",
			"product": { "name": "Pro", "prices": [{ "amount_type": "unit_based" }] },
		}))
		.unwrap();
		assert_eq!(checkout.id, "chk_1");
		assert_eq!(checkout.url, "https://sandbox.polar.sh/checkout/chk_1");
		assert!(parse_checkout(&json!({ "id": "chk_1" })).is_err());
	}

	#[test]
	fn customers_read_snake_case_fields() {
		assert_eq!(
			parse_customer(&json!({
				"id": "cust_1",
				"external_id": "org_1",
				"email": "billing@example.com",
			}))
			.unwrap(),
			PolarCustomer {
				id: "cust_1".into(),
				external_id: Some("org_1".into()),
				email: Some("billing@example.com".into()),
			}
		);
		assert!(parse_customer(&json!({})).is_err());
	}

	#[test]
	fn portal_reads_customer_portal_url() {
		assert_eq!(
			parse_portal(&json!({ "customer_portal_url": "https://sandbox.polar.sh/portal/abc" }))
				.unwrap()
				.url,
			"https://sandbox.polar.sh/portal/abc"
		);
		assert!(parse_portal(&json!({})).is_err());
	}

	#[test]
	fn team_customers_keep_the_billing_email_on_the_owner() {
		let body = team_customer_create_body("org_2", "reloop.sh@gmail.com", "Second Org");
		assert_eq!(
			body,
			json!({
				"type": "team",
				"name": "Second Org",
				"external_id": "org_2",
				"metadata": { "organization_id": "org_2" },
				"owner": { "email": "reloop.sh@gmail.com", "name": "Second Org", "external_id": "org_2" },
			})
		);
		assert!(body.get("email").is_none());
	}

	#[test]
	fn portal_sessions_pick_the_team_owner() {
		assert_eq!(
			parse_owner_member_id(&json!({
				"items": [{ "id": "mem_member", "role": "member" }, { "id": "mem_owner", "role": "owner" }],
			})),
			Some("mem_owner".into())
		);
		assert_eq!(
			parse_owner_member_id(&json!({ "items": [{ "id": "mem_a", "role": "member" }] })),
			Some("mem_a".into())
		);
		assert_eq!(parse_owner_member_id(&json!({ "items": [] })), None);
	}

	#[test]
	fn missing_customers_and_failed_payments_are_classified() {
		let body = json!({
			"error": "PolarRequestValidationError",
			"detail": [{ "type": "value_error", "loc": ["body", "customer_id"], "msg": "Customer does not exist." }],
		});
		assert!(http_error(422, "/v1/customer-sessions/", &body).is_missing_customer());
		assert!(
			http_error(
				402,
				"/v1/subscriptions/sub_1",
				&json!({ "error": "PaymentFailed" })
			)
			.is_payment_failed()
		);
	}

	#[test]
	fn error_bodies_are_bounded_and_paths_lose_their_query() {
		let huge = Value::String("é".repeat(5_000));
		let PolarError::Http { body, path, .. } = http_error(500, "/v1/products/?page=1", &huge)
		else {
			panic!();
		};
		assert!(body.len() <= ERROR_BODY_LIMIT);
		assert_eq!(path, "/v1/products/");
		// Display never carries the body.
		let e = http_error(500, "/v1/x", &json!("secret body"));
		assert!(!e.to_string().contains("secret"));
	}

	#[test]
	fn credit_pack_checkouts_turn_discount_codes_off() {
		let body = checkout_body(&CheckoutInput {
			product_id: "prod_credits".into(),
			external_customer_id: "org_1".into(),
			success_url: "https://example.test/ok".into(),
			price_cents: Some(500),
			allow_discount_codes: Some(false),
			..Default::default()
		});
		assert_eq!(body["allow_discount_codes"], false);
		assert_eq!(
			body["prices"]["prod_credits"],
			json!([{ "amount_type": "fixed", "price_amount": 500, "price_currency": "usd" }])
		);
		assert_eq!(body["external_customer_id"], "org_1");
		assert!(body.get("customer_id").is_none());
	}

	#[test]
	fn plan_checkouts_leave_polar_defaults_alone() {
		let body = checkout_body(&CheckoutInput {
			product_id: "prod_pro".into(),
			external_customer_id: "org_1".into(),
			customer_id: Some("cus_1".into()),
			success_url: "https://example.test/ok".into(),
			return_url: Some("https://example.test/back".into()),
			metadata: vec![("organization_id".into(), "org_1".into())],
			..Default::default()
		});
		assert!(body.get("allow_discount_codes").is_none());
		assert!(body.get("prices").is_none());
		assert_eq!(body["customer_id"], "cus_1");
		assert!(body.get("external_customer_id").is_none());
		assert_eq!(body["return_url"], "https://example.test/back");
		assert_eq!(body["metadata"], json!({ "organization_id": "org_1" }));
		assert_eq!(body["products"], json!(["prod_pro"]));
	}

	#[test]
	fn meter_events_carry_a_stable_external_id_per_charge() {
		let first = email_events_body("org_1", 0, 3, "email:log_1");
		assert_eq!(first, email_events_body("org_1", 0, 3, "email:log_1"));
		let ids: Vec<&str> = first["events"]
			.as_array()
			.unwrap()
			.iter()
			.map(|e| e["external_id"].as_str().unwrap())
			.collect();
		assert_eq!(ids, ["email:log_1:0", "email:log_1:1", "email:log_1:2"]);
		assert_eq!(first["events"][0]["name"], "email_sent");
		assert_eq!(first["events"][0]["external_customer_id"], "org_1");
		// A later batch continues the numbering.
		assert_eq!(
			email_events_body("org_1", 1_000, 1, "k")["events"][0]["external_id"],
			"k:1000"
		);
		assert_eq!(
			email_events_body("org_1", 0, -2, "k")["events"]
				.as_array()
				.unwrap()
				.len(),
			0
		);
	}

	#[test]
	fn components_are_encoded_like_encode_uri_component() {
		assert_eq!(encode_component("org_1"), "org_1");
		assert_eq!(encode_component("a/b?c=d e"), "a%2Fb%3Fc%3Dd%20e");
		assert_eq!(encode_component("é"), "%C3%A9");
	}

	/// The client sends the bearer token and JSON headers and maps 4xx to
	/// `PolarError::Http`.
	#[tokio::test]
	async fn requests_carry_auth_and_errors_are_typed() {
		use tokio::io::{AsyncReadExt, AsyncWriteExt};
		let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
		let addr = listener.local_addr().unwrap();
		let server = tokio::spawn(async move {
			let (mut socket, _) = listener.accept().await.unwrap();
			let mut buf = vec![0u8; 8192];
			let n = socket.read(&mut buf).await.unwrap();
			let body = r#"{"detail":"Customer does not exist."}"#;
			let response = format!(
				"HTTP/1.1 422 Unprocessable Entity\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
				body.len()
			);
			socket.write_all(response.as_bytes()).await.unwrap();
			String::from_utf8_lossy(&buf[..n]).to_lowercase()
		});
		let polar = PolarHttp {
			http: reloop_service::http::client().unwrap(),
			base_url: format!("http://{addr}"),
			access_token: Arc::from("polar_oat_test"),
			enabled: true,
		};
		let error = polar
			.create_checkout(&CheckoutInput::default())
			.await
			.unwrap_err();
		assert!(error.is_missing_customer(), "{error:?}");
		let request = server.await.unwrap();
		assert!(request.starts_with("post /v1/checkouts/ "), "{request}");
		assert!(request.contains("authorization: bearer polar_oat_test"));
		assert!(request.contains("accept: application/json"));
		assert!(request.contains("content-type: application/json"));
	}
}
