//! Polar product ↔ Reloop plan mapping with a 5-minute cache, port of
//! `lib/polar-catalog.ts`.
//!
//! The cache lives in `AppState::catalog` (not a global), so tests get
//! their own. The lock is never held across a Polar call.

use std::{
	sync::{Arc, Mutex},
	time::{Duration, Instant},
};

use reloop_service::{billing::plan_display_name, pricing::PlanId};
use serde_json::{Map, Value};

use super::{PolarBilling, PolarProductRef, PolarResult};

pub const CACHE_TTL: Duration = Duration::from_secs(5 * 60);

/// `PolarPlanCatalog`. A handful of products, so lookups scan a `Vec`.
#[derive(Debug)]
pub struct PolarPlanCatalog {
	pub fetched_at: Instant,
	pub by_plan_id: Vec<(PlanId, String)>,
	pub by_product_id: Vec<(String, PlanId)>,
}

impl PolarPlanCatalog {
	pub fn product_for(&self, plan_id: PlanId) -> Option<&str> {
		self.by_plan_id
			.iter()
			.find(|(p, _)| *p == plan_id)
			.map(|(_, id)| id.as_str())
	}

	pub fn plan_for(&self, product_id: &str) -> Option<PlanId> {
		self.by_product_id
			.iter()
			.find(|(id, _)| id == product_id)
			.map(|(_, p)| *p)
	}
}

/// The two module-level caches of the TS (`cache`, `creditsProductCache`).
#[derive(Debug, Default)]
pub struct CatalogCache {
	pub plans: Mutex<Option<Arc<PolarPlanCatalog>>>,
	pub credits_product: Mutex<Option<(Instant, Option<String>)>>,
}

impl CatalogCache {
	/// `invalidatePolarPlanCatalog`.
	pub fn invalidate(&self) {
		if let Ok(mut plans) = self.plans.lock() {
			*plans = None;
		}
		if let Ok(mut credits) = self.credits_product.lock() {
			*credits = None;
		}
	}

	fn fresh_plans(&self) -> Option<Arc<PolarPlanCatalog>> {
		let plans = self.plans.lock().ok()?;
		plans
			.as_ref()
			.filter(|c| c.fetched_at.elapsed() < CACHE_TTL)
			.cloned()
	}

	fn fresh_credits_product(&self) -> Option<Option<String>> {
		let cached = self.credits_product.lock().ok()?;
		cached
			.as_ref()
			.filter(|(at, _)| at.elapsed() < CACHE_TTL)
			.map(|(_, id)| id.clone())
	}
}

/// `metaString`: a non-empty string value.
fn meta_string<'a>(metadata: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
	metadata?.get(key)?.as_str().filter(|s| !s.is_empty())
}

/// `matchReloopPlanId`: metadata `plan_id` (or `plan`, `reloop_plan`) first,
/// then the product name as a plan id or a pricing-page display name
/// ("Pro", "Growth").
pub fn match_reloop_plan_id(
	name: Option<&str>,
	metadata: Option<&Map<String, Value>>,
) -> Option<PlanId> {
	let from_meta = meta_string(metadata, "plan_id")
		.or_else(|| meta_string(metadata, "plan"))
		.or_else(|| meta_string(metadata, "reloop_plan"));
	if let Some(plan) = from_meta.and_then(|m| PlanId::parse(&m.trim().to_lowercase())) {
		return Some(plan);
	}

	let name = name?.trim().to_lowercase();
	if name.is_empty() {
		return None;
	}
	if let Some(plan) = PlanId::parse(&name) {
		return Some(plan);
	}
	// `pricingPlans` lists Free, Pro, Growth and Enterprise (not Pay as you go).
	[
		PlanId::Free,
		PlanId::Individual,
		PlanId::Startup,
		PlanId::Enterprise,
	]
	.into_iter()
	.find(|plan| plan_display_name(*plan).to_lowercase() == name)
}

/// `buildPolarPlanCatalog`: the first product found for a plan wins.
pub fn build_polar_plan_catalog(
	products: &[PolarProductRef],
	fetched_at: Instant,
) -> PolarPlanCatalog {
	let mut by_plan_id: Vec<(PlanId, String)> = Vec::new();
	let mut by_product_id: Vec<(String, PlanId)> = Vec::new();
	for product in products {
		let Some(plan_id) = match_reloop_plan_id(Some(&product.name), Some(&product.metadata))
		else {
			continue;
		};
		by_product_id.retain(|(id, _)| id != &product.id);
		by_product_id.push((product.id.clone(), plan_id));
		if !by_plan_id.iter().any(|(p, _)| *p == plan_id) {
			by_plan_id.push((plan_id, product.id.clone()));
		}
	}
	PolarPlanCatalog {
		fetched_at,
		by_plan_id,
		by_product_id,
	}
}

