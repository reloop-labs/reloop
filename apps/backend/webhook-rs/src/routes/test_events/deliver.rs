//! Delivering a signed test event from the server: to the webhook URL
//! through the SSRF-safe pinned client, or through the relay to a
//! `reloop webhooks listen` session.

use std::future::Future;

use reloop_service::bus::Bus;
use reloop_webhook_delivery::{
	constants::WEBHOOK_RESPONSE_BODY_MAX_CHARS,
	http::{ErrorKind, Overflow, PinnedClient, PinnedError, PinnedRequest, PinnedResponse},
};
use serde_json::Number;

use super::sign::SignedTestEvent;
use crate::listen::{
	LISTEN_RESULT_TIMEOUT, ListenEventMessage, ListenResultMessage, event_subject, result_subject,
	truncate_utf16,
};

/// Cap on how much of the endpoint's response is read. The body is never
/// returned, so this only bounds memory and time spent on a hostile endpoint.
pub const TEST_EVENT_RESPONSE_MAX_BYTES: usize = 64 * 1024;

/// The outcome fields of a send-test-event response.
#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
	pub ok: bool,
	pub response_status: Option<Number>,
	/// Always `None` for endpoint sends.
	pub response_body: Option<String>,
	pub duration_ms: Option<Number>,
	pub error: Option<String>,
}

/// Makes the HTTP request; [`PinnedClient`] in production.
pub trait Transport: Sync {
	fn send(
		&self,
		request: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send;
}

impl Transport for PinnedClient {
	fn send(
		&self,
		request: PinnedRequest,
	) -> impl Future<Output = Result<PinnedResponse, PinnedError>> + Send {
		self.request(request)
	}
}

/// The request for a test send. Private targets and plain `http` only when
/// `NODE_ENV=development` is set explicitly; the body is read up to
/// [`TEST_EVENT_RESPONSE_MAX_BYTES`] and truncated past that (it is
/// discarded anyway).
pub fn endpoint_request(signed: &SignedTestEvent, development: bool) -> PinnedRequest {
	PinnedRequest {
		headers: signed.header_pairs(),
		allow_http: development,
		allow_private: development,
		max_bytes: TEST_EVENT_RESPONSE_MAX_BYTES,
		on_overflow: Overflow::Truncate,
		..PinnedRequest::post(&signed.url, signed.raw_body.clone())
	}
}

/// Delivers to the customer URL. The URL is caller-controlled, so the result
/// must not become a read primitive for whatever it points at: only the
/// status code, timing and a generic reason come back, never the response
/// body or raw socket/TLS error text (which would let a caller tell a closed
/// port from a TLS service, or read an internal page).
pub async fn deliver_to_endpoint(
	transport: &impl Transport,
	signed: &SignedTestEvent,
	development: bool,
) -> Delivery {
	match transport.send(endpoint_request(signed, development)).await {
		Ok(response) => {
			let ok = (200..300).contains(&response.status);
			Delivery {
				ok,
				response_status: Some(response.status.into()),
				response_body: None,
				duration_ms: Some(response.duration_ms.into()),
				error: (!ok).then(|| format!("Endpoint returned HTTP {}", response.status)),
			}
		}
		Err(error) => {
			// Full detail stays in our logs for support; the caller gets a summary.
			tracing::warn!(kind = error.kind.as_str(), error = %error.message, "Test webhook delivery failed");
			Delivery {
				ok: false,
				response_status: None,
				response_body: None,
				duration_ms: Some(error.duration_ms.into()),
				error: Some(summarize_delivery_error(error.kind).to_string()),
			}
		}
	}
}

/// One fixed message per error kind.
pub fn summarize_delivery_error(kind: ErrorKind) -> &'static str {
	match kind {
		ErrorKind::Ssrf => {
			"The webhook URL is not allowed: it must be a public HTTPS address. To test a local endpoint, use `reloop webhooks listen`."
		}
		ErrorKind::Timeout => "The endpoint did not respond in time.",
		ErrorKind::Network => "Could not deliver the request to the endpoint.",
	}
}

/// What the listener's report turns into (TS `deliverToListener`). The
/// local endpoint's body is returned (truncated): it belongs to the
/// caller's own machine.
pub fn listener_delivery(result: ListenResultMessage) -> Delivery {
	let ok = result
		.status
		.as_ref()
		.and_then(Number::as_f64)
		.is_some_and(|status| (200.0..300.0).contains(&status));
	let status_text = result
		.status
		.as_ref()
		.map_or_else(|| "null".to_string(), Number::to_string);
	Delivery {
		ok,
		error: result
			.error
			.or_else(|| (!ok).then(|| format!("Local endpoint returned HTTP {status_text}"))),
		response_status: result.status,
		response_body: result
			.body
			.map(|body| truncate_utf16(&body, WEBHOOK_RESPONSE_BODY_MAX_CHARS).to_string()),
		duration_ms: Some(result.duration_ms),
	}
}

