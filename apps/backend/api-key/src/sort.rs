//! The `sort` query of `GET /v1`: `field:order` rules turned into `ORDER BY`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortField {
	Name,
	Prefix,
	LastUsed,
	Status,
	CreatedAt,
}

impl SortField {
	fn parse(value: &str) -> Option<Self> {
		Some(match value {
			"name" => Self::Name,
			"prefix" => Self::Prefix,
			"lastUsed" => Self::LastUsed,
			"status" => Self::Status,
			"createdAt" => Self::CreatedAt,
			_ => return None,
		})
	}

	/// The `apikey` column each field sorts by.
	fn column(self) -> &'static str {
		match self {
			Self::Name => "apikey.name",
			Self::Prefix => "apikey.start",
			Self::LastUsed => "apikey.last_request",
			Self::Status => "apikey.enabled",
			Self::CreatedAt => "apikey.created_at",
		}
	}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortRule {
	pub field: SortField,
	pub descending: bool,
}

pub const DEFAULT_SORT: SortRule = SortRule {
	field: SortField::CreatedAt,
	descending: true,
};

/// Valid `field:order` tokens, first occurrence of a field wins; anything
/// unusable falls back to `createdAt:desc`.
pub fn parse_api_key_sort(sort: Option<&str>) -> Vec<SortRule> {
	let Some(sort) = sort.filter(|s| !s.trim().is_empty()) else {
		return vec![DEFAULT_SORT];
	};
	let mut rules: Vec<SortRule> = Vec::new();
	for token in sort.split(',') {
		let mut parts = token.split(':');
		let (Some(raw_field), Some(raw_order)) = (parts.next(), parts.next()) else {
			continue;
		};
		let Some(field) = SortField::parse(raw_field) else {
			continue;
		};
		let descending = match raw_order {
			"asc" => false,
			"desc" => true,
			_ => continue,
		};
		if rules.iter().any(|rule| rule.field == field) {
			continue;
		}
		rules.push(SortRule { field, descending });
	}
	if rules.is_empty() {
		vec![DEFAULT_SORT]
	} else {
		rules
	}
}

/// True for the default `createdAt:desc` order, the only one cursors support.
pub fn is_default_sort(rules: &[SortRule]) -> bool {
	rules == [DEFAULT_SORT]
}

/// `ORDER BY` terms, with `id DESC` as a stable tie-breaker.
pub fn order_by(rules: &[SortRule]) -> String {
	rules
		.iter()
		.map(|rule| {
			format!(
				"{} {}",
				rule.field.column(),
				if rule.descending { "desc" } else { "asc" }
			)
		})
		.chain(std::iter::once("apikey.id desc".to_string()))
		.collect::<Vec<_>>()
		.join(", ")
}

/// `ORDER BY` for cursor pagination: milliseconds (what a cursor holds), then id.
pub const CURSOR_ORDER_BY: &str =
	"date_trunc('milliseconds', apikey.created_at) desc, apikey.id desc";

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn keeps_valid_unique_rules_and_falls_back_to_the_default() {
		assert_eq!(parse_api_key_sort(None), vec![DEFAULT_SORT]);
		assert_eq!(parse_api_key_sort(Some("  ")), vec![DEFAULT_SORT]);
		assert_eq!(
			parse_api_key_sort(Some("name:asc,status:desc,name:desc,bogus:asc,lastUsed:up")),
			vec![
				SortRule {
					field: SortField::Name,
					descending: false
				},
				SortRule {
					field: SortField::Status,
					descending: true
				},
			]
		);
		assert_eq!(parse_api_key_sort(Some("nope:asc")), vec![DEFAULT_SORT]);
	}

	#[test]
	fn default_detection() {
		assert!(is_default_sort(&parse_api_key_sort(Some("createdAt:desc"))));
		assert!(!is_default_sort(&parse_api_key_sort(Some("createdAt:asc"))));
		assert!(!is_default_sort(&parse_api_key_sort(Some(
			"createdAt:desc,name:asc"
		))));
	}

	#[test]
	fn order_by_maps_columns_and_appends_id() {
		assert_eq!(
			order_by(&parse_api_key_sort(Some("prefix:asc,lastUsed:desc"))),
			"apikey.start asc, apikey.last_request desc, apikey.id desc"
		);
		assert_eq!(
			order_by(&parse_api_key_sort(Some("status:asc"))),
			"apikey.enabled asc, apikey.id desc"
		);
	}
}
