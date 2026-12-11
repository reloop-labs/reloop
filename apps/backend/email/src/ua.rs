//! The browser and device lines of the sign-in alert, from the raw
//! User-Agent. `woothee` replaces `ua-parser-js`; names differ a little
//! (e.g. `Mac OSX` instead of `macOS`) and it reports no device model, so
//! the device line is the OS name, as the TypeScript fallback already was.

use woothee::{parser::Parser, woothee::VALUE_UNKNOWN};

/// Longest User-Agent we parse; real ones are a few hundred bytes.
const MAX_USER_AGENT: usize = 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Client {
	/// `Chrome 120.0.0.0 on Windows 10 10.0`.
	pub browser: String,
	/// `Windows 10`.
	pub device: String,
}

fn known(value: &str) -> Option<&str> {
	let value = value.trim();
	(!value.is_empty() && value != VALUE_UNKNOWN).then_some(value)
}

pub fn describe(user_agent: &str) -> Client {
	let user_agent = match user_agent.char_indices().nth(MAX_USER_AGENT) {
		Some((cut, _)) => &user_agent[..cut],
		None => user_agent,
	};
	let parsed = Parser::new().parse(user_agent);
	let field = |get: fn(&woothee::parser::WootheeResult) -> String| {
		parsed.as_ref().map(get).unwrap_or_default()
	};
	let name = field(|r| r.name.to_string());
	let version = field(|r| r.version.to_string());
	let os = field(|r| r.os.to_string());
	let os_version = field(|r| r.os_version.to_string());

	let browser = format!(
		"{} {} on {} {}",
		known(&name).unwrap_or("Unknown Browser"),
		known(&version).unwrap_or_default(),
		known(&os).unwrap_or("Unknown OS"),
		known(&os_version).unwrap_or_default(),
	);
	Client {
		browser: browser.split_whitespace().collect::<Vec<_>>().join(" "),
		device: known(&os).unwrap_or("Unknown Device").to_string(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn describes_common_browsers() {
		let chrome = describe(
			"Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
		);
		assert_eq!(chrome.browser, "Chrome 120.0.0.0 on Windows 10 NT 10.0");
		assert_eq!(chrome.device, "Windows 10");

		let safari = describe(
			"Mozilla/5.0 (iPhone; CPU iPhone OS 17_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.1 Mobile/15E148 Safari/604.1",
		);
		assert!(
			safari.browser.starts_with("Safari 17.1 on iPhone"),
			"{}",
			safari.browser
		);
		assert_eq!(safari.device, "iPhone");
	}

	#[test]
	fn unknown_agents_get_placeholders() {
		assert_eq!(
			describe(""),
			Client {
				browser: "Unknown Browser on Unknown OS".into(),
				device: "Unknown Device".into(),
			}
		);
		let junk = describe(&"x".repeat(10_000));
		assert_eq!(junk.device, "Unknown Device");
	}
}