/// `isCreditsProduct`: metadata `reloop_kind` (or `kind`) is `credits`.
pub fn is_credits_product(metadata: Option<&Map<String, Value>>) -> bool {
	meta_string(metadata, "reloop_kind")
		.or_else(|| meta_string(metadata, "kind"))
		.is_some_and(|kind| kind.trim().eq_ignore_ascii_case("credits"))
}

/// `getPolarPlanCatalog`: the cached catalog, refetched after [`CACHE_TTL`]
/// or a `product.*` webhook.
pub async fn get_polar_plan_catalog(
	cache: &CatalogCache,
	polar: &impl PolarBilling,
) -> PolarResult<Arc<PolarPlanCatalog>> {
	if let Some(catalog) = cache.fresh_plans() {
		return Ok(catalog);
	}
	let products = polar.list_products().await?;
	let catalog = Arc::new(build_polar_plan_catalog(&products, Instant::now()));
	if let Ok(mut plans) = cache.plans.lock() {
		*plans = Some(catalog.clone());
	}
	Ok(catalog)
}

/// `polarProductIdForPlan`.
pub async fn polar_product_id_for_plan(
	cache: &CatalogCache,
	polar: &impl PolarBilling,
	plan_id: PlanId,
) -> PolarResult<Option<String>> {
	let catalog = get_polar_plan_catalog(cache, polar).await?;
	Ok(catalog.product_for(plan_id).map(str::to_string))
}

/// `planIdFromPolarProduct`: from the payload's product, else (when a live
/// Polar client is given) from the catalog by product id.
pub async fn plan_id_from_polar_product<P: PolarBilling>(
	cache: &CatalogCache,
	product_id: Option<&str>,
	name: Option<&str>,
	metadata: Option<&Map<String, Value>>,
	polar: Option<&P>,
) -> PolarResult<Option<PlanId>> {
	if let Some(plan) = match_reloop_plan_id(name, metadata) {
		return Ok(Some(plan));
	}
	let (Some(product_id), Some(polar)) = (product_id, polar) else {
		return Ok(None);
	};
	let catalog = get_polar_plan_catalog(cache, polar).await?;
	Ok(catalog.plan_for(product_id))
}

