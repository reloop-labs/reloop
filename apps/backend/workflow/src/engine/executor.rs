//! Runs one step run (`handlers/automation/execute-step.ts`): claim it,
//! re-check the run, do the step's work, then finish it and create the next
//! step in one transaction and queue that after commit.
//!
//! Step types (all the TS has): `trigger` (no work), `delay` (the wait is
//! the BullMQ delay of the job that runs it, so no work either),
//! `condition` (evaluate, pick the Yes/No edge) and `send_email`.

use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc};

use serde_json::Value;
use sqlx::PgPool;

use super::{
	limits::{
		GENERIC_STEP_ERROR, MAX_SENDS_PER_CONTACT_PER_AUTOMATION, SEND_CAP_WINDOW, StepError,
		send_idempotency_key,
	},
	mail::Tag,
	queue::{AutomationJobData, AutomationQueue, EnqueueStep},
	resolve_email::{SendEmailNodeData, StepContact},
	store::{self, Advanced, Next, RunContext, RunStatus, StepClaim, StepStatus},
};
use crate::graph::{
	self, AutomationGraph, GraphNode,
	condition::{self, Vars},
};

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a `send_email` step asks the mailer for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendRequest {
	pub organization_id: String,
	/// The automation's owner; mail acts as this user.
	pub user_id: String,
	pub contact: StepContact,
	pub node: SendEmailNodeData,
	pub tags: Vec<Tag>,
	/// Same on every attempt of one step run.
	pub idempotency_key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendResult {
	pub email_log_id: Option<String>,
}

/// Sends a step's email (production: [`super::mail::HttpMailer`]).
pub trait Mailer: Send + Sync {
	fn send<'a>(
		&'a self,
		db: &'a PgPool,
		req: &'a SendRequest,
	) -> BoxFuture<'a, Result<SendResult, StepError>>;
}

/// Queues a step run (production: [`AutomationQueue`]).
pub trait Enqueue: Send + Sync {
	fn enqueue<'a>(&'a self, step: &'a EnqueueStep) -> BoxFuture<'a, anyhow::Result<()>>;
}

impl Enqueue for AutomationQueue {
	fn enqueue<'a>(&'a self, step: &'a EnqueueStep) -> BoxFuture<'a, anyhow::Result<()>> {
		Box::pin(AutomationQueue::enqueue(self, step))
	}
}

/// A step's side effects; tests swap them.
#[derive(Clone)]
pub struct Deps {
	pub mailer: Arc<dyn Mailer>,
	pub enqueue: Arc<dyn Enqueue>,
}

