import { BusEvent } from "@reloop/bus";
import { appName } from "@reloop/email/brand";
import { emailConfig } from "@reloop/email/email.config";
import ExportReadyEmail from "@reloop/email/emails/export-ready";
import { render, toPlainText } from "@reloop/email/render";
import { formatFrom } from "@reloop/email/utils/address";
import { claimOnce, releaseClaim } from "@reloop/email/utils/dedup";
import { sendEmail } from "@reloop/email/utils/email";
import { requireReloopSenderDomain } from "@reloop/email/utils/sender-domain";
import { subscribeWorker } from "@reloop/email/utils/worker";
import { log } from "evlog";
import React from "react";

export async function initExportSubscribers() {
	await subscribeWorker(
		BusEvent.CONTACT_EXPORT_READY,
		async (payload) => {
			const dedupKey = `email:export-ready:${payload.exportId}`;
			try {
				// Claim before sending (was: set after sending, so concurrent
				// duplicates all went out). Released below if the send fails.
				if (!(await claimOnce(dedupKey, 7 * 24 * 60 * 60))) {
					log.warn(
						"server",
						`Duplicate CONTACT_EXPORT_READY for ${payload.exportId}, skipping`,
					);
					return;
				}
				const html = await render(
					React.createElement(ExportReadyEmail, {
						totalRows: payload.totalRows,
						fileName: payload.fileName,
						downloadUrl: payload.downloadUrl,
						expiresAt: payload.expiresAt,
						dashboardUrl: `${emailConfig.BASE_URL}/dashboard/contacts`,
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					from: formatFrom(appName, `exports@${requireReloopSenderDomain()}`),
					to: payload.to,
					subject: `Your contacts export is ready (${payload.totalRows.toLocaleString()} rows)`,
					html,
					text,
				});
			} catch (error) {
				await releaseClaim(dedupKey);
				log.error({
					...{ error, exportId: payload.exportId },
					message: "Failed to send export-ready email",
				});
			}
		},
		{ queue: "export-email-worker" },
	);
}
