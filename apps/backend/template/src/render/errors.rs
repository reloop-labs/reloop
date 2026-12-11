//! The renderer's ApiErrors, worded as `TemplateErrors` in the TS service.

use reloop_service::ApiError;

pub fn html_required() -> ApiError {
	ApiError::new(400, "HTML is required")
		.why("The request body did not include an html string to render.")
		.fix("Send a JSON body with a non-empty `html` field.")
}

pub fn html_too_large(size: usize, max: usize) -> ApiError {
	ApiError::new(400, "HTML is too large")
		.why(format!(
			"The HTML payload is {size} bytes, which exceeds the {max} byte limit."
		))
		.fix("Reduce the HTML size or split the document before converting.")
}

pub fn invalid_image_format(format: &str) -> ApiError {
	ApiError::new(400, "Invalid image format")
		.why(format!("Format \"{format}\" is not supported."))
		.fix("Use png, jpeg, or webp.")
}

pub fn invalid_image_width(width: f64, min: f64, max: f64) -> ApiError {
	ApiError::new(400, "Invalid image width")
		.why(format!(
			"Width {width} is outside the allowed range {min}–{max}."
		))
		.fix(format!("Pass a width between {min} and {max}."))
}

/// `reason` is ours (a timeout, "Chromium is unavailable"), never a raw
/// CDP or process error: those go to the log only.
pub fn html_to_image_failed(reason: impl Into<String>) -> ApiError {
	ApiError::new(500, "Failed to convert HTML to an image")
		.why(reason.into())
		.fix("Verify the HTML is valid and that Chromium is available to the template service.")
}

pub fn html_to_image_busy() -> ApiError {
	ApiError::new(503, "Renderer busy")
		.why("Too many HTML-to-image renders are already queued.")
		.fix("Retry in a few seconds.")
}

pub fn not_found(id: &str) -> ApiError {
	ApiError::new(404, "Template not found")
		.why(format!("Template with id \"{id}\" not found"))
		.fix("Verify the template ID and ensure it exists and has not been deleted.")
}

pub fn thumbnail_not_found(id: &str) -> ApiError {
	ApiError::new(404, "Template thumbnail not found")
		.why(format!("Template \"{id}\" has no saved HTML to preview."))
		.fix("Save a draft of the template so a thumbnail can be generated.")
}
