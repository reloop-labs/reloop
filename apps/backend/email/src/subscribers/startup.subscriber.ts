import { BusEvent } from "@reloop/bus";
import { appName } from "@reloop/email/brand";
import { emailConfig } from "@reloop/email/email.config";
import StartupApprovedEmail from "@reloop/email/emails/startup-approved";
import { render, toPlainText } from "@reloop/email/render";
import { formatFrom } from "@reloop/email/utils/address";
import { claimOnce, releaseClaim } from "@reloop/email/utils/dedup";
import { sendEmail } from "@reloop/email/utils/email";
import { requireReloopSenderDomain } from "@reloop/email/utils/sender-domain";
import { subscribeWorker } from "@reloop/email/utils/worker";
import { log } from "evlog";
import React from "react";

export async function initStartupSubscribers() {
	await subscribeWorker(
		BusEvent.STARTUP_APPLICATION_APPROVED,
		async (payload) => {
			const dedupKey = `email:startup-approved:${payload.applicationId}`;
			try {
				if (!(await claimOnce(dedupKey, 60))) {
					log.warn(
						"server",
						`Duplicate STARTUP_APPLICATION_APPROVED for ${payload.applicationId}, skipping`,
					);
					return;
				}

				const html = await render(
					React.createElement(StartupApprovedEmail, {
						fullName: payload.fullName,
						company: payload.company,
						email: payload.email,
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					from: formatFrom(
						`${appName} Startups`,
						`startups@${requireReloopSenderDomain()}`,
					),
					to: payload.email,
					subject: `Your ${appName} for Startups application is approved`,
					html,
					text,
				});
			} catch (error) {
				await releaseClaim(dedupKey);
				log.error({
					...{ error, applicationId: payload.applicationId },
					message: "Failed to send startup approved email",
				});
			}
		},
		{ queue: "startup-email-worker" },
	);
}