/// Why a job should be retried by BullMQ.
#[derive(Debug, thiserror::Error)]
pub enum ExecuteError {
	/// The step failed temporarily; it is `pending` again for the retry.
	#[error("{0}")]
	Step(StepError),
	#[error("database: {0}")]
	Db(#[from] sqlx::Error),
}

/// Runs the step run in `job`. `Ok` also covers every outcome that must not
/// be retried (not ours to run, skipped, failed for good). `final_attempt`:
/// no BullMQ retries left, so a failure now fails the step and the run.
pub async fn execute_step(
	db: &PgPool,
	deps: &Deps,
	job: &AutomationJobData,
	final_attempt: bool,
) -> Result<(), ExecuteError> {
	// Claim first, atomically: of two executors racing on one step run (a
	// stalled job re-run, the sweeper, a duplicate job, a TS worker) only one
	// gets the row, so the step (and its email) runs once.
	let Some(claim) = store::claim(db, &job.step_run_id, &job.enrollment_id).await? else {
		tracing::info!(
			step_run_id = %job.step_run_id,
			"step run not pending (missing, running or done); skipped"
		);
		return Ok(());
	};
	match run_claimed(db, deps, &job.enrollment_id, &claim, final_attempt).await {
		Err(ExecuteError::Db(error)) => {
			// Hand the step back so the retry can claim it at once, instead of
			// waiting out the stale window. Conditional on our claim, so a step
			// whose transaction did commit is left alone. On the last attempt
			// the sweeper reopens it later instead.
			if !final_attempt {
				let message = format!("{GENERIC_STEP_ERROR} Trying again shortly.");
				let _ =
					store::finish_step(db, &claim, StepStatus::Pending, Some(&message), None).await;
			}
			Err(ExecuteError::Db(error))
		}
		other => other,
	}
}

async fn run_claimed(
	db: &PgPool,
	deps: &Deps,
	enrollment_id: &str,
	claim: &StepClaim,
	final_attempt: bool,
) -> Result<(), ExecuteError> {
	let Some(run) = store::load_run(db, enrollment_id).await? else {
		tracing::warn!(enrollment_id, "enrollment not found");
		store::finish_step(
			db,
			claim,
			StepStatus::Skipped,
			Some("Enrollment not found"),
			None,
		)
		.await?;
		return Ok(());
	};
	// Identity comes from the row, not from the job payload.
	let organization_id = run.organization_id.clone();

	if run.enrollment_status != "active" {
		let error = format!("Enrollment is {}", run.enrollment_status);
		store::finish_step(db, claim, StepStatus::Skipped, Some(&error), None).await?;
		return Ok(());
	}
	if !run.automation_found || run.automation_deleted {
		return end(
			db,
			claim,
			enrollment_id,
			StepStatus::Skipped,
			"Automation missing or deleted",
			RunStatus::Cancelled,
		)
		.await;
	}
	if run.automation_status.as_deref() == Some("paused") {
		// v1: pausing ends runs in progress rather than holding them.
		return end(
			db,
			claim,
			enrollment_id,
			StepStatus::Skipped,
			"Automation paused",
			RunStatus::Cancelled,
		)
		.await;
	}
	let Some(stored) = run.graph.as_ref() else {
		return end(
			db,
			claim,
			enrollment_id,
			StepStatus::Failed,
			"Version not found",
			RunStatus::Failed,
		)
		.await;
	};
	let graph = AutomationGraph::from_stored(stored);
	let Some(node) = graph::find_node(&graph, &claim.node_id) else {
		return end(
			db,
			claim,
			enrollment_id,
			StepStatus::Failed,
			"Node not found",
			RunStatus::Failed,
		)
		.await;
	};
	let Some(contact) = sendable_contact(&run) else {
		return end(
			db,
			claim,
			enrollment_id,
			StepStatus::Skipped,
			"Contact not sendable",
			RunStatus::Cancelled,
		)
		.await;
	};

	let work = match node.node_type.as_str() {
		"send_email" => send_email(db, deps, &run, enrollment_id, claim, node, contact)
			.await
			.map(|id| (id, None)),
		"condition" => condition_branch(db, &run, node)
			.await
			.map(|b| (None, Some(b))),
		// A delay already waited (the job's delay); a trigger has no work.
		"delay" | "trigger" => Ok((None, None)),
		other => {
			let error = format!("Unknown node type: {other}");
			return end(
				db,
				claim,
				enrollment_id,
				StepStatus::Skipped,
				&error,
				RunStatus::Failed,
			)
			.await;
		}
	};
	let (email_log_id, branch) = match work {
		Ok(done) => done,
		Err(error) => {
			tracing::error!(
				enrollment_id,
				step_run_id = %claim.id,
				node_type = %node.node_type,
				retryable = error.retryable,
				final_attempt,
				error = %error.message,
				"automation step failed"
			);
			if error.retryable && !final_attempt {
				// Back to pending so the retry can claim it again.
				let message = format!("{} Trying again shortly.", error.message);
				store::finish_step(db, claim, StepStatus::Pending, Some(&message), None).await?;
				return Err(ExecuteError::Step(error));
			}
			return end(
				db,
				claim,
				enrollment_id,
				StepStatus::Failed,
				&error.message,
				RunStatus::Failed,
			)
			.await;
		}
	};

	let next = resolve_next_step(&graph, node, branch);
	let advanced = store::advance(
		db,
		claim,
		email_log_id.as_deref(),
		enrollment_id,
		&organization_id,
		&next,
	)
	.await?;
	match advanced {
		Advanced::Lost => {
			tracing::warn!(step_run_id = %claim.id, "step run was taken over by another worker; not advancing");
		}
		Advanced::Ended => {}
		Advanced::Next { step_run_id, delay } => {
			let step = EnqueueStep {
				enrollment_id: enrollment_id.to_string(),
				step_run_id,
				organization_id,
				delay,
			};
			// Committed already; the sweeper re-queues it once due.
			if let Err(error) = deps.enqueue.enqueue(&step).await {
				tracing::error!(
					enrollment_id,
					step_run_id = %step.step_run_id,
					error = format!("{error:#}"),
					"couldn't queue next automation step; sweeper will retry"
				);
			}
		}
	}
	Ok(())
}

async fn end(
	db: &PgPool,
	claim: &StepClaim,
	enrollment_id: &str,
	step: StepStatus,
	error: &str,
	run: RunStatus,
) -> Result<(), ExecuteError> {
	store::end_run(db, claim, step, error, enrollment_id, run).await?;
	Ok(())
}

fn sendable_contact(run: &RunContext) -> Option<StepContact> {
	if !run.contact_found
		|| run.contact_deleted
		|| matches!(
			run.contact_status.as_deref(),
			Some("unsubscribed" | "blocked")
		) {
		return None;
	}
	Some(StepContact {
		email: run.contact_email.clone()?,
		first_name: run.contact_first_name.clone(),
		last_name: run.contact_last_name.clone(),
	})
}

/// A database error inside a step is shown generically and retried, like any
/// non-`StepError` thrown in the TS step body.
fn generic(error: sqlx::Error) -> StepError {
	tracing::error!(error = %error, "automation step: database error");
	StepError::retryable(GENERIC_STEP_ERROR)
}

async fn send_email(
	db: &PgPool,
	deps: &Deps,
	run: &RunContext,
	enrollment_id: &str,
	claim: &StepClaim,
	node: &GraphNode,
	contact: StepContact,
) -> Result<Option<String>, StepError> {
	assert_under_send_cap(db, &run.automation_id, &run.contact_id).await?;
	let req = SendRequest {
		organization_id: run.organization_id.clone(),
		user_id: run.automation_user_id.clone().unwrap_or_default(),
		contact,
		node: SendEmailNodeData::from_data(&node.data),
		tags: vec![
			Tag {
				name: "automation",
				value: sanitize_tag(&run.automation_id),
			},
			Tag {
				name: "enrollment",
				value: sanitize_tag(enrollment_id),
			},
			Tag {
				name: "step",
				value: sanitize_tag(&claim.node_id),
			},
		],
		idempotency_key: send_idempotency_key(enrollment_id, &claim.id),
	};
	Ok(deps.mailer.send(db, &req).await?.email_log_id)
}

/// Safety net against a loop the graph checks missed: refuse the send once
/// this automation already mailed the contact the cap's worth today.
async fn assert_under_send_cap(
	db: &PgPool,
	automation_id: &str,
	contact_id: &str,
) -> Result<(), StepError> {
	let window = chrono::Duration::from_std(SEND_CAP_WINDOW).expect("small duration");
	let sent = store::sends_since(db, automation_id, contact_id, store::now() - window)
		.await
		.map_err(generic)?;
	if sent >= MAX_SENDS_PER_CONTACT_PER_AUTOMATION {
		return Err(StepError::fatal(format!(
			"This automation already sent this contact {MAX_SENDS_PER_CONTACT_PER_AUTOMATION} emails in the last 24 hours, so this one was stopped."
		)));
	}
	Ok(())
}

async fn condition_branch(
	db: &PgPool,
	run: &RunContext,
	node: &GraphNode,
) -> Result<&'static str, StepError> {
	// Validation refuses a malformed condition before activation; one in an
	// old version can't get better by retrying, so it fails the run.
	let condition = condition::parse_condition_data(&node.data)
		.map_err(|error| StepError::fatal(format!("Condition step \"{}\": {error}", node.id)))?;
	let properties = store::contact_properties(db, &run.organization_id, &run.contact_id)
		.await
		.map_err(generic)?;
	let vars = condition_vars(run, &properties);
	Ok(if condition::evaluate_condition(&condition, &vars) {
		"yes"
	} else {
		"no"
	})
}

