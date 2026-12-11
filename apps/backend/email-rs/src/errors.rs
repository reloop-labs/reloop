//! What a handler run ended with. This service has no HTTP API of its own,
//! so there are no `ApiError`s here: a handler either sent mail, skipped the
//! event for a stated reason, or failed (`Err`, logged by the worker).

use std::fmt;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
	/// Mail went to this many recipients.
	Sent(usize),
	Skipped(Skip),
}

/// Why an event produced no mail. Logged at `warn` (or `debug` for
/// duplicates), never with the recipient address.
#[derive(Debug, PartialEq, Eq)]
pub enum Skip {
	/// The dedup key was already claimed.
	Duplicate,
	/// A per-recipient, per-domain or per-organization limit was reached.
	Throttled,
	/// A required field is missing or malformed.
	InvalidPayload(&'static str),
	/// A row the payload names does not exist (or not in that organization).
	NotFound(&'static str),
	/// A link in the payload does not point at `BASE_URL`.
	UntrustedLink,
	/// Nobody in the organization should receive this.
	NoRecipients,
}

impl fmt::Display for Skip {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match self {
			Self::Duplicate => f.write_str("duplicate event"),
			Self::Throttled => f.write_str("throttled"),
			Self::InvalidPayload(what) => write!(f, "invalid payload: {what}"),
			Self::NotFound(what) => write!(f, "{what} not found"),
			Self::UntrustedLink => f.write_str("link does not point at BASE_URL"),
			Self::NoRecipients => f.write_str("no recipients"),
		}
	}
}

pub fn skip(reason: Skip) -> anyhow::Result<Outcome> {
	Ok(Outcome::Skipped(reason))
}
