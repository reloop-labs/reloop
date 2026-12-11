//! End-to-end tests of the AI client and agent against a local mock of an
//! OpenAI-compatible provider: streaming, upstream errors, oversized and
//! stalled responses, cancellation on client disconnect, and reference
//! images.

use std::{
	convert::Infallible,
	sync::{
		Arc, Mutex,
		atomic::{AtomicBool, AtomicUsize, Ordering},
	},
	time::Duration,
};

use axum::{
	Json, Router,
	body::{Body, Bytes},
	extract::State,
	http::{HeaderMap, StatusCode},
	response::{IntoResponse, Response},
	routing::{get, post},
};
use futures_util::{StreamExt, stream};
use serde_json::Value;

use super::{
	Ai,
	agent::AgentRun,
	config::AiConfig,
	generate::{AiStreamInput, StreamKind},
	images::ImagePolicy,
	llm::{MAX_UPSTREAM_BYTES, StreamFailed},
	types::{AgentMode, AiMode, Attachment, ChatMessage, ChatRole},
};
use crate::routes::ai::generate::respond;

const SECRET_ERROR_BODY: &str = "upstream says: key sk-live-SECRET is invalid for prompt";

#[derive(Default)]
struct Mock {
	requests: Mutex<Vec<(HeaderMap, Value)>>,
	/// Set when a streamed response body is dropped (client went away).
	dropped: AtomicBool,
	image_hits: AtomicUsize,
}

struct DropFlag(Arc<Mock>);

impl Drop for DropFlag {
	fn drop(&mut self) {
		self.0.dropped.store(true, Ordering::SeqCst);
	}
}

fn delta(text: &str) -> Bytes {
	let json = serde_json::json!({"choices": [{"delta": {"content": text}}]});
	Bytes::from(format!("data: {json}\n\n"))
}

fn sse(
	frames: impl futures_util::Stream<Item = Bytes> + Send + 'static,
	mock: Arc<Mock>,
) -> Response {
	let flag = DropFlag(mock);
	let body = frames.map(move |frame| {
		let _flag = &flag;
		Ok::<_, Infallible>(frame)
	});
	Response::builder()
		.header("content-type", "text/event-stream")
		.body(Body::from_stream(body))
		.unwrap()
}

async fn chat(
	State(mock): State<Arc<Mock>>,
	headers: HeaderMap,
	Json(body): Json<Value>,
) -> Response {
	let model = body["model"].as_str().unwrap_or_default().to_string();
	mock.requests.lock().unwrap().push((headers, body.clone()));
	match model.as_str() {
		"err-model" => (StatusCode::INTERNAL_SERVER_ERROR, SECRET_ERROR_BODY).into_response(),
		"big-model" => {
			// Endless 64 KiB lines of valid deltas.
			let line = delta(&"x".repeat(64 * 1024));
			sse(stream::repeat(line), mock.clone())
		}
		"stall-model" => sse(
			stream::iter([delta("<p>")]).chain(stream::pending()),
			mock.clone(),
		),
		"midfail-model" => sse(
			stream::iter([
				delta("<p>partial"),
				Bytes::from("data: {\"error\":{\"message\":\"sk-live-SECRET\"}}\n\n"),
				delta("never"),
			]),
			mock.clone(),
		),
		"plan-model" => sse(
			stream::iter([
				delta(
					"```json\n{\"summary\":\"Launch plan\",\"steps\":[{\"id\":\"hero\",\"title\":\"Hero\"}",
				),
				delta("]}\n```"),
				Bytes::from("data: [DONE]\n\n"),
			]),
			mock.clone(),
		),
		"leak-model" => sse(
			stream::iter([
				delta("## Conversation\nUser:\nhi <p>x</p>"),
				Bytes::from("data: [DONE]\n\n"),
			]),
			mock.clone(),
		),
		_ => sse(
			stream::iter([
				Bytes::from(": OPENROUTER PROCESSING\n\n"),
				Bytes::from("data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n"),
				delta("<table style=\"width:600px\"><tr><td>"),
				// A delta split across two reads.
				Bytes::from("data: {\"choices\":[{\"delta\":{\"cont"),
				Bytes::from("ent\":\"Hi {{first_name}} <a href=\\\"#\\\">Go</a>\"}}]}\r\n\r\n"),
				delta("</td></tr></table>"),
				Bytes::from("data: [DONE]\n\n"),
				delta("after done is ignored"),
			]),
			mock.clone(),
		),
	}
}

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];