pub fn listener_timeout() -> Delivery {
	Delivery {
		ok: false,
		response_status: None,
		response_body: None,
		duration_ms: None,
		error: Some(format!(
			"The listener did not report a result within {}s.",
			LISTEN_RESULT_TIMEOUT.as_secs()
		)),
	}
}

/// Publishes the event to the session and waits up to
/// [`LISTEN_RESULT_TIMEOUT`] for its result. The result subscription is
/// opened before the publish, so a fast result cannot be missed. Callers
/// validate `session_id`; the delivery id is generated by us.
pub async fn deliver_to_listener(
	bus: &Bus,
	session_id: &str,
	message: &ListenEventMessage,
) -> anyhow::Result<Delivery> {
	let event_subject = event_subject(session_id);
	let result: Option<ListenResultMessage> = bus
		.first_message(
			result_subject(session_id, &message.delivery_id),
			LISTEN_RESULT_TIMEOUT,
			|| async { bus.publish(&event_subject, message).await },
		)
		.await?;
	Ok(result.map_or_else(listener_timeout, listener_delivery))
}

#[cfg(test)]
mod tests {
	use std::sync::Mutex;

	use chrono::Utc;
	use serde_json::{Map, json};

	use super::*;
	use crate::{
		listen::{new_delivery_id, new_session_id},
		routes::test_events::sign::{TestEventInput, sign_test_event},
	};

	fn signed() -> SignedTestEvent {
		sign_test_event(TestEventInput {
			url: "https://example.com/hook",
			secret: "whsec_x",
			custom_headers: None,
			event: "email.sent",
			payload: Map::new(),
			event_id: "whev_test_1".into(),
			now: Utc::now(),
		})
	}

	struct Fake {
		outcome: Result<PinnedResponse, PinnedError>,
		calls: Mutex<Vec<PinnedRequest>>,
	}

	impl Transport for Fake {
		async fn send(&self, request: PinnedRequest) -> Result<PinnedResponse, PinnedError> {
			self.calls.lock().unwrap().push(request);
			self.outcome.clone()
		}
	}

	fn respond(status: u16, body: &str) -> Fake {
		Fake {
			outcome: Ok(PinnedResponse {
				status,
				headers: Vec::new(),
				body: body.into(),
				body_bytes: body.as_bytes().to_vec(),
				truncated: false,
				duration_ms: 12,
				remote_addr: None,
			}),
			calls: Mutex::default(),
		}
	}

	fn fail(kind: ErrorKind, message: &str) -> Fake {
		Fake {
			outcome: Err(PinnedError {
				kind,
				message: message.into(),
				duration_ms: 3,
			}),
			calls: Mutex::default(),
		}
	}

	#[tokio::test]
	async fn never_returns_the_endpoints_response_body() {
		let result = deliver_to_endpoint(
			&respond(200, "internal-metadata: secret-token"),
			&signed(),
			false,
		)
		.await;
		assert_eq!(
			result,
			Delivery {
				ok: true,
				response_status: Some(200.into()),
				response_body: None,
				duration_ms: Some(12.into()),
				error: None,
			}
		);
	}

	#[tokio::test]
	async fn non_2xx_gives_only_the_status() {
		let result =
			deliver_to_endpoint(&respond(500, "stack trace with secrets"), &signed(), false).await;
		assert!(!result.ok);
		assert_eq!(result.response_body, None);
		assert_eq!(result.error.as_deref(), Some("Endpoint returned HTTP 500"));
		let redirect = deliver_to_endpoint(&respond(302, ""), &signed(), false).await;
		assert!(!redirect.ok);
	}

	#[tokio::test]
	async fn caps_the_read_and_blocks_private_targets_outside_development() {
		let fake = respond(204, "");
		let event = signed();
		deliver_to_endpoint(&fake, &event, false).await;
		let calls = fake.calls.lock().unwrap();
		let request = &calls[0];
		assert_eq!(request.max_bytes, TEST_EVENT_RESPONSE_MAX_BYTES);
		assert_eq!(request.on_overflow, Overflow::Truncate);
		assert!(!request.allow_private);
		assert!(!request.allow_http);
		assert_eq!(request.method, reqwest::Method::POST);
		assert_eq!(request.body.as_deref(), Some(event.raw_body.as_str()));
		assert!(
			request
				.headers
				.iter()
				.any(|(n, v)| n == "Reloop-Test" && v == "true")
		);

		let dev = endpoint_request(&event, true);
		assert!(dev.allow_private && dev.allow_http);
	}

	#[tokio::test]
	async fn raw_network_and_tls_errors_are_indistinguishable() {
		let refused = deliver_to_endpoint(
			&fail(ErrorKind::Network, "connect ECONNREFUSED 10.0.0.5:6379"),
			&signed(),
			false,
		)
		.await;
		let tls = deliver_to_endpoint(
			&fail(ErrorKind::Network, "self-signed certificate in chain"),
			&signed(),
			false,
		)
		.await;
		let big = deliver_to_endpoint(
			&fail(ErrorKind::Network, "Response exceeds 65536 bytes"),
			&signed(),
			false,
		)
		.await;
		assert_eq!(refused.error, tls.error);
		assert_eq!(refused.error, big.error);
		let text = refused.error.unwrap();
		assert!(!text.contains("ECONNREFUSED") && !text.contains("10.0.0.5"));
		assert_eq!(refused.response_body, None);
		assert_eq!(refused.response_status, None);
	}

