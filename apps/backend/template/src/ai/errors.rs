//! The AI routes' errors (`TemplateErrors.aiModelNotAllowed`,
//! `aiInputTooLarge`), same status, message, why and fix as TS. The rate
//! limit errors are the crate's (`crate::errors`).

use reloop_service::ApiError;

pub fn model_not_allowed(model: &str) -> ApiError {
	ApiError::new(400, "AI model not allowed")
		.why(format!(
			"The model \"{model}\" is not on this server's allow-list."
		))
		.fix("Omit `model` to use the default, or pick one of the models the server allows (AI_ALLOWED_MODELS).")
}

pub fn input_too_large(why: String) -> ApiError {
	ApiError::new(400, "AI request too large")
		.why(why)
		.fix("Shorten the prompt, conversation or editor snapshot and retry.")
}