async fn image_png(State(mock): State<Arc<Mock>>) -> Response {
	mock.image_hits.fetch_add(1, Ordering::SeqCst);
	([("content-type", "image/png")], PNG).into_response()
}

async fn image_html(State(mock): State<Arc<Mock>>) -> Response {
	mock.image_hits.fetch_add(1, Ordering::SeqCst);
	([("content-type", "image/png")], "<html>not an image</html>").into_response()
}

async fn image_big(State(mock): State<Arc<Mock>>) -> Response {
	mock.image_hits.fetch_add(1, Ordering::SeqCst);
	let mut bytes = PNG.to_vec();
	bytes.resize(6 * 1024 * 1024, 0);
	([("content-type", "image/png")], bytes).into_response()
}

async fn redirect() -> Response {
	(StatusCode::FOUND, [("location", "http://169.254.169.254/")]).into_response()
}

async fn start_mock() -> (String, Arc<Mock>) {
	let mock = Arc::new(Mock::default());
	let app = Router::new()
		.route("/chat/completions", post(chat))
		.route("/v1/chat/completions", post(chat))
		.route("/img.png", get(image_png))
		.route("/fake.png", get(image_html))
		.route("/big.png", get(image_big))
		.route("/redirect.png", get(redirect))
		.with_state(mock.clone());
	let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
	let addr = listener.local_addr().unwrap();
	tokio::spawn(async move { axum::serve(listener, app).await.ok() });
	(format!("http://{addr}"), mock)
}

fn config(base: &str) -> AiConfig {
	AiConfig {
		// Nothing listens on port 9: Ollama is "down".
		ollama_base_url: "http://127.0.0.1:9".into(),
		gemma_model: "gemma2:9b".into(),
		openrouter_api_key: String::new(),
		openrouter_model: "inclusionai/ling-3.0-flash:free".into(),
		vision_model: "gemini-2.0-flash".into(),
		vision_max_images: 4,
		gemini_api_key: None,
		openai_api_key: Some("sk-server".into()),
		openai_vision_model: "gpt-4o-mini".into(),
		extra_allowed_models: Vec::new(),
		base_url: "https://local.reloop.sh".into(),
		openrouter_base_url: base.into(),
		openai_base_url: base.into(),
		gemini_base_url: base.into(),
		org_max: 200,
		user_max: 50,
		window_seconds: 3600,
		streams_per_org: 10,
		streams_per_user: 3,
	}
}

fn ai(config: AiConfig) -> Arc<Ai> {
	Ai::with_policy(
		config,
		ImagePolicy {
			allow_http: true,
			allow_private: true,
			any_port: true,
		},
	)
	.unwrap()
}

fn input<'a>(model: &'a str, images: &'a [String]) -> AiStreamInput<'a> {
	AiStreamInput {
		prompt: "A welcome email",
		system: "server system prompt",
		model: Some(model),
		api_key: None,
		images,
	}
}

async fn collect_text(ai: &Ai, model: &str) -> Vec<Result<String, StreamFailed>> {
	let stream = ai.create_ai_stream(input(model, &[])).await;
	tokio::time::timeout(Duration::from_secs(20), stream.text.collect::<Vec<_>>())
		.await
		.expect("stream did not end")
}