	#[tokio::test]
	async fn ssrf_rejections_do_not_echo_the_address() {
		let result = deliver_to_endpoint(
			&fail(
				ErrorKind::Ssrf,
				"Webhook URL resolves to a blocked address (169.254.169.254)",
			),
			&signed(),
			false,
		)
		.await;
		let text = result.error.unwrap();
		assert!(!text.contains("169.254"));
		assert!(text.contains("public HTTPS"));
		let timeout = deliver_to_endpoint(
			&fail(ErrorKind::Timeout, "Request timed out after 10000ms"),
			&signed(),
			false,
		)
		.await;
		assert_eq!(
			timeout.error.as_deref(),
			Some("The endpoint did not respond in time.")
		);
	}

	/// The real client refuses internal targets before any connection.
	#[tokio::test]
	async fn the_pinned_client_refuses_private_and_metadata_addresses() {
		let client = PinnedClient::new().unwrap();
		for url in [
			"https://127.0.0.1/hook",
			"https://169.254.169.254/latest/meta-data",
			"https://[::ffff:a9fe:a9fe]/x",
			"https://10.0.0.5/x",
			"http://example.com/hook",
			"https://example.com:6379/x",
		] {
			let event = SignedTestEvent {
				url: url.into(),
				..signed()
			};
			let result = deliver_to_endpoint(&client, &event, false).await;
			assert!(!result.ok, "{url}");
			assert_eq!(
				result.error.as_deref(),
				Some(summarize_delivery_error(ErrorKind::Ssrf)),
				"{url}"
			);
		}
	}

	fn result(
		status: Option<Number>,
		body: Option<String>,
		error: Option<&str>,
	) -> ListenResultMessage {
		ListenResultMessage {
			delivery_id: "wltd_1".into(),
			status,
			body,
			duration_ms: serde_json::from_str("12.5").unwrap(),
			error: error.map(String::from),
		}
	}

	#[test]
	fn listener_results_map_like_ts() {
		let ok = listener_delivery(result(Some(200.into()), Some("hi".into()), None));
		assert!(ok.ok);
		assert_eq!(ok.response_body.as_deref(), Some("hi"));
		assert_eq!(ok.error, None);
		assert_eq!(ok.duration_ms.unwrap().to_string(), "12.5");

		let bad = listener_delivery(result(Some(404.into()), None, None));
		assert_eq!(
			bad.error.as_deref(),
			Some("Local endpoint returned HTTP 404")
		);
		let none = listener_delivery(result(None, None, Some("ECONNREFUSED")));
		assert!(!none.ok);
		assert_eq!(none.error.as_deref(), Some("ECONNREFUSED"));
		let null = listener_delivery(result(None, None, None));
		assert_eq!(
			null.error.as_deref(),
			Some("Local endpoint returned HTTP null")
		);

		let long = listener_delivery(result(Some(200.into()), Some("x".repeat(20_000)), None));
		assert_eq!(
			long.response_body.unwrap().len(),
			WEBHOOK_RESPONSE_BODY_MAX_CHARS
		);

		assert_eq!(
			listener_timeout().error.as_deref(),
			Some("The listener did not report a result within 15s.")
		);
	}

	/// Against local NATS: a replica holding the stream answers on the
	/// result subject; another session's subject is never reached.
	#[tokio::test]
	async fn relays_through_nats_and_waits_for_the_result() {
		let bus =
			Bus::new(&std::env::var("NATS_URL").unwrap_or_else(|_| "nats://127.0.0.1:4222".into()));
		if bus.ping().await.is_err() {
			eprintln!("skipping: NATS not reachable");
			return;
		}
		let session_id = new_session_id();
		let mut listener = bus
			.subscribe_subject(event_subject(&session_id))
			.await
			.unwrap();
		let answering = bus.clone();
		let sid = session_id.clone();
		tokio::spawn(async move {
			let event: ListenEventMessage = listener.next_json().await.unwrap();
			assert_eq!(event.event_id, "whev_test_1");
			answering
				.publish(
					&result_subject(&sid, &event.delivery_id),
					&json!({"deliveryId": event.delivery_id, "status": 201, "body": "created", "durationMs": 4, "error": null}),
				)
				.await
				.unwrap();
		});
		let event = signed();
		let message = ListenEventMessage {
			delivery_id: new_delivery_id(),
			event_id: event.event_id().into(),
			event_type: "email.sent".into(),
			headers: event.headers.clone(),
			raw_body: event.raw_body.clone(),
		};
		let delivery = deliver_to_listener(&bus, &session_id, &message)
			.await
			.unwrap();
		assert!(delivery.ok);
		assert_eq!(delivery.response_status, Some(201.into()));
		assert_eq!(delivery.response_body.as_deref(), Some("created"));
	}
}
