//! Polar (billing provider): the HTTP client (`http.rs`, port of
//! `lib/polar-http.ts`), the product catalog (`catalog.rs`,
//! `lib/polar-catalog.ts`) and webhooks (`webhook.rs`: signature
//! verification from `lib/polar.ts`, event handling from
//! `lib/polar-webhook.ts`).
//!
//! Everything goes through the [`PolarBilling`] trait, so tests run the
//! billing routes and the webhook handler against [`tests::FakePolar`].

pub mod catalog;
pub mod http;
pub mod webhook;

use std::future::Future;

use sqlx::PgPool;

use self::catalog::CatalogCache;
pub use self::http::PolarHttp;
use crate::state::AppState;

/// What the billing routes and the webhook handler need, borrowed from
/// `AppState` in production and built from a fake [`PolarBilling`] in tests.
pub struct BillingCtx<'a, P: PolarBilling> {
	pub db: &'a PgPool,
	pub polar: &'a P,
	pub catalog: &'a CatalogCache,
	/// `BILLING_SUCCESS_URL`.
	pub success_url: &'a str,
	/// `BILLING_RETURN_URL`.
	pub return_url: &'a str,
	/// `POLAR_CREDITS_PRODUCT_ID` (trimmed; empty when unset).
	pub credits_product_id: &'a str,
}

impl<'a> BillingCtx<'a, PolarHttp> {
	pub fn from_state(state: &'a AppState) -> Self {
		Self {
			db: &state.db,
			polar: &state.polar,
			catalog: &state.catalog,
			success_url: &state.config.billing_success_url,
			return_url: &state.config.billing_return_url,
			credits_product_id: &state.config.polar_credits_product_id,
		}
	}
}