/// `buildConditionVars`: contact fields, the trigger's properties
/// (`trigger.*`, legacy `event.*`) and the contact's custom properties
/// (`contact.*`, legacy `property.*`). A missing key is TS `null`.
pub fn condition_vars(run: &RunContext, properties: &[(String, String)]) -> Vars {
	let mut vars: Vars = HashMap::new();
	let builtins = [
		("email", run.contact_email.as_ref()),
		("firstName", run.contact_first_name.as_ref()),
		("lastName", run.contact_last_name.as_ref()),
		("status", run.contact_status.as_ref()),
	];
	for (name, value) in builtins {
		if let Some(value) = value {
			vars.insert(name.to_string(), value.clone());
			vars.insert(format!("contact.{name}"), value.clone());
		}
	}

	if let Some(props) = run.context.get("properties").and_then(Value::as_object) {
		for (key, value) in props {
			if value.is_null() {
				continue;
			}
			let text = crate::js::string(value);
			vars.insert(format!("trigger.{key}"), text.clone());
			vars.insert(format!("event.{key}"), text);
		}
	}

	// Built-in contact fields win over a same-named custom property (TS
	// checks `in`, which is true for them even when they are null).
	let mut taken: std::collections::HashSet<String> = builtins
		.iter()
		.map(|(name, _)| format!("contact.{name}"))
		.collect();
	for (name, value) in properties {
		vars.insert(format!("property.{name}"), value.clone());
		let key = format!("contact.{name}");
		if taken.insert(key.clone()) {
			vars.insert(key, value.clone());
		}
	}
	vars
}

