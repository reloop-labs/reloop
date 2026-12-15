//! Step 5 (`resolveTemplate_step5`): template by id or slug, latest major
//! version's rendered HTML, variables (template defaults, recipient values,
//! request values) through `reloop_send::template_vars`, reserved variables,
//! the derived text part (`reloop_send::html_to_text`).

use reloop_send::{
	html_to_text::html_to_text,
	template_vars::{JsObject, fill_triple_brace_vars, js_string},
};
use serde_json::Value;

use super::{
	db,
	recipient_vars::{RecipientVars, resolve_recipient_vars, uses_recipient_vars},
};
use crate::{
	errors,
	errors::SendResult,
	js::js_trim,
	models::{HeaderMap, OneOrMany, TemplateRef},
	state::AppState,
};

/// `(templateRecord.variables as any[]) || []` iterated with `for...of`, as
/// drizzle reads the jsonb column: a JSON string holding JSON is parsed
/// again (`PgJsonb.mapFromDriverValue`). An array yields its items, any
/// other string its characters (none of which is a variable), null nothing;
/// a number, boolean or object is not iterable, a TypeError (500) in TS.
fn template_variable_items(variables: Option<Value>) -> SendResult<Vec<Value>> {
	let variables = match variables {
		Some(Value::String(text)) => serde_json::from_str(&text).unwrap_or(Value::String(text)),
		Some(other) => other,
		None => Value::Null,
	};
	match variables {
		Value::Array(items) => Ok(items),
		Value::String(_) | Value::Null => Ok(Vec::new()),
		other => Err(anyhow::anyhow!("template variables are not iterable: {other}").into()),
	}
}

/// Who the email goes to, for the reserved per-recipient variables.
pub struct Recipient<'a> {
	pub from: &'a str,
	pub to: &'a OneOrMany,
	pub reply_to: Option<&'a OneOrMany>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTemplate {
	pub final_subject: String,
	pub final_html: Option<String>,
	pub final_text: Option<String>,
	/// List-Unsubscribe headers for an email with an unsubscribe link.
	pub recipient_headers: HeaderMap,
}

/// A JS truthy string.
fn truthy(value: Option<&str>) -> bool {
	value.is_some_and(|v| !v.is_empty())
}

/// `fillTripleBraceVars` on a part when it is truthy.
fn fill(part: &mut Option<String>, vars: &JsObject, html: bool) {
	if let Some(value) = part.as_mut().filter(|v| !v.is_empty()) {
		*value = fill_triple_brace_vars(value, vars, html);
	}
}

/// `resolveReserved`: FIRST_NAME, EMAIL, UNSUBSCRIBE_URL, ... are only
/// looked up when the email actually uses one. A lookup is kept once made;
/// "not used" is not, so a later call checks the parts again.
async fn resolve_reserved(
	resolved: &mut Option<RecipientVars>,
	state: &AppState,
	organization_id: &str,
	recipient: Option<&Recipient<'_>>,
	parts: [Option<&str>; 3],
) -> SendResult<()> {
	let Some(recipient) = recipient else {
		return Ok(());
	};
	if resolved.is_some() || !uses_recipient_vars(&parts) {
		return Ok(());
	}
	*resolved = Some(resolve_recipient_vars(state, organization_id, recipient, &parts).await?);
	Ok(())
}