/// `polarCreditsProductId`: `configured_id` when set, else the cached
/// one-time product with `reloop_kind`/`kind` = `credits`.
pub async fn polar_credits_product_id(
	cache: &CatalogCache,
	polar: &impl PolarBilling,
	configured_id: &str,
) -> PolarResult<Option<String>> {
	if !configured_id.is_empty() {
		return Ok(Some(configured_id.to_string()));
	}
	if let Some(id) = cache.fresh_credits_product() {
		return Ok(id);
	}
	let products = polar.list_one_time_products().await?;
	let id = products
		.into_iter()
		.find(|p| is_credits_product(Some(&p.metadata)))
		.map(|p| p.id);
	if let Ok(mut cached) = cache.credits_product.lock() {
		*cached = Some((Instant::now(), id.clone()));
	}
	Ok(id)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;
	use crate::polar::tests::FakePolar;

	fn meta(value: Value) -> Map<String, Value> {
		value.as_object().cloned().unwrap()
	}

	fn product(id: &str, name: &str, metadata: Value) -> PolarProductRef {
		PolarProductRef {
			id: id.into(),
			name: name.into(),
			metadata: meta(metadata),
		}
	}

	#[test]
	fn metadata_plan_id_wins() {
		let m = meta(json!({ "plan_id": "startup" }));
		assert_eq!(
			match_reloop_plan_id(Some("Whatever"), Some(&m)),
			Some(PlanId::Startup)
		);
		let m = meta(json!({ "plan": " Individual " }));
		assert_eq!(
			match_reloop_plan_id(None, Some(&m)),
			Some(PlanId::Individual)
		);
	}

	#[test]
	fn display_names_and_plan_ids_match() {
		assert_eq!(
			match_reloop_plan_id(Some("Pro"), None),
			Some(PlanId::Individual)
		);
		assert_eq!(
			match_reloop_plan_id(Some("Growth"), None),
			Some(PlanId::Startup)
		);
		assert_eq!(match_reloop_plan_id(Some("Free"), None), Some(PlanId::Free));
		assert_eq!(
			match_reloop_plan_id(Some("individual"), None),
			Some(PlanId::Individual)
		);
	}

	#[test]
	fn unrelated_products_do_not_match() {
		assert_eq!(match_reloop_plan_id(Some("Credits pack"), None), None);
		assert_eq!(match_reloop_plan_id(Some("Pay as you go"), None), None);
		assert_eq!(match_reloop_plan_id(Some("  "), None), None);
		let m = meta(json!({ "plan_id": "platinum" }));
		assert_eq!(match_reloop_plan_id(Some("Sticker"), Some(&m)), None);
	}

	#[test]
	fn catalogs_index_products_by_plan() {
		let catalog = build_polar_plan_catalog(
			&[
				product("prod_ind", "Pro", json!({})),
				product(
					"prod_start",
					"Cloud Growth",
					json!({ "plan_id": "startup" }),
				),
				product("prod_ind_2", "Pro", json!({})),
				product("prod_other", "Sticker", json!({})),
			],
			Instant::now(),
		);
		assert_eq!(catalog.product_for(PlanId::Individual), Some("prod_ind"));
		assert_eq!(catalog.product_for(PlanId::Startup), Some("prod_start"));
		assert_eq!(catalog.plan_for("prod_start"), Some(PlanId::Startup));
		assert_eq!(catalog.plan_for("prod_ind_2"), Some(PlanId::Individual));
		assert_eq!(catalog.plan_for("prod_other"), None);
	}

	#[test]
	fn credits_products_are_found_by_kind() {
		assert!(is_credits_product(Some(&meta(
			json!({ "reloop_kind": "credits" })
		))));
		assert!(is_credits_product(Some(&meta(
			json!({ "kind": " Credits " })
		))));
		assert!(!is_credits_product(Some(&meta(json!({ "kind": "plan" })))));
		assert!(!is_credits_product(None));
	}

	#[tokio::test]
	async fn catalog_is_cached_until_invalidated() {
		let cache = CatalogCache::default();
		let polar = FakePolar {
			products: vec![product("prod_pro", "Pro", json!({}))],
			..FakePolar::enabled()
		};
		for _ in 0..3 {
			assert_eq!(
				polar_product_id_for_plan(&cache, &polar, PlanId::Individual)
					.await
					.unwrap()
					.as_deref(),
				Some("prod_pro")
			);
		}
		assert_eq!(polar.calls("list_products"), 1);
		cache.invalidate();
		polar_product_id_for_plan(&cache, &polar, PlanId::Startup)
			.await
			.unwrap();
		assert_eq!(polar.calls("list_products"), 2);
	}

	#[tokio::test]
	async fn credits_product_prefers_the_configured_id() {
		let cache = CatalogCache::default();
		let polar = FakePolar {
			one_time_products: vec![
				product("prod_sticker", "Sticker", json!({})),
				product(
					"prod_credits",
					"Credits",
					json!({ "reloop_kind": "credits" }),
				),
			],
			..FakePolar::enabled()
		};
		assert_eq!(
			polar_credits_product_id(&cache, &polar, "prod_env")
				.await
				.unwrap()
				.as_deref(),
			Some("prod_env")
		);
		assert_eq!(polar.calls("list_one_time_products"), 0);
		for _ in 0..2 {
			assert_eq!(
				polar_credits_product_id(&cache, &polar, "")
					.await
					.unwrap()
					.as_deref(),
				Some("prod_credits")
			);
		}
		assert_eq!(polar.calls("list_one_time_products"), 1);
	}

	#[tokio::test]
	async fn plans_fall_back_to_the_catalog_by_product_id() {
		let cache = CatalogCache::default();
		let polar = FakePolar {
			products: vec![product("prod_g", "Growth", json!({}))],
			..FakePolar::enabled()
		};
		assert_eq!(
			plan_id_from_polar_product(&cache, Some("prod_g"), Some("Renamed"), None, Some(&polar))
				.await
				.unwrap(),
			Some(PlanId::Startup)
		);
		assert_eq!(
			plan_id_from_polar_product::<FakePolar>(&cache, Some("prod_g"), None, None, None)
				.await
				.unwrap(),
			None
		);
	}
}
