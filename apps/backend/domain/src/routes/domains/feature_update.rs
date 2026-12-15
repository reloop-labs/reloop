//! A port of `utils/domain-feature-update.ts` (group `domains`).

/// `DomainFeatureFlags`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomainFeatureFlags {
	pub sending: bool,
	pub receiving: bool,
	pub click_tracking: bool,
	pub open_tracking: bool,
}

/// `DomainFeatureUpdate`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DomainFeatureUpdate {
	pub sending: Option<bool>,
	pub receiving: Option<bool>,
	pub click_tracking: Option<bool>,
	pub open_tracking: Option<bool>,
}

/// `resolveDomainFeatureFlags(current, update)`.
pub fn resolve_domain_feature_flags(
	current: DomainFeatureFlags,
	update: DomainFeatureUpdate,
) -> DomainFeatureFlags {
	DomainFeatureFlags {
		sending: update.sending.unwrap_or(current.sending),
		receiving: update.receiving.unwrap_or(current.receiving),
		click_tracking: update.click_tracking.unwrap_or(current.click_tracking),
		open_tracking: update.open_tracking.unwrap_or(current.open_tracking),
	}
}

/// `shouldReverifyDomainAfterFeatureUpdate`: full-domain re-verify (status
/// → verifying) only when a feature is newly turned on. Disabling
/// sending/receiving/tracking must not flip domain status.
pub fn should_reverify_domain_after_feature_update(
	previous_status: &str,
	previous: DomainFeatureFlags,
	next: DomainFeatureFlags,
) -> bool {
	if previous_status == "pending" {
		return false;
	}
	let sending_turned_on = next.sending && !previous.sending;
	let receiving_turned_on = next.receiving && !previous.receiving;
	let tracking_turned_on = (next.click_tracking && !previous.click_tracking)
		|| (next.open_tracking && !previous.open_tracking);
	sending_turned_on || receiving_turned_on || tracking_turned_on
}

/// `sendingTurnedOff`.
pub fn sending_turned_off(previous: DomainFeatureFlags, next: DomainFeatureFlags) -> bool {
	previous.sending && !next.sending
}

/// `receivingTurnedOff`.
pub fn receiving_turned_off(previous: DomainFeatureFlags, next: DomainFeatureFlags) -> bool {
	previous.receiving && !next.receiving
}

/// `trackingTurnedOff`.
pub fn tracking_turned_off(previous: DomainFeatureFlags, next: DomainFeatureFlags) -> bool {
	let was_on = previous.click_tracking || previous.open_tracking;
	let is_on = next.click_tracking || next.open_tracking;
	was_on && !is_on
}

#[cfg(test)]
mod tests {
	use super::*;

	const ACTIVE: DomainFeatureFlags = DomainFeatureFlags {
		sending: true,
		receiving: true,
		click_tracking: true,
		open_tracking: true,
	};

	/// `domain-feature-update.test.ts`: does not re-verify a pending domain.
	#[test]
	fn does_not_reverify_a_pending_domain() {
		let previous = DomainFeatureFlags {
			sending: false,
			..ACTIVE
		};
		assert!(!should_reverify_domain_after_feature_update(
			"pending", previous, ACTIVE
		));
	}

	/// Does not re-verify when sending, receiving, or tracking is turned off.
	#[test]
	fn does_not_reverify_when_a_feature_is_turned_off() {
		for next in [
			DomainFeatureFlags {
				sending: false,
				..ACTIVE
			},
			DomainFeatureFlags {
				receiving: false,
				..ACTIVE
			},
			DomainFeatureFlags {
				click_tracking: false,
				open_tracking: false,
				..ACTIVE
			},
		] {
			assert!(!should_reverify_domain_after_feature_update(
				"active", ACTIVE, next
			));
		}
	}

	/// Re-verifies only when a feature is newly turned on.
	#[test]
	fn reverifies_only_when_a_feature_is_newly_turned_on() {
		assert!(should_reverify_domain_after_feature_update(
			"active",
			DomainFeatureFlags {
				sending: false,
				..ACTIVE
			},
			ACTIVE
		));
		assert!(should_reverify_domain_after_feature_update(
			"active",
			DomainFeatureFlags {
				receiving: false,
				..ACTIVE
			},
			ACTIVE
		));
		assert!(should_reverify_domain_after_feature_update(
			"active",
			DomainFeatureFlags {
				click_tracking: false,
				open_tracking: false,
				..ACTIVE
			},
			DomainFeatureFlags {
				click_tracking: true,
				open_tracking: false,
				..ACTIVE
			}
		));
	}

	/// Detects sending, receiving, and tracking being turned off.
	#[test]
	fn feature_off_helpers() {
		let next = resolve_domain_feature_flags(
			ACTIVE,
			DomainFeatureUpdate {
				sending: Some(false),
				receiving: Some(false),
				click_tracking: Some(false),
				open_tracking: Some(false),
			},
		);
		assert!(sending_turned_off(ACTIVE, next));
		assert!(receiving_turned_off(ACTIVE, next));
		assert!(tracking_turned_off(ACTIVE, next));
		assert_eq!(
			resolve_domain_feature_flags(ACTIVE, DomainFeatureUpdate::default()),
			ACTIVE
		);
	}
}
