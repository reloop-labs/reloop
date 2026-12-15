//! `organization.created` → provision billing rows, then (billing on) the
//! Polar customer (`organization.subscriber.ts`).
//!
//! Provisioning is idempotent (it creates only missing rows, with
//! `ON CONFLICT DO NOTHING`), so a redelivered event is a no-op.

use anyhow::Context;

use crate::{
	models::OrganizationCreatedPayload,
	org_billing::{ensure_polar_customer_for_org, get_or_provision_org_billing_tx},
	polar::PolarBilling,
	state::AppState,
};

pub async fn handle_organization_created(
	state: &AppState,
	payload: OrganizationCreatedPayload,
) -> anyhow::Result<()> {
	let organization_id = payload.id.as_str();
	tracing::info!(organization_id, "Handling ORGANIZATION_CREATED");
	get_or_provision_org_billing_tx(&state.db, organization_id)
		.await
		.context("Failed to initialize credits")?;

	if state.polar.enabled()
		&& let Err(error) =
			ensure_polar_customer_for_org(&state.db, &state.polar, organization_id).await
	{
		tracing::error!(
			organization_id,
			error = %format!("{error:#}"),
			"Failed to create Polar customer for new organization"
		);
	}

	tracing::info!(organization_id, "Initialized billing for new organization");
	Ok(())
}
