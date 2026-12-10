use std::str::FromStr;

/// Reads an env var, falling back when it is unset or empty.
pub fn env_or(name: &str, fallback: &str) -> String {
	match std::env::var(name) {
		Ok(value) if !value.is_empty() => value,
		_ => fallback.to_string(),
	}
}

/// Reads an optional env var; unset and empty are both `None`.
pub fn env_opt(name: &str) -> Option<String> {
	std::env::var(name)
		.ok()
		.filter(|value| !value.trim().is_empty())
}

/// Parses an env var, falling back when it is unset or does not parse.
pub fn env_parse<T: FromStr>(name: &str, fallback: T) -> T {
	std::env::var(name)
		.ok()
		.and_then(|value| value.trim().parse().ok())
		.unwrap_or(fallback)
}

pub fn node_env() -> String {
	env_or("NODE_ENV", "development")
}

pub fn is_production() -> bool {
	node_env() == "production"
}

/// Known insecure defaults that must never be used in production.
pub const KNOWN_INSECURE_INTERNAL_SECRETS: &[&str] = &["reloop_internal_secret_default_123"];

/// In production, known default internal secrets are dropped (internal auth
/// disabled) so a misconfigured deploy cannot be impersonated.
pub fn sanitize_internal_secret(secret: Option<String>) -> Option<String> {
	let secret = secret.filter(|s| !s.is_empty())?;
	if is_production() && KNOWN_INSECURE_INTERNAL_SECRETS.contains(&secret.as_str()) {
		tracing::error!(
			"RELOOP_INTERNAL_SECRET is a known insecure default; internal service auth is disabled. Set a strong unique secret."
		);
		return None;
	}
	Some(secret)
}