/// `resolveNextStep`: where the run goes after `node` (first edge, or the
/// condition's branch), with the delay a next delay step waits.
pub fn resolve_next_step(graph: &AutomationGraph, node: &GraphNode, branch: Option<&str>) -> Next {
	let next_id = match branch {
		Some(branch) if node.is("condition") => {
			condition::get_branch_target(graph, &node.id, branch)
		}
		_ => graph::get_outgoing_targets(graph, &node.id)
			.first()
			.copied(),
	};
	let Some(next_id) = next_id else {
		return Next::End;
	};
	let Some(next) = graph::find_node(graph, next_id) else {
		return Next::Invalid(format!("Next step \"{next_id}\" not found"));
	};
	if !next.is("delay") {
		return Next::Step {
			node_id: next.id.clone(),
			node_type: next.node_type.clone(),
			delay: std::time::Duration::ZERO,
		};
	}
	// Rejects delays over the cap that an old published version may hold.
	match graph::parse_delay_data(&next.data) {
		Ok(delay) => Next::Step {
			node_id: next.id.clone(),
			node_type: next.node_type.clone(),
			delay: std::time::Duration::from_millis(graph::delay_to_ms(delay).max(0) as u64),
		},
		Err(error) => Next::Invalid(format!("Delay step \"{next_id}\": {error}")),
	}
}

/// Tag values may only contain `[a-zA-Z0-9_-]`; anything else becomes `_`
/// per UTF-16 unit (as the JS regex does), cut to 256.
pub fn sanitize_tag(value: &str) -> String {
	let mut out = String::with_capacity(value.len());
	for c in value.chars() {
		if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
			out.push(c);
		} else {
			for _ in 0..c.len_utf16() {
				out.push('_');
			}
		}
		if out.len() >= 256 {
			break;
		}
	}
	out.truncate(256);
	out
}

#[cfg(test)]
mod tests {
	use serde_json::json;

	use super::*;

	fn graph(value: Value) -> AutomationGraph {
		AutomationGraph::from_stored(&value)
	}

	fn run(context: Value) -> RunContext {
		RunContext {
			organization_id: "org_1".into(),
			automation_id: "auto_1".into(),
			contact_id: "ct_1".into(),
			enrollment_status: "active".into(),
			context,
			automation_found: true,
			automation_user_id: Some("user_1".into()),
			automation_status: Some("active".into()),
			automation_deleted: false,
			graph: None,
			contact_found: true,
			contact_email: Some("a@b.c".into()),
			contact_first_name: None,
			contact_last_name: Some("Lee".into()),
			contact_status: Some("subscribed".into()),
			contact_deleted: false,
		}
	}