#[tokio::test]
async fn streams_deltas_from_an_openai_compatible_provider() {
	let (base, mock) = start_mock().await;
	let ai = ai(config(&base));
	let items = collect_text(&ai, "ok-model").await;
	let text: String = items.into_iter().map(Result::unwrap).collect();
	assert_eq!(
		text,
		"<table style=\"width:600px\"><tr><td>Hi {{first_name}} <a href=\"#\">Go</a></td></tr></table>"
	);
	let requests = mock.requests.lock().unwrap();
	let (headers, body) = &requests[0];
	assert_eq!(headers["authorization"], "Bearer sk-server");
	assert_eq!(body["stream"], true);
	assert_eq!(body["max_completion_tokens"], 8000);
	assert_eq!(body["messages"][0]["content"], "server system prompt");
	assert_eq!(body["messages"][1]["content"], "A welcome email");
}

#[tokio::test]
async fn caller_key_replaces_the_server_key() {
	let (base, mock) = start_mock().await;
	let ai = ai(config(&base));
	let stream = ai
		.create_ai_stream(AiStreamInput {
			api_key: Some("sk-caller"),
			..input("ok-model", &[])
		})
		.await;
	let _ = stream.text.collect::<Vec<_>>().await;
	assert_eq!(
		mock.requests.lock().unwrap()[0].0["authorization"],
		"Bearer sk-caller"
	);
}

