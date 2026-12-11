//! What a `send_email` step sends to one contact (`resolve-email.ts`). Used
//! by the executor at send time and by the routes: activation refuses send
//! steps whose From can't send ([`send_step_problems`]), and the enrollment
//! view shows each send's From/To/Subject ([`resolve_step_email`]).

use std::collections::HashMap;

use serde_json::{Map, Value};
use sqlx::PgPool;

use super::vars::{fill_triple_brace_vars, interpolate};
use crate::{graph::AutomationGraph, js};

/// A send step's `data` (`SendEmailNodeData`). Non-string values count as
/// absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendEmailNodeData {
	/// Template selected in the node picker (source of From/Subject/body).
	pub template_id: Option<String>,
	/// Legacy fields (older nodes; new nodes use the template).
	pub to: Option<String>,
	pub subject: Option<String>,
	pub from: Option<String>,
	pub html: Option<String>,
	pub text: Option<String>,
}

impl SendEmailNodeData {
	pub fn from_data(data: &Map<String, Value>) -> Self {
		let field = |name: &str| data.get(name).and_then(Value::as_str).map(str::to_string);
		Self {
			template_id: field("templateId"),
			to: field("to"),
			subject: field("subject"),
			from: field("from"),
			html: field("html"),
			text: field("text"),
		}
	}

	/// `templateId?.trim()`, empty → `None`.
	pub fn template_id(&self) -> Option<&str> {
		trimmed(self.template_id.as_deref())
	}
}

fn trimmed(value: Option<&str>) -> Option<&str> {
	value.map(js::js_trim).filter(|v| !v.is_empty())
}

/// The contact fields a send uses.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepContact {
	pub email: String,
	pub first_name: Option<String>,
	pub last_name: Option<String>,
}

/// `ResolvedStepEmail`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedStepEmail {
	pub from: Option<String>,
	pub to: String,
	pub subject: String,
	pub template_id: Option<String>,
	pub template_name: Option<String>,
	/// The template's published HTML (defaults filled); `None` when it has
	/// none yet, or the step's own HTML without a template.
	pub html: Option<String>,
}

/// `contactVars`.
pub fn contact_vars(contact: &StepContact) -> HashMap<&'static str, String> {
	let first = contact.first_name.clone().unwrap_or_default();
	let last = contact.last_name.clone().unwrap_or_default();
	HashMap::from([
		("contact.email", contact.email.clone()),
		("contact.firstName", first.clone()),
		("contact.lastName", last.clone()),
		("email", contact.email.clone()),
		("firstName", first),
		("lastName", last),
	])
}

/// `{{{ name }}}` placeholders filled with the template variables' defaults,
/// HTML-escaped as mail fills them at send time (`fillDefaults`).
pub fn fill_defaults(html: &str, variables: &Value) -> String {
	let Some(items) = variables.as_array() else {
		return html.to_string();
	};
	let defaults: Vec<(String, String)> = items
		.iter()
		.filter_map(|v| {
			let name = v.get("name")?.as_str().filter(|n| !n.is_empty())?;
			let default = v.get("defaultValue").filter(|d| !d.is_null())?;
			Some((name.to_string(), js::string(default)))
		})
		.collect();
	fill_triple_brace_vars(html, &defaults, true)
}

#[derive(sqlx::FromRow)]
struct TemplateRow {
	name: String,
	subject: Option<String>,
	variables: Option<Value>,
	from_email: Option<String>,
	rendered_html: Option<String>,
}

/// `resolveStepEmail`: From, To, Subject and HTML the way the send does.
/// With a template (of `organization_id`, not deleted), its From, subject
/// and published HTML win; the step's own values are fallbacks.
pub async fn resolve_step_email(
	db: &PgPool,
	organization_id: &str,
	node: &SendEmailNodeData,
	contact: &StepContact,
) -> sqlx::Result<ResolvedStepEmail> {
	let vars = contact_vars(contact);
	let template_id = node.template_id().map(str::to_string);
	let mut subject = interpolate(node.subject.as_deref().unwrap_or(""), &vars);
	let mut from = trimmed(node.from.as_deref()).map(str::to_string);
	let mut template_name = None;
	let mut html = trimmed(node.html.as_deref()).map(str::to_string);

	if let Some(id) = template_id.as_deref() {
		// One round trip: the template and its latest published version.
		let row: Option<TemplateRow> = sqlx::query_as(
			"SELECT t.name, t.subject, t.variables, v.from_email, v.rendered_html
			 FROM template t
			 LEFT JOIN LATERAL (
			   SELECT tv.from_email, tv.rendered_html FROM template_version tv
			   WHERE tv.template_id = t.id AND tv.is_major = true
			   ORDER BY tv.version DESC LIMIT 1
			 ) v ON true
			 WHERE t.id = $1 AND t.organization_id = $2 AND t.deleted_at IS NULL",
		)
		.bind(id)
		.bind(organization_id)
		.fetch_optional(db)
		.await?;
		if let Some(template) = row {
			template_name = Some(template.name);
			if let Some(s) = template.subject.filter(|s| !s.is_empty()) {
				subject = s;
			}
			if let Some(f) = trimmed(template.from_email.as_deref()) {
				from = Some(f.to_string());
			}
			html = template
				.rendered_html
				.filter(|h| !h.is_empty())
				.map(|h| fill_defaults(&h, template.variables.as_ref().unwrap_or(&Value::Null)));
		}
	}

	let to_template = node
		.to
		.as_deref()
		.filter(|t| !t.is_empty())
		.unwrap_or("{{contact.email}}");
	Ok(ResolvedStepEmail {
		from,
		to: interpolate(to_template, &vars),
		subject,
		template_id,
		template_name,
		html,
	})
}

