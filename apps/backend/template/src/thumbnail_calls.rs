//! Where template changes ask for thumbnail work, mirroring the TS triggers
//! (the only two: `scheduleDraftThumbnail` in update-template,
//! `refreshTemplateThumbnail` in create-version). Both are fire and forget:
//! `render` debounces or spawns, and failures are only logged.
//!
//! In tests the calls are recorded instead of rendering, so route tests can
//! assert when they happen without starting Chromium.

use crate::state::AppState;

/// After a draft autosave with HTML, while nothing is published.
pub fn schedule_draft(state: &AppState, template_id: &str, organization_id: &str, html: &str) {
	#[cfg(test)]
	{
		let _ = state;
		spy::record(spy::Kind::Draft, template_id, organization_id, html);
	}
	#[cfg(not(test))]
	state
		.render
		.schedule_draft_thumbnail(template_id, organization_id, html);
}

/// After a new version with HTML.
pub fn refresh(state: &AppState, template_id: &str, organization_id: &str, html: &str) {
	#[cfg(test)]
	{
		let _ = state;
		spy::record(spy::Kind::Refresh, template_id, organization_id, html);
	}
	#[cfg(not(test))]
	state
		.render
		.refresh_thumbnail(template_id, organization_id, html);
}

#[cfg(test)]
pub mod spy {
	use std::sync::Mutex;

	#[derive(Debug, Clone, Copy, PartialEq, Eq)]
	pub enum Kind {
		Draft,
		Refresh,
	}

	#[derive(Debug, Clone, PartialEq, Eq)]
	pub struct Call {
		pub kind: Kind,
		pub organization_id: String,
		pub html: String,
	}

	static CALLS: Mutex<Vec<(String, Call)>> = Mutex::new(Vec::new());

	pub fn record(kind: Kind, template_id: &str, organization_id: &str, html: &str) {
		CALLS.lock().unwrap().push((
			template_id.to_string(),
			Call {
				kind,
				organization_id: organization_id.to_string(),
				html: html.to_string(),
			},
		));
	}

	/// Calls for one template (tests run in parallel; ids are unique).
	pub fn calls_for(template_id: &str) -> Vec<Call> {
		CALLS
			.lock()
			.unwrap()
			.iter()
			.filter(|(id, _)| id == template_id)
			.map(|(_, call)| call.clone())
			.collect()
	}
}
