//! Shared by the messages and threads groups.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};

/// What `encodeURIComponent` leaves alone besides ASCII letters and digits.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
	.remove(b'-')
	.remove(b'_')
	.remove(b'.')
	.remove(b'!')
	.remove(b'~')
	.remove(b'*')
	.remove(b'\'')
	.remove(b'(')
	.remove(b')');

/// JavaScript's `encodeURIComponent`.
pub fn encode_uri_component(value: &str) -> String {
	utf8_percent_encode(value, URI_COMPONENT).to_string()
}

/// `attachmentDownloadUrl` (get-message-attachment.controllers.ts): the
/// relative URL that returns an attachment's bytes.
pub fn attachment_download_url(message_id: &str, attachment_id: &str) -> String {
	format!(
		"/api/inbox/v1/messages/{}/attachments/{}/content",
		encode_uri_component(message_id),
		encode_uri_component(attachment_id)
	)
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn download_urls_encode_like_javascript() {
		assert_eq!(
			attachment_download_url("inb_abc_0123", "att_x_1"),
			"/api/inbox/v1/messages/inb_abc_0123/attachments/att_x_1/content"
		);
		assert_eq!(
			encode_uri_component("a b/c?d=é!*'()~"),
			"a%20b%2Fc%3Fd%3D%C3%A9!*'()~"
		);
	}
}