/// The domain part of `"Name <a@b.com>"` or `"a@b.com"`, lowercased.
pub fn domain_of(address: &str) -> Option<String> {
	static ANGLE: std::sync::LazyLock<regex::Regex> =
		std::sync::LazyLock::new(|| regex::Regex::new("<([^>]+)>").expect("valid regex"));
	let email = ANGLE
		.captures(address)
		.and_then(|c| c.get(1))
		.map_or(address, |m| m.as_str());
	let at = email.rfind('@')?;
	let domain = email[at + 1..].trim().to_lowercase();
	(!domain.is_empty()).then_some(domain)
}

/// Why this From can't send for the organization, or `None` when it can.
pub async fn from_address_problem(
	db: &PgPool,
	organization_id: &str,
	from: Option<&str>,
) -> sqlx::Result<Option<String>> {
	let Some(from) = from else {
		return Ok(Some("It has no From address.".into()));
	};
	let Some(name) = domain_of(from) else {
		return Ok(Some(format!(
			"Its From address \"{from}\" isn't a valid email address."
		)));
	};
	let owned: Option<(i32,)> = sqlx::query_as(
		"SELECT 1 FROM domain WHERE organization_id = $1 AND domain = $2 AND deleted_at IS NULL LIMIT 1",
	)
	.bind(organization_id)
	.bind(&name)
	.fetch_optional(db)
	.await?;
	Ok(owned
		.is_none()
		.then(|| format!("It sends from {from}, but {name} isn't one of your domains.")))
}

/// `sendStepProblems`: send steps whose From can't send for the
/// organization, as readable lines (checked on activate, so a typo fails
/// there instead of on every contact).
pub async fn send_step_problems(
	db: &PgPool,
	organization_id: &str,
	graph: &AutomationGraph,
) -> sqlx::Result<Vec<String>> {
	let placeholder = StepContact {
		email: "contact@example.com".into(),
		..Default::default()
	};
	let mut problems = Vec::new();
	for graph_node in &graph.nodes {
		if !graph_node.is("send_email") {
			continue;
		}
		let id = graph_node.id.as_str();
		let node = SendEmailNodeData::from_data(&graph_node.data);
		let email = resolve_step_email(db, organization_id, &node, &placeholder).await?;
		if let Some(problem) =
			from_address_problem(db, organization_id, email.from.as_deref()).await?
		{
			let label = email.template_name.as_deref().unwrap_or(id);
			problems.push(format!("Send email step \"{label}\": {problem}"));
		}
	}
	Ok(problems)
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	#[test]
	fn domain_of_handles_display_names() {
		assert_eq!(domain_of("Acme <Hi@Acme.COM>").as_deref(), Some("acme.com"));
		assert_eq!(domain_of("a@b.io").as_deref(), Some("b.io"));
		assert_eq!(domain_of("nope"), None);
		assert_eq!(domain_of("a@"), None);
	}

	#[test]
	fn node_data_ignores_non_strings() {
		let data = json!({"templateId": "  ", "to": 5, "from": "a@b.c"});
		let node = SendEmailNodeData::from_data(data.as_object().unwrap());
		assert_eq!(node.template_id(), None);
		assert_eq!(node.to, None);
		assert_eq!(node.from.as_deref(), Some("a@b.c"));
	}

	#[test]
	fn fill_defaults_uses_named_defaults_only() {
		let vars = json!([
			{"name": "plan", "defaultValue": "<Pro>"},
			{"name": "", "defaultValue": "x"},
			{"name": "n", "defaultValue": null},
			{"name": "count", "defaultValue": 3}
		]);
		assert_eq!(
			fill_defaults("{{{plan}}} {{{n}}} {{{ count }}}", &vars),
			"&lt;Pro&gt; {{{n}}} 3"
		);
		assert_eq!(fill_defaults("{{{plan}}}", &json!(null)), "{{{plan}}}");
	}
}
