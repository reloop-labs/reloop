//! Batch input parsing (`csv-parser.ts`): a CSV / TXT upload or a JSON
//! array becomes a de-duplicated address list.
//!
//! Unlike TS, the 1,000-address cap applies to the rows **before**
//! de-duplication, so no input is parsed or de-duplicated past it.

use std::collections::HashSet;

use reloop_service::ApiResult;

use super::errors;
use crate::{config::limits::MAX_BATCH_ADDRESSES, routes::tools::temp_email_checker::js::js_trim};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBatch {
	pub emails: Vec<String>,
	pub total_uploaded: u32,
	pub total_unique: u32,
	pub duplicates_removed: u32,
}

/// `EMAIL_HEADER_REGEX`:
/// `^(?:e[-_]?mail(?:[-_]?address)?|mail|contact|recipient)$`, ASCII
/// case-insensitive.
fn is_email_header(cell: &str) -> bool {
	let lower = cell.to_ascii_lowercase();
	if matches!(lower.as_str(), "mail" | "contact" | "recipient") {
		return true;
	}
	let Some(rest) = lower.strip_prefix('e') else {
		return false;
	};
	let rest = rest
		.strip_prefix('-')
		.or_else(|| rest.strip_prefix('_'))
		.unwrap_or(rest);
	let Some(rest) = rest.strip_prefix("mail") else {
		return false;
	};
	if rest.is_empty() {
		return true;
	}
	let rest = rest
		.strip_prefix('-')
		.or_else(|| rest.strip_prefix('_'))
		.unwrap_or(rest);
	rest == "address"
}

/// `cleanCell`: trim, drop one leading and one trailing quote, trim again.
fn clean_cell(raw: &str) -> &str {
	let cell = js_trim(raw);
	let cell = cell.strip_prefix(['"', '\'']).unwrap_or(cell);
	let cell = cell.strip_suffix(['"', '\'']).unwrap_or(cell);
	js_trim(cell)
}

/// Keeps the first spelling of each address (case-insensitive).
fn dedupe(raw: Vec<String>) -> ParsedBatch {
	let total_uploaded = raw.len() as u32;
	let mut seen = HashSet::with_capacity(raw.len());
	let mut emails = Vec::with_capacity(raw.len());
	for address in raw {
		if seen.insert(address.to_lowercase()) {
			emails.push(address);
		}
	}
	let total_unique = emails.len() as u32;
	ParsedBatch {
		emails,
		total_uploaded,
		total_unique,
		duplicates_removed: total_uploaded - total_unique,
	}
}

/// `parseCsvOrTextContent`.
pub fn parse_csv_or_text(content: &str) -> ApiResult<ParsedBatch> {
	let sanitized = js_trim(content.strip_prefix('\u{FEFF}').unwrap_or(content));
	if sanitized.is_empty() {
		return Err(errors::empty_file());
	}

	// `split(/\r?\n/)`: a lone `\r` is not a line break. Lazy, so a file
	// over the cap stops being read at row 1,001.
	let mut lines = sanitized
		.split('\n')
		.map(|line| js_trim(line.strip_suffix('\r').unwrap_or(line)))
		.filter(|line| !line.is_empty())
		.peekable();
	let Some(first) = lines.peek().copied() else {
		return Err(errors::empty_rows());
	};

	let delimiter = [',', ';', '\t'].into_iter().find(|d| first.contains(*d));
	let mut column = 0;
	let mut skip_header = false;
	match delimiter {
		Some(delimiter) => {
			if let Some(found) = first
				.split(delimiter)
				.position(|cell| is_email_header(clean_cell(cell)))
			{
				column = found;
				skip_header = true;
			}
		}
		None if is_email_header(clean_cell(first)) => skip_header = true,
		None => {}
	}
	if skip_header {
		lines.next();
	}

	let mut extracted = Vec::new();
	for line in lines {
		let value = match delimiter {
			Some(delimiter) => {
				let mut cells = line.split(delimiter);
				let first_cell = cells.next().unwrap_or_default();
				if column == 0 {
					first_cell
				} else {
					cells.nth(column - 1).unwrap_or(first_cell)
				}
			}
			None => line,
		};
		let cleaned = clean_cell(value);
		if !cleaned.is_empty() {
			if extracted.len() >= MAX_BATCH_ADDRESSES {
				return Err(errors::too_many_rows());
			}
			extracted.push(cleaned.to_string());
		}
	}

	if extracted.is_empty() {
		return Err(errors::no_addresses_in_file());
	}
	Ok(dedupe(extracted))
}