/// Logs a failed Polar call and answers a generic 500. The start of the
/// response body goes to debug only: Polar validation errors can echo the
/// billing email back.
pub fn polar_failure(error: PolarError) -> reloop_service::ApiError {
	if let PolarError::Http { status, path, body } = &error {
		let excerpt: String = body.chars().take(200).collect();
		tracing::debug!(status, path, body = %excerpt, "Polar error body");
	}
	reloop_service::ApiError::internal(error)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolarCustomer {
	pub id: String,
	pub external_id: Option<String>,
	pub email: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolarCheckout {
	pub id: String,
	pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolarPortal {
	pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PolarProductRef {
	pub id: String,
	pub name: String,
	pub metadata: serde_json::Map<String, serde_json::Value>,
}

/// `createCheckout` input (`PolarCheckoutInput`).
#[derive(Debug, Clone, Default)]
pub struct CheckoutInput {
	pub product_id: String,
	pub external_customer_id: String,
	pub customer_id: Option<String>,
	pub success_url: String,
	pub return_url: Option<String>,
	/// Sent as `metadata`, values are strings.
	pub metadata: Vec<(String, String)>,
	/// Fixed ad-hoc price in US cents, replacing the catalog price.
	pub price_cents: Option<i64>,
	/// `Some(false)` hides the discount code field.
	pub allow_discount_codes: Option<bool>,
}

/// A failed Polar call. `Http` is `PolarHttpError` (status, path, body);
/// the body may be logged truncated, never returned to callers.
#[derive(Debug, thiserror::Error)]
pub enum PolarError {
	#[error("Polar {status} {path}")]
	Http {
		status: u16,
		path: String,
		body: String,
	},
	#[error(transparent)]
	Other(#[from] anyhow::Error),
}

impl PolarError {
	/// `isPolarMissingCustomerError`: 404/422 saying the customer does not exist.
	pub fn is_missing_customer(&self) -> bool {
		matches!(self, Self::Http { status: 404 | 422, body, .. }
			if body.to_lowercase().contains("customer does not exist"))
	}

	/// `isPolarPaymentFailedError`: 402.
	pub fn is_payment_failed(&self) -> bool {
		matches!(self, Self::Http { status: 402, .. })
	}

	/// `isPolarMissingSubscriptionError`: 404, or 422 mentioning the subscription.
	pub fn is_missing_subscription(&self) -> bool {
		match self {
			Self::Http { status: 404, .. } => true,
			Self::Http {
				status: 422, body, ..
			} => body.to_lowercase().contains("subscription"),
			_ => false,
		}
	}
}

pub type PolarResult<T> = Result<T, PolarError>;

/// `PolarBillingPort`: what billing needs from Polar. [`PolarHttp`] is the
/// live implementation; tests swap in a fake.
pub trait PolarBilling: Send + Sync {
	/// `BILLING_ENABLED` and a token set.
	fn enabled(&self) -> bool;
	/// Recurring (subscription) products, every page.
	fn list_products(&self) -> impl Future<Output = PolarResult<Vec<PolarProductRef>>> + Send;
	/// One-time products, every page.
	fn list_one_time_products(
		&self,
	) -> impl Future<Output = PolarResult<Vec<PolarProductRef>>> + Send;
	/// By `external_id` (the organization id), else created as a team customer.
	fn create_or_get_customer(
		&self,
		external_id: &str,
		email: &str,
		name: &str,
	) -> impl Future<Output = PolarResult<PolarCustomer>> + Send;
	fn create_checkout(
		&self,
		input: &CheckoutInput,
	) -> impl Future<Output = PolarResult<PolarCheckout>> + Send;
	fn create_customer_portal(
		&self,
		customer_id: &str,
	) -> impl Future<Output = PolarResult<PolarPortal>> + Send;
	/// Changes the subscription's product now, with `proration_behavior:
	/// invoice` (Polar prorates and charges at once); returns the id.
	fn update_subscription(
		&self,
		subscription_id: &str,
		product_id: &str,
	) -> impl Future<Output = PolarResult<String>> + Send;
	/// `count` `email_sent` meter events with `external_id`
	/// `<idempotency_key>:<n>`; a no-op for `count <= 0`.
	fn ingest_email_events(
		&self,
		external_customer_id: &str,
		count: i64,
		idempotency_key: &str,
	) -> impl Future<Output = PolarResult<()>> + Send;
}

#[cfg(test)]
pub mod tests {
	use std::sync::Mutex;

	use super::*;

	/// Scripted Polar: records every call; anything not configured fails
	/// with "must not reach Polar".
	#[derive(Default)]
	pub struct FakePolar {
		pub is_enabled: bool,
		pub products: Vec<PolarProductRef>,
		pub one_time_products: Vec<PolarProductRef>,
		/// `create_or_get_customer` answers this id.
		pub customer_id: Option<String>,
		/// `update_subscription` fails with this status, or succeeds.
		pub update_error: Option<(u16, &'static str)>,
		/// Every `update_subscription` call: (subscription, product).
		pub updates: Mutex<Vec<(String, String)>>,
		/// `create_customer_portal` fails this many times with a missing
		/// customer first.
		pub portal_missing_customer: Mutex<u32>,
		pub log: Mutex<Vec<String>>,
		pub checkouts: Mutex<Vec<CheckoutInput>>,
	}

	impl FakePolar {
		pub fn enabled() -> Self {
			Self {
				is_enabled: true,
				..Self::default()
			}
		}

		pub fn calls(&self, name: &str) -> usize {
			self.log
				.lock()
				.unwrap()
				.iter()
				.filter(|c| *c == name)
				.count()
		}

		fn record(&self, name: &str) {
			self.log.lock().unwrap().push(name.to_string());
		}
	}

	fn unused() -> PolarError {
		PolarError::Other(anyhow::anyhow!("must not reach Polar"))
	}

	impl PolarBilling for FakePolar {
		fn enabled(&self) -> bool {
			self.is_enabled
		}
		async fn list_products(&self) -> PolarResult<Vec<PolarProductRef>> {
			self.record("list_products");
			Ok(self.products.clone())
		}
		async fn list_one_time_products(&self) -> PolarResult<Vec<PolarProductRef>> {
			self.record("list_one_time_products");
			Ok(self.one_time_products.clone())
		}
		async fn create_or_get_customer(
			&self,
			external_id: &str,
			email: &str,
			_name: &str,
		) -> PolarResult<PolarCustomer> {
			self.record("create_or_get_customer");
			let id = self.customer_id.clone().ok_or_else(unused)?;
			Ok(PolarCustomer {
				id,
				external_id: Some(external_id.into()),
				email: Some(email.into()),
			})
		}
		async fn create_checkout(&self, input: &CheckoutInput) -> PolarResult<PolarCheckout> {
			self.record("create_checkout");
			self.checkouts.lock().unwrap().push(input.clone());
			Ok(PolarCheckout {
				id: "chk_1".into(),
				url: "https://polar.test/chk_1".into(),
			})
		}
		async fn create_customer_portal(&self, customer_id: &str) -> PolarResult<PolarPortal> {
			self.record("create_customer_portal");
			let mut missing = self.portal_missing_customer.lock().unwrap();
			if *missing > 0 {
				*missing -= 1;
				return Err(PolarError::Http {
					status: 422,
					path: "/v1/customer-sessions/".into(),
					body: "Customer does not exist.".into(),
				});
			}
			Ok(PolarPortal {
				url: format!("https://polar.test/portal/{customer_id}"),
			})
		}
		async fn update_subscription(
			&self,
			subscription_id: &str,
			product_id: &str,
		) -> PolarResult<String> {
			self.record("update_subscription");
			self.updates
				.lock()
				.unwrap()
				.push((subscription_id.into(), product_id.into()));
			match self.update_error {
				Some((status, body)) => Err(PolarError::Http {
					status,
					path: "/v1/subscriptions/x".into(),
					body: body.into(),
				}),
				None => Ok("sub_updated".into()),
			}
		}
		async fn ingest_email_events(&self, _: &str, _: i64, _: &str) -> PolarResult<()> {
			self.record("ingest_email_events");
			Ok(())
		}
	}

	fn http(status: u16, body: &str) -> PolarError {
		PolarError::Http {
			status,
			path: "/v1/x".into(),
			body: body.into(),
		}
	}

	#[test]
	fn error_classes_match_typescript() {
		assert!(http(404, "Customer does not exist").is_missing_customer());
		assert!(http(422, "customer does not exist.").is_missing_customer());
		assert!(!http(404, "not found").is_missing_customer());
		assert!(http(402, "").is_payment_failed());
		assert!(http(404, "").is_missing_subscription());
		assert!(http(422, "Subscription is cancelled").is_missing_subscription());
		assert!(!http(422, "bad product").is_missing_subscription());
		assert!(!PolarError::Other(anyhow::anyhow!("x")).is_payment_failed());
	}
}