/// `resolveTemplate_step5`.
pub async fn resolve_template_step5(
	state: &AppState,
	organization_id: &str,
	template: Option<&TemplateRef>,
	subject: &str,
	html: Option<&str>,
	text: Option<&str>,
	recipient: Option<Recipient<'_>>,
) -> SendResult<ResolvedTemplate> {
	let mut final_subject = subject.to_string();
	let mut final_html = html.map(str::to_string);
	let mut final_text = text.map(str::to_string);
	let mut resolved: Option<RecipientVars> = None;

	let id = template
		.and_then(|t| t.id.as_deref())
		.filter(|v| !v.is_empty());
	let slug = template
		.and_then(|t| t.slug.as_deref())
		.filter(|v| !v.is_empty());
	if template.is_some() && id.is_none() && slug.is_none() {
		return Err(errors::template_ref_required().into());
	}

	if let Some(template) = template.filter(|_| id.is_some() || slug.is_some()) {
		let Some(record) =
			db::find_template(&state.db, organization_id, id, slug.unwrap_or_default()).await?
		else {
			return Err(match id {
				Some(id) => errors::template_not_found(id),
				None => errors::template_slug_not_found(slug.unwrap_or_default()),
			}
			.into());
		};

		let latest_rendered_html = db::latest_major_rendered_html(&state.db, &record.id)
			.await?
			.flatten();

		if let Some(subject) = record.subject.as_deref().filter(|s| !s.is_empty()) {
			final_subject = subject.to_string();
		}
		if let Some(rendered) = latest_rendered_html.filter(|h| !h.is_empty()) {
			final_html = Some(rendered);
		}

		// 1. Populate default fallback values defined on the template.
		let mut final_variables = JsObject::new();
		for v in template_variable_items(record.variables)? {
			let Value::Object(v) = v else {
				continue;
			};
			let Some(name) = v.get("name").filter(|n| js_truthy(n)) else {
				continue;
			};
			match v.get("defaultValue") {
				None | Some(Value::Null) => {}
				Some(default_value) => {
					final_variables.set(&js_string(name), js_string(default_value));
				}
			}
		}

		// 2. Per-recipient values (contact name, unsubscribe link) beat the
		// template's defaults, but an empty one keeps the default.
		resolve_reserved(
			&mut resolved,
			state,
			organization_id,
			recipient.as_ref(),
			[
				Some(final_subject.as_str()),
				final_html.as_deref(),
				final_text.as_deref(),
			],
		)
		.await?;
		if let Some(reserved) = &resolved {
			for (key, value) in reserved.vars.iter() {
				if !value.is_empty() {
					final_variables.set(key, value.clone());
				}
			}
		}

		// 3. Override with request-specific variables.
		if let Some(variables) = &template.variables {
			for (key, value) in variables {
				final_variables.set(key, js_string(value));
			}
		}

		// 4. Substitute placeholders. Values are HTML-escaped in the HTML
		// body only; subject and text are not HTML.
		if !final_subject.is_empty() {
			final_subject = fill_triple_brace_vars(&final_subject, &final_variables, false);
		}
		fill(&mut final_html, &final_variables, true);
		fill(&mut final_text, &final_variables, false);
	}

	// Reserved placeholders still left (raw HTML sends, or empty values) get
	// the recipient's values, so no `{{{unsubscribe_url}}}` goes out as-is.
	resolve_reserved(
		&mut resolved,
		state,
		organization_id,
		recipient.as_ref(),
		[
			Some(final_subject.as_str()),
			final_html.as_deref(),
			final_text.as_deref(),
		],
	)
	.await?;
	if let Some(reserved) = &resolved {
		if !final_subject.is_empty() {
			final_subject = fill_triple_brace_vars(&final_subject, &reserved.vars, false);
		}
		fill(&mut final_html, &reserved.vars, true);
		fill(&mut final_text, &reserved.vars, false);
	}

	if !truthy(final_html.as_deref()) && !truthy(final_text.as_deref()) {
		return Err(errors::missing_email_body().into());
	}

	// HTML-only send: derive the text/plain part so the message goes out as
	// multipart/alternative. Done after template substitution so the text
	// matches the rendered HTML, and before tracking injection so it carries
	// the real link targets rather than redirect URLs.
	if let Some(html) = final_html.as_deref().filter(|h| !h.is_empty())
		&& js_trim(final_text.as_deref().unwrap_or("")).is_empty()
	{
		// More than 10,000 nested elements overflowed the JS stack: a 500.
		let derived =
			html_to_text(html).map_err(|_| anyhow::anyhow!("Maximum call stack size exceeded."))?;
		final_text = (!derived.is_empty()).then_some(derived);
	}

	Ok(ResolvedTemplate {
		final_subject,
		final_html,
		final_text,
		recipient_headers: resolved.map(|r| r.headers).unwrap_or_default(),
	})
}

/// JS truthiness of a JSON value (`v.name`).
fn js_truthy(value: &Value) -> bool {
	match value {
		Value::Null => false,
		Value::Bool(b) => *b,
		Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
		Value::String(s) => !s.is_empty(),
		Value::Array(_) | Value::Object(_) => true,
	}
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn js_truthiness() {
		assert!(!js_truthy(&json!("")));
		assert!(!js_truthy(&json!(0)));
		assert!(js_truthy(&json!("name")));
		assert!(js_truthy(&json!([])));
	}

	#[test]
	fn fill_skips_empty_parts() {
		let vars: JsObject = [("a", "<b>")].into_iter().collect();
		let mut html = Some("x {{{a}}}".to_string());
		fill(&mut html, &vars, true);
		assert_eq!(html.as_deref(), Some("x &lt;b&gt;"));
		let mut empty = Some(String::new());
		fill(&mut empty, &vars, true);
		assert_eq!(empty.as_deref(), Some(""));
	}

	/// drizzle parses a jsonb string that holds JSON (recorded in Bun: a
	/// template whose `variables` column is the JSON string `"[...]"` gets
	/// its defaults applied).
	#[test]
	fn template_variables_are_read_like_drizzle() {
		let list = json!([{"name": "company", "defaultValue": "Acme"}]);
		assert_eq!(
			template_variable_items(Some(list.clone())).unwrap(),
			vec![json!({"name": "company", "defaultValue": "Acme"})]
		);
		assert_eq!(
			template_variable_items(Some(Value::String(list.to_string()))).unwrap(),
			vec![json!({"name": "company", "defaultValue": "Acme"})]
		);
		assert!(
			template_variable_items(Some(json!("not json")))
				.unwrap()
				.is_empty()
		);
		assert!(
			template_variable_items(Some(Value::Null))
				.unwrap()
				.is_empty()
		);
		assert!(template_variable_items(None).unwrap().is_empty());
		// `for...of` over a non-iterable: TypeError, a 500.
		assert!(template_variable_items(Some(json!({"a": 1}))).is_err());
		assert!(template_variable_items(Some(json!(5))).is_err());
		assert!(template_variable_items(Some(Value::String("{\"a\":1}".into()))).is_err());
	}
}
