//! Product name shown in platform mail and pages. Port of `@reloop/brand`.
//!
//! `APP_NAME` unset or `Reloop` gives `Reloop`; anything else gives
//! `Self-hosted Reloop × <name>`, so a self-hosted install can never pose as
//! the hosted product.

use std::sync::LazyLock;

pub const DEFAULT_APP_NAME: &str = "Reloop";

/// `resolveAppName`. An already-prefixed value is not prefixed twice.
pub fn resolve_app_name(value: Option<&str>) -> String {
	static SELF_HOSTED_PREFIX: LazyLock<regex::Regex> = LazyLock::new(|| {
		regex::Regex::new(r"(?i)^self-hosted\s+reloop\s*×\s*").expect("valid regex")
	});
	let trimmed = value.unwrap_or_default().trim();
	let name = SELF_HOSTED_PREFIX.replace(trimmed, "");
	let name = name.trim();
	if name.is_empty() || name.eq_ignore_ascii_case(DEFAULT_APP_NAME) {
		return DEFAULT_APP_NAME.to_string();
	}
	format!("Self-hosted {DEFAULT_APP_NAME} × {name}")
}

/// `appName`: [`resolve_app_name`] of `APP_NAME`, read once.
pub fn app_name() -> &'static str {
	static APP_NAME: LazyLock<String> =
		LazyLock::new(|| resolve_app_name(std::env::var("APP_NAME").ok().as_deref()));
	&APP_NAME
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn default_and_reloop_resolve_to_reloop() {
		assert_eq!(resolve_app_name(None), "Reloop");
		assert_eq!(resolve_app_name(Some("")), "Reloop");
		assert_eq!(resolve_app_name(Some("  reloop ")), "Reloop");
	}

	#[test]
	fn custom_names_are_marked_self_hosted_once() {
		assert_eq!(resolve_app_name(Some("Acme")), "Self-hosted Reloop × Acme");
		assert_eq!(
			resolve_app_name(Some("Self-hosted Reloop × Acme")),
			"Self-hosted Reloop × Acme"
		);
		assert_eq!(
			resolve_app_name(Some("self-hosted  RELOOP×Acme")),
			"Self-hosted Reloop × Acme"
		);
		assert_eq!(
			resolve_app_name(Some("Self-hosted Reloop × Reloop")),
			"Reloop"
		);
	}
}
