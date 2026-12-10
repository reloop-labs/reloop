import { BusEvent } from "@reloop/bus";
import { appName } from "@reloop/email/brand";
import { emailConfig } from "@reloop/email/email.config";
import InviteEmail from "@reloop/email/emails/invite";
import OrgJoinedEmail from "@reloop/email/emails/org-joined";
import { render, toPlainText } from "@reloop/email/render";
import { formatFrom } from "@reloop/email/utils/address";
import { claimOnce, releaseClaim } from "@reloop/email/utils/dedup";
import { sendEmail } from "@reloop/email/utils/email";
import { requireReloopSenderDomain } from "@reloop/email/utils/sender-domain";
import { subscribeWorker } from "@reloop/email/utils/worker";
import { log } from "evlog";
import React from "react";

export async function initOrgSubscribers() {
	// Invite Email
	await subscribeWorker(
		BusEvent.INVITE_CREATED,
		async (payload) => {
			const dedupKey = `email:invite:${payload.email}:${payload.organizationName}`;
			try {
				// An explicit resend bypasses dedup but still refreshes the window.
				const claimed = await claimOnce(dedupKey, 60);
				if (!claimed && !payload.isResend) {
					log.warn({ message: "Duplicate INVITE_CREATED, skipping" });
					return;
				}

				const html = await render(
					React.createElement(InviteEmail, {
						inviteeName: payload.email.split("@")[0], // Fallback to email prefix if name is missing
						inviterName: payload.inviterName,
						inviterEmail: payload.inviterEmail,
						teamName: payload.organizationName,
						inviteUrl: payload.inviteLink,
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					// inviterName is user-chosen: formatFrom strips CR/LF, quotes and
					// angle brackets so it cannot change the address or add headers.
					from: formatFrom(
						`${payload.inviterName} via ${appName}`,
						`invites@${requireReloopSenderDomain()}`,
					),
					to: payload.email,
					subject: `Join ${payload.organizationName} on ${appName}`,
					html,
					text,
				});
			} catch (error) {
				await releaseClaim(dedupKey);
				log.error({
					error: error instanceof Error ? error.message : String(error),
					message: "Failed to send invite email",
				});
			}
		},
		{ queue: "org-email-worker" },
	);

	// Organization Joined Email
	await subscribeWorker(
		BusEvent.ORGANIZATION_JOINED,
		async (payload) => {
			const dedupKey = `email:org_joined:${payload.userEmail}:${payload.orgName}`;
			try {
				if (!(await claimOnce(dedupKey, 60))) {
					log.warn({ message: "Duplicate ORGANIZATION_JOINED, skipping" });
					return;
				}

				const html = await render(
					React.createElement(OrgJoinedEmail, {
						memberName: payload.memberName,
						orgName: payload.orgName,
						role: payload.role,
						inviterName: payload.inviterName,
						dashboardUrl: `${emailConfig.BASE_URL}/dashboard`,
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					from: formatFrom(
						`${payload.orgName} via ${appName}`,
						`org@${requireReloopSenderDomain()}`,
					),
					to: payload.userEmail,
					subject: `You're now part of the ${payload.orgName} team!`,
					html,
					text,
				});
			} catch (error) {
				await releaseClaim(dedupKey);
				log.error({
					error: error instanceof Error ? error.message : String(error),
					message: "Failed to send org joined email",
				});
			}
		},
		{ queue: "org-email-worker" },
	);
}
