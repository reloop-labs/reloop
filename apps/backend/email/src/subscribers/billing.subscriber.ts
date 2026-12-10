import { BusEvent } from "@reloop/bus";
import { appName } from "@reloop/email/brand";
import { emailConfig } from "@reloop/email/email.config";
import QuotaWarningEmail from "@reloop/email/emails/quota-warning";
import { render, toPlainText } from "@reloop/email/render";
import { formatFrom } from "@reloop/email/utils/address";
import { sendEmail } from "@reloop/email/utils/email";
import { requireReloopSenderDomain } from "@reloop/email/utils/sender-domain";
import { subscribeWorker } from "@reloop/email/utils/worker";
import { log } from "evlog";
import React from "react";

/**
 * payment.failed and trial.ending handlers were removed: nothing publishes
 * them, and NATS is unauthenticated, so they only let anyone on the network
 * send platform-branded billing mail to any address.
 */
export async function initBillingSubscribers() {
	// Quota Warning
	await subscribeWorker(
		BusEvent.QUOTA_WARNING,
		async (payload) => {
			try {
				const html = await render(
					React.createElement(QuotaWarningEmail, {
						fullName: "User",
						percentUsed: payload.percentage,
						emailsSent: 8000,
						emailsLimit: 10000,
						resetDate: "Next Month",
						upgradeUrl: `${emailConfig.BASE_URL}/dashboard/settings/billing/plans`,
						baseUrl: emailConfig.BASE_URL,
						dashboardUrl: `${emailConfig.BASE_URL}/dashboard`,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					from: formatFrom(
						`${appName} Support`,
						`support@${requireReloopSenderDomain()}`,
					),
					to: payload.email,
					subject: `Usage Alert: ${payload.percentage}% of your ${payload.resourceType} quota used`,
					html,
					text,
				});
			} catch (error) {
				log.error({
					...{
						error,
						email: payload.email,
						resourceType: payload.resourceType,
					},
					message: "Failed to send quota warning email",
				});
			}
		},
		{ queue: "billing-email-worker" },
	);
}