#[tokio::test]
async fn upstream_errors_end_the_stream_without_their_body() {
	let (base, _mock) = start_mock().await;
	let ai = ai(config(&base));
	let items = collect_text(&ai, "err-model").await;
	assert_eq!(items, vec![Err(StreamFailed)]);

	// The response formats carry no upstream detail either.
	for mode in [AiMode::SseText, AiMode::UiMessageStream, AiMode::TextStream] {
		let stream = ai.create_ai_stream(input("err-model", &[])).await;
		let slot = ai.streams.acquire("org", "user").unwrap();
		let body = body_text(respond(mode, stream, slot)).await;
		assert!(!body.contains("SECRET"), "{body}");
		assert!(!body.contains("upstream"), "{body}");
		match mode {
			AiMode::SseText => assert_eq!(body, "data: [DONE]\n\n"),
			AiMode::UiMessageStream => {
				assert!(body.contains(r#"{"type":"error","errorText":"An error occurred."}"#))
			}
			_ => assert_eq!(body, ""),
		}
	}

	let items = collect_text(&ai, "midfail-model").await;
	assert_eq!(items, vec![Ok("<p>partial".to_string()), Err(StreamFailed)]);
}

#[tokio::test]
async fn oversized_upstream_responses_are_cut_off() {
	let (base, mock) = start_mock().await;
	let ai = ai(config(&base));
	let items = collect_text(&ai, "big-model").await;
	let produced: usize = items
		.iter()
		.filter_map(|i| i.as_ref().ok())
		.map(String::len)
		.sum();
	assert!(produced <= super::llm::MAX_TEXT_BYTES, "{produced}");
	assert!(produced < MAX_UPSTREAM_BYTES);
	tokio::time::sleep(Duration::from_millis(200)).await;
	assert!(mock.dropped.load(Ordering::SeqCst), "upstream not closed");
}

async fn body_text(response: Response) -> String {
	let bytes = tokio::time::timeout(
		Duration::from_secs(20),
		axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024),
	)
	.await
	.expect("body did not end")
	.unwrap();
	String::from_utf8(bytes.to_vec()).unwrap()
}

#[tokio::test]
async fn response_modes_match_the_ts_wire_formats() {
	let (base, _mock) = start_mock().await;
	let ai = ai(config(&base));

	let stream = ai.create_ai_stream(input("ok-model", &[])).await;
	assert_eq!(stream.kind, StreamKind::Sdk);
	let response = respond(
		AiMode::SseText,
		stream,
		ai.streams.acquire("o", "u").unwrap(),
	);
	assert_eq!(response.headers()["content-type"], "text/event-stream");
	assert_eq!(response.headers()["cache-control"], "no-cache");
	let body = body_text(response).await;
	assert!(
		body.starts_with("data: \"<table style=\\\"width:600px\\\"><tr><td>\"\n\n"),
		"{body}"
	);
	assert!(
		body.ends_with("data: \"</td></tr></table>\"\n\ndata: [DONE]\n\n"),
		"{body}"
	);

	let stream = ai.create_ai_stream(input("ok-model", &[])).await;
	let response = respond(
		AiMode::TextStream,
		stream,
		ai.streams.acquire("o", "u").unwrap(),
	);
	assert_eq!(
		response.headers()["content-type"],
		"text/plain; charset=utf-8"
	);
	assert!(body_text(response).await.starts_with("<table"));

	let stream = ai.create_ai_stream(input("ok-model", &[])).await;
	let response = respond(
		AiMode::UiMessageResponse,
		stream,
		ai.streams.acquire("o", "u").unwrap(),
	);
	assert_eq!(response.headers()["x-vercel-ai-ui-message-stream"], "v1");
	let body = body_text(response).await;
	assert!(body.starts_with(
		"data: {\"type\":\"start\"}\n\ndata: {\"type\":\"start-step\"}\n\ndata: {\"type\":\"text-start\",\"id\":\"txt-0\"}\n\ndata: {\"type\":\"text-delta\",\"id\":\"txt-0\",\"delta\":\"<table"
	), "{body}");
	assert!(body.ends_with(
		"data: {\"type\":\"text-end\",\"id\":\"txt-0\"}\n\ndata: {\"type\":\"finish-step\"}\n\ndata: {\"type\":\"finish\",\"finishReason\":\"stop\"}\n\ndata: [DONE]\n\n"
	), "{body}");
	// Every slot was released with its body.
	assert_eq!(ai.streams.open_for_organization("o"), 0);
}

#[tokio::test]
async fn no_provider_falls_back_to_the_mock_without_echoing_the_prompt() {
	let mut config = config("http://127.0.0.1:9");
	config.openai_api_key = None;
	let ai = ai(config);
	let stream = ai
		.create_ai_stream(AiStreamInput {
			prompt: "## Conversation\nUser:\n<script>alert(1)</script> launch\n\nRespond with the complete email HTML only",
			system: "s",
			model: None,
			api_key: None,
			images: &[],
		})
		.await;
	assert_eq!(stream.kind, StreamKind::Raw);
	let text: String = stream
		.text
		.map(Result::unwrap)
		.collect::<Vec<_>>()
		.await
		.concat();
	assert!(text.contains("<strong>alert(1) launch</strong>"), "{text}");
	assert!(!text.contains("<script>"));
	assert!(!text.contains("Respond with"));
}

#[tokio::test]
async fn client_disconnect_cancels_the_upstream_request() {
	let (base, mock) = start_mock().await;
	let ai = ai(config(&base));

	// `/v1/ai`: read one frame, then go away.
	let stream = ai.create_ai_stream(input("stall-model", &[])).await;
	let response = respond(
		AiMode::SseText,
		stream,
		ai.streams.acquire("o", "u").unwrap(),
	);
	let mut body = response.into_body().into_data_stream();
	let first = body.next().await.unwrap().unwrap();
	assert_eq!(&first[..], b"data: \"<p>\"\n\n");
	assert_eq!(ai.streams.open_for_organization("o"), 1);
	drop(body);
	assert_eq!(ai.streams.open_for_organization("o"), 0);
	wait_for(|| mock.dropped.load(Ordering::SeqCst)).await;

	// The agent: the run task is aborted with the response.
	mock.dropped.store(false, Ordering::SeqCst);
	let mut events = Box::pin(ai.agent_events(run("stall-model", "A welcome email")));
	loop {
		let event = tokio::time::timeout(Duration::from_secs(10), events.next())
			.await
			.unwrap()
			.unwrap();
		if format!("{event:?}").contains("html.delta") {
			break;
		}
	}
	drop(events);
	wait_for(|| mock.dropped.load(Ordering::SeqCst)).await;
}

async fn wait_for(condition: impl Fn() -> bool) {
	for _ in 0..100 {
		if condition() {
			return;
		}
		tokio::time::sleep(Duration::from_millis(20)).await;
	}
	panic!("condition not met");
}

fn run(model: &str, brief: &str) -> AgentRun {
	AgentRun {
		mode: AgentMode::Agent,
		messages: vec![ChatMessage {
			role: ChatRole::User,
			content: brief.into(),
		}],
		editor_snapshot: None,
		attachments: None,
		execute_plan: None,
		model: Some(model.into()),
	}
}

/// The events of a run, as JSON values.
async fn run_events(ai: &Arc<Ai>, run: AgentRun) -> Vec<Value> {
	let slot = ai.streams.acquire("org", "user").unwrap();
	let response = reloop_service::sse::response(slot, ai.agent_events(run));
	let body = body_text(response).await;
	body.split("\n\n")
		.filter_map(|frame| frame.strip_prefix("data: "))
		.map(|json| serde_json::from_str(json).unwrap())
		.collect()
}

fn types(events: &[Value]) -> Vec<&str> {
	events.iter().map(|e| e["type"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn agent_runs_the_tool_sequence() {
	let (base, _mock) = start_mock().await;
	let ai = ai(config(&base));
	let events = run_events(&ai, run("ok-model", "A welcome email")).await;
	let kinds = types(&events);
	assert_eq!(kinds[0], "run.started");
	assert_eq!(events[0]["mode"], "agent");
	assert!(events[0]["runId"].as_str().unwrap().starts_with("run_"));
	assert!(events[0]["ts"].is_i64());
	let run_id = &events[0]["runId"];
	assert!(events.iter().all(|e| &e["runId"] == run_id));
	assert_eq!(
		kinds
			.iter()
			.filter(|k| **k != "text.delta" && **k != "html.delta")
			.copied()
			.collect::<Vec<_>>(),
		vec![
			"run.started",
			"step.started",
			"step.finished",
			"step.started",
			"step.finished",
			"step.started",
			"step.finished",
			"variables",
			"step.started",
			"step.finished",
			"html.final",
			"run.finished",
		]
	);
	let steps: Vec<&str> = events
		.iter()
		.filter(|e| e["type"] == "step.finished")
		.map(|e| e["tool"].as_str().unwrap())
		.collect();
	assert_eq!(
		steps,
		vec![
			"get_editor_snapshot",
			"generate_email_html",
			"extract_variables",
			"critique_email"
		]
	);
	let generate = events
		.iter()
		.find(|e| e["type"] == "step.finished" && e["tool"] == "generate_email_html")
		.unwrap();
	assert_eq!(generate["label"], "Writing email HTML");
	assert_eq!(generate["status"], "ok");
	assert_eq!(generate["summary"], "Generated 89 characters of HTML");
	let vars = events.iter().find(|e| e["type"] == "variables").unwrap();
	assert_eq!(vars["variables"], serde_json::json!(["first_name"]));
	let last = events.last().unwrap();
	assert_eq!(last["status"], "ok");
	// Field order as TS: type, payload, runId, ts.
	let keys: Vec<&String> = events[0].as_object().unwrap().keys().collect();
	assert_eq!(keys, vec!["type", "mode", "runId", "ts"]);
}

#[tokio::test]
async fn agent_reports_upstream_failures_and_leaks_as_errors() {
	let (base, _mock) = start_mock().await;
	let ai = ai(config(&base));
	for (model, message) in [
		("err-model", "Model returned empty HTML"),
		(
			"leak-model",
			"Model returned invalid/leaked content (prompt dump). Check that OpenRouter/Ollama/Gemini/OpenAI is configured, then retry.",
		),
	] {
		let events = run_events(&ai, run(model, "A welcome email")).await;
		let error = events.iter().find(|e| e["type"] == "error").unwrap();
		assert_eq!(error["message"], message);
		assert_eq!(events.last().unwrap()["status"], "error");
		assert!(!serde_json::to_string(&events).unwrap().contains("SECRET"));
	}
}

#[tokio::test]
async fn plan_mode_emits_a_bounded_plan() {
	let (base, _mock) = start_mock().await;
	let ai = ai(config(&base));
	let mut plan_run = run("plan-model", "Launch email");
	plan_run.mode = AgentMode::Plan;
	let events = run_events(&ai, plan_run).await;
	let plan = events.iter().find(|e| e["type"] == "plan").unwrap();
	assert_eq!(plan["plan"]["summary"], "Launch plan");
	assert_eq!(plan["plan"]["steps"][0]["id"], "hero");
	assert!(plan["plan"]["steps"][0].get("detail").is_none());
	assert_eq!(events.last().unwrap()["status"], "planned");

	// A failed model call still yields the fallback plan.
	let mut failing = run("err-model", "Launch email");
	failing.mode = AgentMode::Plan;
	let events = run_events(&ai, failing).await;
	let plan = events.iter().find(|e| e["type"] == "plan").unwrap();
	assert_eq!(
		plan["plan"]["summary"],
		"Build a polished email for: Launch email"
	);
}

#[tokio::test]
async fn reference_images_are_fetched_checked_and_sent_inline() {
	let (base, mock) = start_mock().await;
	let ai = ai(config(&base));
	let images = vec![
		format!("{base}/img.png"),
		format!("{base}/fake.png"),
		format!("{base}/big.png"),
		format!("{base}/redirect.png"),
	];
	let stream = ai.create_ai_stream(input("ok-model", &images)).await;
	let _ = stream.text.collect::<Vec<_>>().await;
	assert_eq!(mock.image_hits.load(Ordering::SeqCst), 3);
	let requests = mock.requests.lock().unwrap();
	let (_, body) = &requests[0];
	// The OpenAI vision path keeps a non-OpenRouter model.
	assert_eq!(body["model"], "ok-model");
	let content = body["messages"][1]["content"].as_array().unwrap();
	// Only the real PNG; the HTML, the 6 MB file and the redirect are dropped.
	assert_eq!(content.len(), 2);
	assert_eq!(content[0]["text"], "A welcome email");
	assert!(
		content[1]["image_url"]["url"]
			.as_str()
			.unwrap()
			.starts_with("data:image/png;base64,")
	);
	assert!(
		body["messages"][0]["content"]
			.as_str()
			.unwrap()
			.contains("You may receive reference image(s)")
	);
}

#[tokio::test]
async fn agent_attachments_report_vision_availability() {
	let (base, _mock) = start_mock().await;
	let mut config = config(&base);
	config.openai_api_key = None;
	let ai = ai(config);
	let mut with_image = run("ok-model", "A welcome email");
	with_image.attachments = Some(vec![Attachment {
		url: "https://127.0.0.1/a.png".into(),
		mime: "image/png".into(),
		name: "a.png".into(),
	}]);
	let events = run_events(&ai, with_image).await;
	let analyze = events
		.iter()
		.find(|e| e["type"] == "step.finished" && e["tool"] == "analyze_references")
		.unwrap();
	assert_eq!(
		analyze["summary"],
		"Attached 1 image(s) but vision is unavailable — continuing text-only"
	);
	assert!(events.iter().any(|e| {
		e["type"] == "text.delta"
			&& e["text"]
				.as_str()
				.unwrap()
				.starts_with("⚠️ No vision model configured")
	}));
}
