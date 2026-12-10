import { BusEvent } from "@reloop/bus";
import { appName } from "@reloop/email/brand";
import { emailConfig } from "@reloop/email/email.config";
import DedicatedIpAssignedEmail from "@reloop/email/emails/dedicated-ip-assigned";
import { render, toPlainText } from "@reloop/email/render";
import { formatFrom } from "@reloop/email/utils/address";
import { claimOnce, releaseClaim } from "@reloop/email/utils/dedup";
import { sendEmail } from "@reloop/email/utils/email";
import { requireReloopSenderDomain } from "@reloop/email/utils/sender-domain";
import { subscribeWorker } from "@reloop/email/utils/worker";
import { log } from "evlog";
import React from "react";

export async function initDedicatedIpSubscribers() {
	await subscribeWorker(
		BusEvent.DEDICATED_IP_OWNER_NOTIFIED,
		async (payload) => {
			// Guards a double click; an admin can re-notify after a minute.
			const dedupKey = `email:dedicated-ip-notified:${payload.assignmentId}`;
			try {
				if (!(await claimOnce(dedupKey, 60))) {
					log.warn(
						"server",
						`Duplicate DEDICATED_IP_OWNER_NOTIFIED for ${payload.assignmentId}, skipping`,
					);
					return;
				}

				const html = await render(
					React.createElement(DedicatedIpAssignedEmail, {
						fullName: payload.ownerName,
						organizationName: payload.organizationName,
						address: payload.address,
						hostname: payload.hostname,
						warmup: payload.warmup,
						dashboardUrl: `${emailConfig.BASE_URL}/dashboard/settings/dedicated-ip`,
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					from: formatFrom(appName, `support@${requireReloopSenderDomain()}`),
					to: payload.ownerEmail,
					subject: `${payload.organizationName} now has a dedicated sending IP`,
					html,
					text,
				});
			} catch (error) {
				await releaseClaim(dedupKey);
				log.error({
					...{ error, assignmentId: payload.assignmentId },
					message: "Failed to send dedicated IP email",
				});
			}
		},
		{ queue: "dedicated-ip-email-worker" },
	);
}
