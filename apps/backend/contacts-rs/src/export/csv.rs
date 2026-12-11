//! The export CSV, byte for byte what `export-query.ts` writes: every cell
//! quoted, `"` doubled, rows ended by `\n`, timestamps as `toISOString()`.

use chrono::{NaiveDateTime, SecondsFormat};

pub const HEADER: &str = "Email,First Name,Last Name,Status,Created At,Updated At\n";

/// One exported contact.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ExportRow {
	pub id: String,
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
	pub status: String,
	pub created_at: NaiveDateTime,
	pub updated_at: NaiveDateTime,
}

/// Cells starting with these run as formulas in Excel, Sheets and
/// LibreOffice (CSV / formula injection). Names and emails are API
/// controlled, so such cells get a leading `'` (OWASP).
fn is_formula_trigger(first: char) -> bool {
	matches!(first, '=' | '+' | '-' | '@' | '\t' | '\r')
}

/// Appends `value` as one quoted, neutralised cell.
pub fn push_cell(out: &mut String, value: &str) {
	out.push('"');
	if value.chars().next().is_some_and(is_formula_trigger) {
		out.push('\'');
	}
	for ch in value.chars() {
		if ch == '"' {
			out.push_str("\"\"");
		} else {
			out.push(ch);
		}
	}
	out.push('"');
}

/// `Date.toISOString()` for a UTC `timestamp` column.
pub fn iso(ts: &NaiveDateTime) -> String {
	ts.and_utc().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Appends one row, newline included.
pub fn push_row(out: &mut String, row: &ExportRow) {
	push_cell(out, &row.email);
	out.push(',');
	push_cell(out, row.first_name.as_deref().unwrap_or(""));
	out.push(',');
	push_cell(out, row.last_name.as_deref().unwrap_or(""));
	out.push(',');
	push_cell(out, &row.status);
	out.push(',');
	push_cell(out, &iso(&row.created_at));
	out.push(',');
	push_cell(out, &iso(&row.updated_at));
	out.push('\n');
}

#[cfg(test)]
mod tests {
	use super::*;

	fn cell(value: &str) -> String {
		let mut out = String::new();
		push_cell(&mut out, value);
		out
	}

	/// Expected values are what `csvEscape` in export-query.ts returns.
	#[test]
	fn cells_match_the_typescript() {
		assert_eq!(cell(""), r#""""#);
		assert_eq!(cell("a@b.c"), r#""a@b.c""#);
		assert_eq!(cell(r#"say "hi", ok"#), r#""say ""hi"", ok""#);
		assert_eq!(cell("line\nbreak"), "\"line\nbreak\"");
		assert_eq!(cell("=HYPERLINK(\"x\")"), r#""'=HYPERLINK(""x"")""#);
		assert_eq!(cell("+1"), r#""'+1""#);
		assert_eq!(cell("-1"), r#""'-1""#);
		assert_eq!(cell("@SUM(A1)"), r#""'@SUM(A1)""#);
		assert_eq!(cell("\tx"), "\"'\tx\"");
		assert_eq!(cell("\rx"), "\"'\rx\"");
		// Only the first character counts; a quote cannot hide a trigger
		// because the whole cell is quoted.
		assert_eq!(cell("a=1"), r#""a=1""#);
		assert_eq!(cell("\"=1"), r#""""=1""#);
		assert_eq!(cell("ü=1"), r#""ü=1""#);
	}

	#[test]
	fn rows_match_the_typescript() {
		let ts = chrono::DateTime::from_timestamp_millis(1_765_400_000_123)
			.unwrap()
			.naive_utc();
		let row = ExportRow {
			id: "con_1".into(),
			email: "a@b.c".into(),
			first_name: Some("=cmd".into()),
			last_name: None,
			status: "subscribed".into(),
			created_at: ts,
			updated_at: ts,
		};
		let mut out = String::from(HEADER);
		push_row(&mut out, &row);
		assert_eq!(
			out,
			"Email,First Name,Last Name,Status,Created At,Updated At\n\
			 \"a@b.c\",\"'=cmd\",\"\",\"subscribed\",\"2025-12-10T20:53:20.123Z\",\"2025-12-10T20:53:20.123Z\"\n"
		);
	}
}
