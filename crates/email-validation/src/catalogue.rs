//! The vendored catalogue (`packages/email-validation/data`), embedded at
//! compile time and parsed once per process on first use.
//!
//! Lookup order is exceptions → exact → wildcard, as in the TypeScript
//! package: the allowlist wins outright. Wildcards match on label
//! boundaries; a subdomain of an *exactly* listed domain is not flagged.
//!
//! `data/local/domains.txt` and `data/local/mx-domains.txt`, which the TS
//! loader also reads when present, do not exist today. Add an
//! `include_str!` here if one is ever created.

use std::{borrow::Cow, collections::HashSet, sync::LazyLock};

use crate::types::DisposableMatch;

macro_rules! data {
	($path:literal) => {
		include_str!(concat!(
			env!("CARGO_MANIFEST_DIR"),
			"/../../packages/email-validation/data/",
			$path
		))
	};
}

const UPSTREAM_DOMAINS: &str = data!("upstream/domains.txt");
const UPSTREAM_WILDCARDS: &str = data!("upstream/wildcards.txt");
const UPSTREAM_EXCEPTIONS: &str = data!("upstream/exceptions.txt");
const UPSTREAM_MX_DOMAINS: &str = data!("upstream/mx-domains.txt");
const LOCAL_WILDCARDS: &str = data!("local/wildcards.txt");
const LOCAL_EXCEPTIONS: &str = data!("local/exceptions.txt");
const LOCAL_FREE_PROVIDERS: &str = data!("local/free-providers.txt");
const LOCAL_ROLE_LOCAL_PARTS: &str = data!("local/role-local-parts.txt");
const LOCAL_DISPOSABLE_MX_IPS: &str = data!("local/disposable-mx-ips.txt");

type Set = HashSet<Cow<'static, str>>;

