//! `/v1/events/*`: the organization's custom events (automation triggers,
//! unrelated to outbound webhooks) and `track`.

pub mod create;
pub mod delete;
pub mod get;
pub mod list;
pub mod track;
pub mod update;

use std::collections::HashSet;

use crate::{
	db::NewProperty,
	js,
	models::{PropertyInput, PropertyTypeName},
};

/// Properties to write: names trimmed, blank and repeated names dropped
/// (first wins), as the TS `dedupeProperties`.
pub fn dedupe_properties(input: &[PropertyInput]) -> Vec<NewProperty<'_>> {
	let mut seen = HashSet::new();
	input
		.iter()
		.filter_map(|p| {
			let name = js::js_trim(&p.name);
			(!name.is_empty() && seen.insert(name)).then(|| NewProperty {
				name,
				property_type: p.property_type.unwrap_or(PropertyTypeName::String).as_str(),
				required: p.required.unwrap_or(false),
				default_value: p.default_value.as_deref(),
				description: p.description.as_deref(),
			})
		})
		.collect()
}

#[cfg(test)]
mod tests {
	use super::*;

	fn input(name: &str) -> PropertyInput {
		PropertyInput {
			name: name.into(),
			property_type: None,
			required: None,
			default_value: None,
			description: None,
		}
	}

	#[test]
	fn dedupes_by_trimmed_name() {
		let props = [input("plan"), input(" plan "), input("seats")];
		let out = dedupe_properties(&props);
		let names: Vec<&str> = out.iter().map(|p| p.name).collect();
		assert_eq!(names, ["plan", "seats"]);
		assert_eq!(out[0].property_type, "string");
		assert!(!out[0].required);
	}
}
