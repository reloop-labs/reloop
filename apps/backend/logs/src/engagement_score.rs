//! Per-contact engagement score (0–100). It answers "is this contact safe
//! and valuable to keep mailing?" from lifetime counts for one recipient.
//!
//! - deliveryRate = delivered / max(sent, 1)                 weight 0.20
//! - openRate     = opened / max(delivered, 1)               weight 0.35
//! - ctor         = clicked / opened (0 without opens)       weight 0.25
//! - ctrScaled    = min(clicked / max(delivered, 1) * 5, 1)   weight 0.20
//!
//! Bounces (-40), failures (-25) and complaints (-60), each times its share
//! of all emails, are subtracted; any complaint caps the score at 40. Fewer
//! than 5 deliveries shrink the score toward 50. Nothing sent yet is "New"
//! with a null score.

use serde::Serialize;
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub enum EngagementRating {
	New,
	Excellent,
	Good,
	Fair,
	#[serde(rename = "At risk")]
	AtRisk,
	Poor,
}

/// Lifetime counts for one recipient address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema, sqlx::FromRow)]
pub struct EngagementInputs {
	pub total: i32,
	pub sent: i32,
	pub delivered: i32,
	pub opened: i32,
	pub clicked: i32,
	pub bounced: i32,
	pub failed: i32,
	pub complained: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, ToSchema)]
pub struct Engagement {
	/// 0–100 engagement score, null when nothing sent yet ("New").
	#[schema(required = true)]
	pub score: Option<i64>,
	pub rating: EngagementRating,
}

fn clamp01(n: f64) -> f64 {
	if n.is_nan() { 0.0 } else { n.clamp(0.0, 1.0) }
}

pub fn score_contact_engagement(inputs: EngagementInputs) -> Engagement {
	let EngagementInputs {
		total,
		sent,
		delivered,
		opened,
		clicked,
		bounced,
		failed,
		complained,
	} = inputs;
	let [
		total,
		sent,
		delivered,
		opened,
		clicked,
		bounced,
		failed,
		complained,
	] = [
		total, sent, delivered, opened, clicked, bounced, failed, complained,
	]
	.map(f64::from);

	if sent <= 0.0 {
		return Engagement {
			score: None,
			rating: EngagementRating::New,
		};
	}

	let safe_total = total.max(1.0);
	let delivery_rate = clamp01(delivered / sent.max(1.0));
	let open_rate = clamp01(opened / delivered.max(1.0));
	let ctor = if opened > 0.0 {
		clamp01(clicked / opened)
	} else {
		0.0
	};
	let ctr_scaled = clamp01((clicked / delivered.max(1.0)) * 5.0);

	let raw = 100.0 * (0.2 * delivery_rate + 0.35 * open_rate + 0.25 * ctor + 0.2 * ctr_scaled);
	let penalty = 40.0 * (bounced / safe_total)
		+ 25.0 * (failed / safe_total)
		+ 60.0 * (complained / safe_total);

	let mut value = (raw - penalty).clamp(0.0, 100.0);
	if complained > 0.0 {
		value = value.min(40.0);
	}

	let confidence = (delivered / 5.0).min(1.0);
	// Math.round: halves round up (the value is never negative here).
	let score = (50.0 + (value - 50.0) * confidence + 0.5).floor() as i64;

	let rating = match score {
		80.. => EngagementRating::Excellent,
		60.. => EngagementRating::Good,
		40.. => EngagementRating::Fair,
		20.. => EngagementRating::AtRisk,
		_ => EngagementRating::Poor,
	};
	Engagement {
		score: Some(score),
		rating,
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	fn inputs(counts: [i32; 8]) -> EngagementInputs {
		let [
			total,
			sent,
			delivered,
			opened,
			clicked,
			bounced,
			failed,
			complained,
		] = counts;
		EngagementInputs {
			total,
			sent,
			delivered,
			opened,
			clicked,
			bounced,
			failed,
			complained,
		}
	}

	#[test]
	fn returns_new_when_nothing_sent() {
		assert_eq!(
			score_contact_engagement(inputs([0; 8])),
			Engagement {
				score: None,
				rating: EngagementRating::New
			}
		);
	}

	#[test]
	fn rewards_engaged_contacts() {
		let result = score_contact_engagement(inputs([10, 10, 10, 8, 3, 0, 0, 0]));
		assert!(result.score.unwrap() >= 60);
		assert!(matches!(
			result.rating,
			EngagementRating::Good | EngagementRating::Excellent
		));
	}

	#[test]
	fn punishes_unengaged_contacts() {
		let result = score_contact_engagement(inputs([10, 10, 10, 1, 0, 0, 0, 0]));
		assert!(result.score.unwrap() < 40);
		assert!(matches!(
			result.rating,
			EngagementRating::AtRisk | EngagementRating::Poor
		));
	}

	#[test]
	fn caps_score_on_spam_complaint() {
		let result = score_contact_engagement(inputs([10, 10, 10, 9, 5, 0, 0, 1]));
		assert!(result.score.unwrap() <= 40);
	}

	#[test]
	fn shrinks_tiny_samples_toward_neutral() {
		let score = score_contact_engagement(inputs([1, 1, 1, 1, 0, 0, 0, 0]))
			.score
			.unwrap();
		assert!((50..70).contains(&score));
	}

	#[test]
	fn bounces_drag_the_score_down() {
		let clean = score_contact_engagement(inputs([5, 5, 5, 2, 1, 0, 0, 0]));
		let bouncy = score_contact_engagement(inputs([5, 5, 3, 2, 1, 2, 0, 0]));
		assert!(bouncy.score.unwrap() < clean.score.unwrap());
	}

	#[test]
	fn exact_values_match_the_typescript_formula() {
		// Computed with the TypeScript implementation.
		assert_eq!(
			score_contact_engagement(inputs([10, 10, 10, 8, 3, 0, 0, 0])),
			Engagement {
				score: Some(77),
				rating: EngagementRating::Good
			}
		);
		for counts in [[1, 1, 1, 1, 0, 0, 0, 0], [5, 5, 3, 2, 1, 2, 0, 0]] {
			assert_eq!(
				score_contact_engagement(inputs(counts)),
				Engagement {
					score: Some(51),
					rating: EngagementRating::Fair
				}
			);
		}
		assert_eq!(
			score_contact_engagement(inputs([10, 10, 10, 9, 5, 0, 0, 1])).score,
			Some(40)
		);
	}

	#[test]
	fn serializes_like_typescript() {
		let json = serde_json::to_string(&Engagement {
			score: None,
			rating: EngagementRating::AtRisk,
		})
		.unwrap();
		assert_eq!(json, r#"{"score":null,"rating":"At risk"}"#);
	}
}
