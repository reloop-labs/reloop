import { formatBytes } from "@fe/console/lib/format";
import type { EmailDetailData, Insight } from "./types";

export function buildInsights(email: EmailDetailData | undefined): Insight[] {
	if (!email) return [];
	const list: Insight[] = [];

	const subLen = email.subject?.trim().length || 0;
	if (subLen > 0 && subLen <= 60) {
		list.push({
			title: "Optimal Subject Length",
			passed: true,
			status: `${subLen} chars`,
			description:
				"Subject line is concise and fits nicely on mobile and desktop email clients.",
		});
	} else if (subLen === 0) {
		list.push({
			title: "Subject Line Missing",
			passed: false,
			status: "Empty subject",
			description:
				"Emails without a subject line are frequently flagged as spam.",
		});
	} else {
		list.push({
			title: "Long Subject Line",
			passed: false,
			status: `${subLen} chars (>60)`,
			description:
				"Long subjects get truncated on mobile clients. Consider shortening under 60 characters.",
		});
	}

	const sizeBytes = email.size || (email.htmlBody?.length ?? 0);
	if (sizeBytes < 102 * 1024) {
		list.push({
			title: "Under Gmail 102 KB Clipping Limit",
			passed: true,
			status: formatBytes(sizeBytes),
			description: "Message is safely below Gmail's 102 KB clipping threshold.",
		});
	} else {
		list.push({
			title: "Exceeds Gmail 102 KB Limit",
			passed: false,
			status: formatBytes(sizeBytes),
			description:
				"Gmail clips messages larger than 102 KB, hiding content and disabling open tracking pixels.",
		});
	}

	if (email.textBody && email.textBody.trim().length > 0) {
		list.push({
			title: "Plain Text Alternative Included",
			passed: true,
			status: "Included",
			description:
				"A plain text alternative helps accessibility and improves inbox placement.",
		});
	} else {
		list.push({
			title: "Plain Text Alternative Missing",
			passed: false,
			status: "Missing",
			description:
				"Including a text/plain version reduces spam scores on major ESPs.",
		});
	}

	const isNoReply = /no[-_]?reply|dont[-_]?reply/i.test(email.fromEmail || "");
	if (!isNoReply) {
		list.push({
			title: "Reply-Friendly Sender",
			passed: true,
			status: email.fromEmail,
			description:
				"Using a real sender address encourages positive recipient engagement.",
		});
	} else {
		list.push({
			title: "No-Reply Address Detected",
			passed: false,
			status: "no-reply",
			description:
				"No-reply addresses prevent replies and can reduce delivery reputation.",
		});
	}

	return list;
}