	#[test]
	fn next_step_follows_the_first_edge_and_branches() {
		let g = graph(json!({
			"nodes": [
				{"id": "trigger", "type": "trigger", "position": {"x": 0, "y": 0}, "data": {}},
				{"id": "c", "type": "condition", "position": {"x": 0, "y": 0}, "data": {"field": "email", "operator": "exists"}},
				{"id": "y", "type": "send_email", "position": {"x": 0, "y": 0}, "data": {}},
				{"id": "n", "type": "delay", "position": {"x": 0, "y": 0}, "data": {"amount": 2, "unit": "hours"}},
				{"id": "big", "type": "delay", "position": {"x": 0, "y": 0}, "data": {"amount": 400, "unit": "days"}}
			],
			"edges": [
				{"id": "e0", "source": "trigger", "target": "c"},
				{"id": "e1", "source": "c", "target": "y", "sourceHandle": "yes"},
				{"id": "e2", "source": "c", "target": "n", "data": {"branch": "no"}},
				{"id": "e3", "source": "y", "target": "big"},
				{"id": "e4", "source": "n", "target": "ghost"}
			]
		}));
		let node = |id: &str| graph::find_node(&g, id).unwrap();
		assert_eq!(
			resolve_next_step(&g, node("trigger"), None),
			Next::Step {
				node_id: "c".into(),
				node_type: "condition".into(),
				delay: std::time::Duration::ZERO
			}
		);
		assert_eq!(
			resolve_next_step(&g, node("c"), Some("no")),
			Next::Step {
				node_id: "n".into(),
				node_type: "delay".into(),
				delay: std::time::Duration::from_secs(7200)
			}
		);
		assert!(
			matches!(resolve_next_step(&g, node("c"), Some("yes")), Next::Step { node_id, .. } if node_id == "y")
		);
		assert_eq!(
			resolve_next_step(&g, node("y"), None),
			Next::Invalid("Delay step \"big\": Delay can be at most 365 days".into())
		);
		assert_eq!(
			resolve_next_step(&g, node("n"), None),
			Next::Invalid("Next step \"ghost\" not found".into())
		);
		assert_eq!(resolve_next_step(&g, node("big"), None), Next::End);
	}

	#[test]
	fn condition_vars_match_typescript() {
		let r = run(
			json!({"eventKey": "trigger.x", "properties": {"plan": "pro", "n": 3, "gone": null}}),
		);
		let vars = condition_vars(
			&r,
			&[
				("tier".into(), "gold".into()),
				("firstName".into(), "Shadow".into()),
			],
		);
		assert_eq!(vars.get("contact.email").map(String::as_str), Some("a@b.c"));
		assert_eq!(vars.get("email").map(String::as_str), Some("a@b.c"));
		assert_eq!(vars.get("lastName").map(String::as_str), Some("Lee"));
		assert!(!vars.contains_key("firstName"));
		assert_eq!(vars.get("trigger.plan").map(String::as_str), Some("pro"));
		assert_eq!(vars.get("event.n").map(String::as_str), Some("3"));
		assert!(!vars.contains_key("trigger.gone"));
		assert_eq!(vars.get("contact.tier").map(String::as_str), Some("gold"));
		assert_eq!(vars.get("property.tier").map(String::as_str), Some("gold"));
		// A built-in field (even a null one) is not overridden.
		assert!(!vars.contains_key("contact.firstName"));
		assert_eq!(
			vars.get("property.firstName").map(String::as_str),
			Some("Shadow")
		);
	}

	#[test]
	fn tags_are_sanitized_like_the_js_regex() {
		assert_eq!(sanitize_tag("auto_abc-1"), "auto_abc-1");
		assert_eq!(sanitize_tag("a.b c"), "a_b_c");
		assert_eq!(sanitize_tag("x😀"), "x__");
		assert_eq!(sanitize_tag(&"a".repeat(300)).len(), 256);
	}

	#[test]
	fn unsendable_contacts_are_refused() {
		let mut r = run(json!({}));
		assert!(sendable_contact(&r).is_some());
		r.contact_status = Some("unsubscribed".into());
		assert!(sendable_contact(&r).is_none());
		r.contact_status = Some("subscribed".into());
		r.contact_deleted = true;
		assert!(sendable_contact(&r).is_none());
	}
}
