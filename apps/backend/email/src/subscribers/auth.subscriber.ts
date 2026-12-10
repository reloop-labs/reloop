import { BusEvent } from "@reloop/bus";
import { appName } from "@reloop/email/brand";
import { emailConfig } from "@reloop/email/email.config";
import OtpEmail from "@reloop/email/emails/otp";
import SigninDetectedEmail from "@reloop/email/emails/signin-detected";
import WelcomeEmail from "@reloop/email/emails/welcome";
import { render, toPlainText } from "@reloop/email/render";
import { formatFrom } from "@reloop/email/utils/address";
import { claimOnce, claimOtp, releaseClaim } from "@reloop/email/utils/dedup";
import { sendEmail } from "@reloop/email/utils/email";
import { requireReloopSenderDomain } from "@reloop/email/utils/sender-domain";
import { subscribeWorker } from "@reloop/email/utils/worker";
import { log } from "evlog";
import React from "react";
import { UAParser } from "ua-parser-js";

export async function initAuthSubscribers() {
	// Welcome Email / User Created

	await subscribeWorker(
		BusEvent.USER_CREATED,
		async (payload) => {
			const dedupKey = `email:welcome:${payload.email}`;
			try {
				if (!(await claimOnce(dedupKey, 60))) {
					log.warn({ message: "Duplicate USER_CREATED, skipping" });
					return;
				}

				const html = await render(
					React.createElement(WelcomeEmail, {
						fullName: payload.name || "User",
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					from: formatFrom(
						appName,
						`onboarding@${requireReloopSenderDomain()}`,
					),
					to: payload.email,
					subject: `Welcome to ${appName}!`,
					html,
					text,
				});
			} catch (error) {
				await releaseClaim(dedupKey);
				log.error({
					error: error instanceof Error ? error.message : String(error),
					message: "Failed to send welcome email",
				});
			}
		},
		{ queue: "auth-email-worker" },
	);

	// OTP Email
	await subscribeWorker(
		BusEvent.OTP_REQUESTED,
		async (payload) => {
			// Dedup OTP by email and OTP value to avoid double sends for the same request
			const dedupKey = `email:otp:${payload.email}:${payload.type}`;
			try {
				if (!(await claimOtp(dedupKey, payload.otp, 60))) {
					log.warn({ message: "Duplicate OTP_REQUESTED, skipping" });
					return;
				}

				const html = await render(
					React.createElement(OtpEmail, {
						otp: payload.otp,
						email: payload.email,
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				const subject =
					payload.type === "forget-password"
						? "Your password reset code"
						: payload.type === "email-verification"
							? "Your email verification code"
							: `Your ${appName} verification code`;

				await sendEmail({
					from: formatFrom(appName, `auth@${requireReloopSenderDomain()}`),
					to: payload.email,
					subject,
					html,
					text,
				});
			} catch (error) {
				// Free the slot so the user's "resend code" can go through.
				await releaseClaim(dedupKey);
				log.error({
					error: error instanceof Error ? error.message : String(error),
					type: payload.type,
					message: "Failed to send OTP email",
				});
			}
		},
		{ queue: "auth-email-worker" },
	);

	// Signin Detected Email
	await subscribeWorker(
		BusEvent.SIGNIN_DETECTED,
		async (payload) => {
			// Dedup by email and a small window to avoid bursts from Better Auth hooks
			const dedupKey = `email:signin:${payload.email}`;
			try {
				if (!(await claimOnce(dedupKey, 60))) {
					log.warn({ message: "Duplicate SIGNIN_DETECTED, skipping" });
					return;
				}

				const parser = new UAParser(payload.browser);
				const ua = parser.getResult();

				const browserName = ua.browser.name || "Unknown Browser";
				const browserVersion = ua.browser.version || "";
				const osName = ua.os.name || "Unknown OS";
				const osVersion = ua.os.version || "";

				const formattedBrowser =
					`${browserName} ${browserVersion} on ${osName} ${osVersion}`.trim();
				const formattedDevice =
					ua.device.model || ua.os.name || "Unknown Device";

				const html = await render(
					React.createElement(SigninDetectedEmail, {
						fullName: payload.fullName,
						email: payload.email,
						location: payload.location,
						time: new Date().toLocaleString(),
						browser: formattedBrowser,
						device: formattedDevice,
						ipAddress: payload.ip,
						baseUrl: emailConfig.BASE_URL,
					}),
				);

				const text = toPlainText(html);

				await sendEmail({
					from: formatFrom(
						`${appName} Security`,
						`security@${requireReloopSenderDomain()}`,
					),
					to: payload.email,
					subject: "New sign-in detected on your account",
					html,
					text,
				});
			} catch (error) {
				await releaseClaim(dedupKey);
				log.error({
					error: error instanceof Error ? error.message : String(error),
					message: "Failed to send signin detected email",
				});
			}
		},
		{ queue: "auth-email-worker" },
	);
}
