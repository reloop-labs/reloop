//! TypeBox's optional fields in request bodies (every route group and the
//! Dovecot event hook).
//!
//! - `t.Optional(t.String())`: absent is fine, `null` is not (422). Use
//!   `#[serde(default, deserialize_with = "de::present")]` on an `Option<T>`.
//! - `t.Optional(t.Union([t.String(), t.Null()]))`: absent, `null` or a
//!   value, and the handler must tell absent from `null`. Use
//!   `#[serde(default, deserialize_with = "de::nullable")]` on an
//!   `Option<Option<T>>`: `None` absent, `Some(None)` null.

use serde::{Deserialize, Deserializer};

/// A field that may be absent but, when present, must be a `T` (no `null`).
pub fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
	D: Deserializer<'de>,
	T: Deserialize<'de>,
{
	T::deserialize(deserializer).map(Some)
}

/// A field that may be absent, `null` or a `T`.
pub fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
	D: Deserializer<'de>,
	T: Deserialize<'de>,
{
	Option::<T>::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
	use serde::Deserialize;

	use super::*;
	use crate::extract::parse_json;

	#[derive(Debug, Deserialize)]
	#[serde(rename_all = "camelCase")]
	struct Body {
		#[serde(default, deserialize_with = "present")]
		subject: Option<String>,
		#[serde(default, deserialize_with = "nullable")]
		thread_id: Option<Option<String>>,
	}

	#[test]
	fn optional_fields_follow_typebox() {
		let absent: Body = parse_json(b"{}").unwrap();
		assert_eq!(absent.subject, None);
		assert_eq!(absent.thread_id, None);
		let set: Body = parse_json(br#"{"subject":"s","threadId":"thr_1"}"#).unwrap();
		assert_eq!(set.subject.as_deref(), Some("s"));
		assert_eq!(set.thread_id, Some(Some("thr_1".into())));
		let null: Body = parse_json(br#"{"threadId":null}"#).unwrap();
		assert_eq!(null.thread_id, Some(None));
		let bad = parse_json::<Body>(br#"{"subject":null}"#).unwrap_err();
		assert_eq!(bad.status, 422);
		assert_eq!(bad.body.errors.as_ref().unwrap()[0].path, "/subject");
	}
}
