//! The webhook event catalog (`@reloop/webhook-events`), embedded from
//! `assets/webhook-events.json`. Regenerate it with
//! `bun scripts/export-assets.ts`; CI runs it with `--check`.
//!
//! - Create and update accept **active** event ids only.
//! - Trigger and test events accept any **known** id, so existing
//!   inactive/legacy subscriptions can still be exercised.
//! - Responses return whatever is stored, even ids no longer in the catalog.

use std::{collections::HashMap, sync::LazyLock};

use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CatalogEntry {
	id: String,
	is_active: bool,
}

/// id → active, in a map for O(1) checks.
static CATALOG: LazyLock<HashMap<String, bool>> = LazyLock::new(|| {
	let entries: Vec<CatalogEntry> =
		serde_json::from_str(include_str!("../assets/webhook-events.json"))
			.expect("assets/webhook-events.json is a JSON array of {id, isActive}");
	entries.into_iter().map(|e| (e.id, e.is_active)).collect()
});

/// Subscribable (create/update).
pub fn is_active_event(id: &str) -> bool {
	CATALOG.get(id).copied().unwrap_or(false)
}

/// Any catalog event (trigger, sign/send test event).
pub fn is_known_event(id: &str) -> bool {
	CATALOG.contains_key(id)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn catalog_matches_the_typescript_package_shape() {
		assert!(is_active_event("email.sent"));
		assert!(is_known_event("email.sent"));
		// Legacy ids stay known but cannot be subscribed to.
		assert!(is_known_event("domain.list"));
		assert!(!is_active_event("domain.list"));
		assert!(!is_known_event("email.sent "));
		assert!(!is_known_event("nope"));
		assert!(CATALOG.values().filter(|active| **active).count() >= 10);
	}
}
