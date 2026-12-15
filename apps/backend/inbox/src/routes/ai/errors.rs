//! The `createError` calls of `ai.controllers.ts`, with the TS wording.

use reloop_service::ApiError;

pub fn subject_text_required() -> ApiError {
	ApiError::new(400, "Text or body is required")
		.why("Request body text was empty")
		.fix("Provide email body text to generate a subject")
}

pub fn prompt_required() -> ApiError {
	ApiError::new(400, "Prompt is required")
		.why("Request body prompt, subject, and recipients were all empty")
		.fix("Provide a prompt describing the email, or a subject/recipients for auto-generation")
}

pub fn thread_id_required() -> ApiError {
	ApiError::new(400, "threadId is required")
		.why("Request body threadId was empty")
		.fix("Provide the thread ID to draft a reply against")
}

pub fn thread_has_no_messages(thread_id: &str) -> ApiError {
	ApiError::new(400, "Thread has no messages")
		.why(format!("Thread {thread_id} has an empty conversation"))
		.fix("Wait for at least one message before generating a reply")
}