/// Non-empty, non-comment lines, trimmed and lowercased. Lines that are
/// already clean (all of the 230k upstream ones) are borrowed, not copied.
fn entries(text: &'static str) -> impl Iterator<Item = Cow<'static, str>> {
	text.lines().filter_map(|line| {
		let trimmed = line.trim();
		if trimmed.is_empty() || trimmed.starts_with('#') {
			return None;
		}
		Some(
			if trimmed.bytes().any(|b| b.is_ascii_uppercase()) || !trimmed.is_ascii() {
				Cow::Owned(trimmed.to_lowercase())
			} else {
				Cow::Borrowed(trimmed)
			},
		)
	})
}

fn set(texts: &[&'static str]) -> Set {
	texts.iter().flat_map(|text| entries(text)).collect()
}

fn strip_wildcard(entry: Cow<'static, str>) -> Cow<'static, str> {
	match entry {
		Cow::Borrowed(s) => Cow::Borrowed(s.strip_prefix("*.").unwrap_or(s)),
		Cow::Owned(s) => match s.strip_prefix("*.") {
			Some(rest) => Cow::Owned(rest.to_string()),
			None => Cow::Owned(s),
		},
	}
}

/// The catalogue's sets. Public so tests (and callers with their own data)
/// can build one; most code uses [`catalogue()`].
#[derive(Debug, Default, Clone)]
pub struct Catalogue {
	pub disposable: Set,
	/// Wildcard suffixes without their `*.` prefix.
	pub wildcards: Set,
	pub allowlist: Set,
	pub free_providers: Set,
	pub role_local_parts: Set,
	pub disposable_mx: Set,
	pub disposable_mx_ips: Set,
}

/// The result of [`Catalogue::match_disposable`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisposableLookup {
	pub matched: Option<DisposableMatch>,
	pub allowlisted: bool,
}

/// `domain`, then each parent: `a.b.c`, `b.c`, `c`.
fn suffixes(domain: &str) -> impl Iterator<Item = &str> {
	std::iter::once(domain).chain(domain.match_indices('.').map(|(i, _)| &domain[i + 1..]))
}

impl Catalogue {
	/// Parses the embedded data files.
	pub fn embedded() -> Self {
		Self {
			disposable: set(&[UPSTREAM_DOMAINS]),
			wildcards: [UPSTREAM_WILDCARDS, LOCAL_WILDCARDS]
				.iter()
				.flat_map(|text| entries(text))
				.map(strip_wildcard)
				.collect(),
			allowlist: set(&[UPSTREAM_EXCEPTIONS, LOCAL_EXCEPTIONS]),
			free_providers: set(&[LOCAL_FREE_PROVIDERS]),
			role_local_parts: set(&[LOCAL_ROLE_LOCAL_PARTS]),
			disposable_mx: set(&[UPSTREAM_MX_DOMAINS]),
			disposable_mx_ips: set(&[LOCAL_DISPOSABLE_MX_IPS]),
		}
	}

	/// `matchDisposable`: exceptions → exact → wildcard. `domain` must already
	/// be lowercase ASCII (as [`crate::parse_input`] returns it).
	pub fn match_disposable(&self, domain: &str) -> DisposableLookup {
		if self.allowlist.contains(domain) {
			return DisposableLookup {
				matched: None,
				allowlisted: true,
			};
		}
		if self.disposable.contains(domain) {
			return DisposableLookup {
				matched: Some(DisposableMatch::Exact {
					domain: domain.to_string(),
				}),
				allowlisted: false,
			};
		}
		let matched = suffixes(domain)
			.find(|suffix| self.wildcards.contains(*suffix))
			.map(|suffix| DisposableMatch::Wildcard {
				domain: domain.to_string(),
				pattern: format!("*.{suffix}"),
			});
		DisposableLookup {
			matched,
			allowlisted: false,
		}
	}

	pub fn is_free_provider(&self, domain: &str) -> bool {
		self.free_providers.contains(domain)
	}

	pub fn is_role_local_part(&self, local_part: &str) -> bool {
		self.role_local_parts.contains(local_part)
	}

	/// The MX host or any parent is a known disposable mail host.
	pub fn is_disposable_mx_host(&self, mx_host: &str) -> bool {
		let clean = mx_host.trim().trim_end_matches('.').to_ascii_lowercase();
		!clean.is_empty() && suffixes(&clean).any(|suffix| self.disposable_mx.contains(suffix))
	}

	pub fn is_disposable_mx_ip(&self, ip: &str) -> bool {
		self.disposable_mx_ips.contains(ip.trim())
	}
}

static CATALOGUE: LazyLock<Catalogue> = LazyLock::new(Catalogue::embedded);

/// The embedded catalogue, parsed on first use.
pub fn catalogue() -> &'static Catalogue {
	&CATALOGUE
}

/// Parses the catalogue now (at boot) instead of on the first request.
/// Returns `(disposable domains, wildcard suffixes)`, like `warmCatalogue`.
pub fn warm_catalogue() -> (usize, usize) {
	let catalogue = catalogue();
	(catalogue.disposable.len(), catalogue.wildcards.len())
}

pub fn match_disposable(domain: &str) -> DisposableLookup {
	catalogue().match_disposable(domain)
}

pub fn is_free_provider(domain: &str) -> bool {
	catalogue().is_free_provider(domain)
}

pub fn is_role_local_part(local_part: &str) -> bool {
	catalogue().is_role_local_part(local_part)
}

pub fn is_disposable_mx_host(mx_host: &str) -> bool {
	catalogue().is_disposable_mx_host(mx_host)
}

pub fn is_disposable_mx_ip(ip: &str) -> bool {
	catalogue().is_disposable_mx_ip(ip)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn suffixes_walk_label_boundaries() {
		assert_eq!(
			suffixes("a.b.example").collect::<Vec<_>>(),
			["a.b.example", "b.example", "example"]
		);
	}

	#[test]
	fn entries_skip_comments_and_lowercase() {
		let parsed: Vec<_> = entries("# c\n\n  Foo.COM \nbar.com\n").collect();
		assert_eq!(parsed, ["foo.com", "bar.com"]);
		assert!(matches!(parsed[1], Cow::Borrowed(_)));
	}
}
