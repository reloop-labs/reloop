//! TXT helpers (`tools/src/lib/dns-txt.ts`, `lib/txt-tags.ts`).

use std::collections::BTreeMap;

/// `flattenTxt`: each record's character-strings joined, trimmed; empty
/// records dropped.
pub fn flatten_txt<S: AsRef<str>>(records: &[Vec<S>]) -> Vec<String> {
	records
		.iter()
		.map(|chunks| {
			chunks
				.iter()
				.map(AsRef::as_ref)
				.collect::<String>()
				.trim()
				.to_string()
		})
		.filter(|record| !record.is_empty())
		.collect()
}

/// `findRecordsByPrefix`, case-insensitive (`v=spf1`, `v=DMARC1`).
pub fn find_records_by_prefix<'a>(records: &'a [String], prefix: &str) -> Vec<&'a String> {
	let needle = prefix.to_ascii_lowercase();
	records
		.iter()
		.filter(|record| {
			let trimmed = record.trim();
			trimmed
				.get(..needle.len())
				.is_some_and(|head| head.eq_ignore_ascii_case(&needle))
		})
		.collect()
}

/// `parseTxtTags`: `k=v; k2=v2` (BIMI, DMARC, DKIM). Keys lowercased; the
/// last occurrence of a key wins, as in TypeScript.
pub fn parse_txt_tags(record: &str) -> BTreeMap<String, String> {
	let mut tags = BTreeMap::new();
	for part in record.split(';') {
		let trimmed = part.trim();
		let Some(eq) = trimmed.find('=') else {
			continue;
		};
		if eq == 0 {
			continue;
		}
		let key = trimmed[..eq].trim().to_lowercase();
		if !key.is_empty() {
			tags.insert(key, trimmed[eq + 1..].trim().to_string());
		}
	}
	tags
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn flattens_and_drops_empty() {
		let records = vec![vec!["v=spf1 ", "include:x -all"], vec!["  "], vec!["a"]];
		assert_eq!(flatten_txt(&records), ["v=spf1 include:x -all", "a"]);
	}

	#[test]
	fn prefix_match_is_case_insensitive_and_multibyte_safe() {
		let records = vec![
			"V=SPF1 -all".to_string(),
			"v=DMARC1; p=none".to_string(),
			"ü".to_string(),
		];
		assert_eq!(find_records_by_prefix(&records, "v=spf1"), [&records[0]]);
		assert_eq!(find_records_by_prefix(&records, "v=dmarc1"), [&records[1]]);
		assert!(find_records_by_prefix(&records, "v").len() == 2);
	}

	#[test]
	fn tags() {
		let tags = parse_txt_tags("v=BIMI1; L=https://x/logo.svg ;a=; =bad; noeq; l=last");
		assert_eq!(tags.get("v").map(String::as_str), Some("BIMI1"));
		assert_eq!(tags.get("l").map(String::as_str), Some("last"));
		assert_eq!(tags.get("a").map(String::as_str), Some(""));
		assert_eq!(tags.len(), 3);
	}
}