/// `parseJsonEmailArray`. The schema already capped the array at 1,000.
pub fn parse_json_array(emails: &[String]) -> ApiResult<ParsedBatch> {
	if emails.is_empty() {
		return Err(errors::invalid_email_list());
	}
	if emails.len() > MAX_BATCH_ADDRESSES {
		return Err(errors::too_many_rows());
	}
	let extracted: Vec<String> = emails
		.iter()
		.map(|email| js_trim(email))
		.filter(|email| !email.is_empty())
		.map(str::to_string)
		.collect();
	if extracted.is_empty() {
		return Err(errors::no_valid_addresses());
	}
	Ok(dedupe(extracted))
}

#[cfg(test)]
mod tests {
	use serde_json::Value;

	use super::*;

	const GOLDEN: &str = include_str!("testdata/csv.golden.json");

	fn expect(result: ApiResult<ParsedBatch>, case: &Value) {
		match result {
			Ok(parsed) => {
				let ok = &case["ok"];
				assert!(!ok.is_null(), "{case}: TS failed, Rust parsed {parsed:?}");
				assert_eq!(
					serde_json::to_value(&parsed.emails).unwrap(),
					ok["emails"],
					"{case}"
				);
				assert_eq!(parsed.total_uploaded, ok["totalUploaded"], "{case}");
				assert_eq!(parsed.total_unique, ok["totalUnique"], "{case}");
				assert_eq!(parsed.duplicates_removed, ok["duplicatesRemoved"], "{case}");
			}
			Err(error) => {
				assert_eq!(error.body.message, case["err"], "{case}");
				assert_eq!(error.body.why.as_deref(), case["why"].as_str(), "{case}");
				assert_eq!(error.status.as_u16(), 400);
			}
		}
	}

	/// Parity with `parseCsvOrTextContent` / `parseJsonEmailArray`, recorded
	/// from the TS service (`testdata/csv.golden.json`).
	#[test]
	fn matches_ts_golden() {
		let golden: Value = serde_json::from_str(GOLDEN).unwrap();
		for case in golden["csv"].as_array().unwrap() {
			expect(parse_csv_or_text(case["input"].as_str().unwrap()), case);
		}
		for case in golden["json"].as_array().unwrap() {
			let input: Vec<String> = serde_json::from_value(case["input"].clone()).unwrap();
			expect(parse_json_array(&input), case);
		}
	}

	#[test]
	fn headers() {
		for header in [
			"email",
			"E-Mail",
			"e_mail",
			"Email_Address",
			"emailaddress",
			"e-mail-address",
			"MAIL",
			"Contact",
			"recipient",
		] {
			assert!(is_email_header(header), "{header}");
		}
		for header in ["emails", "e--mail", "mail address", "address", "e", ""] {
			assert!(!is_email_header(header), "{header}");
		}
	}

	/// The cap counts rows before de-duplication.
	#[test]
	fn caps_rows_before_deduplicating() {
		let at_cap = "x@y.com\n".repeat(MAX_BATCH_ADDRESSES);
		let parsed = parse_csv_or_text(&at_cap).unwrap();
		assert_eq!(parsed.total_unique, 1);
		assert_eq!(parsed.duplicates_removed, 999);
		let over = format!("{at_cap}x@y.com\n");
		let error = parse_csv_or_text(&over).unwrap_err();
		assert_eq!(error.body.message, "Too many email addresses");
		let many = vec!["a@b.com".to_string(); MAX_BATCH_ADDRESSES + 1];
		assert!(parse_json_array(&many).is_err());
	}
}
