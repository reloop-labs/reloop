import type { ErrorDiagnostic } from "./types";

export function classifyError(msg: string): ErrorDiagnostic {
	const m = msg.toLowerCase();
	if (m.startsWith("outcome_unknown:")) {
		return {
			category: "Delivery Status Unknown",
			summary:
				"KumoMTA may have accepted this email but never confirmed it; delivery events will settle it.",
		};
	}
	if (m.includes("failed to transmit email")) {
		return {
			category: "Not Sent",
			summary:
				"KumoMTA refused or could not take the inject, so the email was never sent.",
		};
	}
	if (
		m.includes("535") ||
		m.includes("authentication") ||
		m.includes("auth failed") ||
		m.includes("invalid credentials")
	) {
		return {
			category: "Authentication Failure",
			summary: "SMTP credentials were rejected by the mail server.",
		};
	}
	if (
		m.includes("dns") ||
		m.includes("no mx") ||
		m.includes("could not resolve") ||
		m.includes("domain not found")
	) {
		return {
			category: "DNS Resolution Error",
			summary: "Recipient domain has no valid MX records or is unreachable.",
		};
	}
	if (
		m.includes("550") ||
		m.includes("551") ||
		m.includes("bounce") ||
		m.includes("user unknown") ||
		m.includes("mailbox not found") ||
		m.includes("does not exist")
	) {
		return {
			category: "Mailbox Rejected",
			summary: "Receiving mail server rejected the recipient mailbox.",
		};
	}
	if (m.includes("spam") || m.includes("blocked") || m.includes("policy")) {
		return {
			category: "Spam / Policy Block",
			summary: "Delivery was rejected by a spam filter or server policy.",
		};
	}
	if (m.includes("rate limit") || m.includes("quota") || m.includes("421")) {
		return {
			category: "Rate Limit Exceeded",
			summary: "Sending rate limit exceeded on provider or remote host.",
		};
	}
	return {
		category: "Delivery Failure",
		summary: "Delivery could not be completed.",
	};
}
