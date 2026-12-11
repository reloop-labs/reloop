import { blockedDetail } from "@reloop/db/ensure-sending-domain-verified";
import { createError } from "evlog";

export class MailError extends Error {
	constructor(
		public status: number,
		public message: string,
		public code?: string,
	) {
		super(message);
		this.name = "MailError";
	}
}

/**
 * Internal signal — never surfaces to clients. Thrown when a concurrent
 * same-key send won the insert race; the loser refunds its credit
 * reservation and returns the winner's response instead of re-sending.
 */
export class IdempotentReplayError extends Error {
	constructor(public emailLogId: string) {
		super("Idempotent replay");
		this.name = "IdempotentReplayError";
	}
}

const OUTCOME_UNKNOWN = "kumoOutcomeUnknown";

/**
 * Internal signal from the KumoMTA client: the inject request may have been
 * accepted (timeout, connection dropped mid-request, unreadable 2xx body or
 * partial acceptance). Distinct from a definite rejection, which is safe to
 * mark failed and retry.
 */
export class KumoOutcomeUnknownError extends Error {
	constructor(public reason: string) {
		super(`KumoMTA outcome unknown: ${reason}`);
		this.name = "KumoOutcomeUnknownError";
	}
}

/** True for KumoOutcomeUnknownError and the client-facing error built from it. */
export function isTransmissionOutcomeUnknown(error: unknown): boolean {
	return (
		error instanceof KumoOutcomeUnknownError ||
		(typeof error === "object" &&
			error !== null &&
			(error as Record<string, unknown>)[OUTCOME_UNKNOWN] === true)
	);
}

export class BadRequestError extends MailError {
	constructor(message: string) {
		super(400, message, "BAD_REQUEST");
		this.name = "BadRequestError";
	}
}

export class UnauthorizedError extends MailError {
	constructor(message = "Authentication required") {
		super(401, message, "UNAUTHORIZED");
		this.name = "UnauthorizedError";
	}
}

export class ForbiddenError extends MailError {
	constructor(message = "User is not a member of an organization") {
		super(403, message, "FORBIDDEN");
		this.name = "ForbiddenError";
	}
}

export class DomainNotFoundError extends MailError {
	constructor(domainName: string) {
		super(
			404,
			`Domain ${domainName} not found or not authorized`,
			"DOMAIN_NOT_FOUND",
		);
		this.name = "DomainNotFoundError";
	}
}

export class MailboxNotFoundError extends MailError {
	constructor(address: string) {
		super(
			404,
			`Mailbox ${address} not found or not authorized`,
			"MAILBOX_NOT_FOUND",
		);
		this.name = "MailboxNotFoundError";
	}
}

export class DNSHealthError extends MailError {
	constructor(domainName: string, missingRecords: string[]) {
		super(
			400,
			`Domain ${domainName} has invalid DNS records: ${missingRecords.join(", ")}`,
			"DNS_HEALTH_ERROR",
		);
		this.name = "DNSHealthError";
	}
}

export const AuthErrors = {
	unauthorized: (why: string, fix?: string) =>
		createError({
			status: 401,
			message: "Unauthorized",
			why,
			fix: fix ?? "Please provide valid credentials",
		}),
	authenticationFailed: (why: string, fix?: string) =>
		createError({
			status: 401,
			message: "Authentication failed",
			why,
			fix: fix ?? "Check your credentials and try again",
		}),
};

export const MailErrors = {
	domainNotFound: (domainName: string) =>
		createError({
			status: 404,
			message: "Domain not found",
			why: `The domain ${domainName} was not found or is not authorized for your organization`,
			fix: "Ensure the domain is registered and verified in your dashboard",
		}),
	dnsHealthError: (domainName: string, reason: string) => {
		const detail = `Email was not sent. ${domainName} failed DNS verification. ${reason}. The domain status is now failed.`;
		return createError({
			status: 400,
			message: detail,
			why: detail,
			fix: "Update the DNS records at your provider, verify the domain in the dashboard, then send again.",
		});
	},
	dnsLookupFailed: (domainName: string) => {
		const detail = `Email was not sent. DNS for ${domainName} could not be checked just now, so the message was not accepted.`;
		return createError({
			status: 503,
			message: detail,
			why: detail,
			fix: "Retry in a moment. If this keeps happening, confirm the domain's DNS records are still published.",
		});
	},
	sendingDisabled: (domainName: string) => {
		const detail = `Email was not sent. Sending is turned off for ${domainName}.`;
		return createError({
			status: 400,
			message: detail,
			why: detail,
			fix: "Enable sending on this domain in the dashboard, publish the SPF, DKIM, and DMARC records, then try again.",
		});
	},
	domainSuspended: (domainName: string) => {
		const detail = `Email was not sent. ${domainName} is suspended.`;
		return createError({
			status: 400,
			message: detail,
			why: detail,
			fix: "Contact support if this domain should be allowed to send.",
		});
	},
	domainBlocked: (domainName: string, message: string | null) => {
		const detail = blockedDetail(domainName, message);
		return createError({
			status: 403,
			message: detail,
			why: detail,
			fix: "Contact support to review the block on this domain.",
		});
	},
	invalidFromAddress: (from: string) =>
		createError({
			status: 400,
			message: "Invalid sender address",
			why: `The address '${from}' is not a valid email format`,
			fix: "Provide a valid email address in the 'from' field (e.g., user@example.com)",
		}),
	apiKeyAddressNotAllowed: (address: string) =>
		createError({
			status: 403,
			message: "API key is not allowed to send from this address",
			why: `This API key is restricted to specific domains or addresses, and ${address} is not one of them`,
			fix: "Send from an address the key allows, or use a key with access to this domain or address",
		}),
	/**
	 * An internal caller (campaigns, template test-send, ...) named an API key
	 * via x-reloop-api-key-id that does not belong to the request's
	 * organization or can no longer be used. Fail closed: never fall back to
	 * an unscoped system send.
	 */
	delegatedApiKeyInvalid: () =>
		createError({
			status: 403,
			message: "API key is not allowed to send for this organization",
			why: "The API key this send was made on behalf of does not belong to the organization, or it was disabled, deleted or has expired",
			fix: "Use an active API key from this organization",
		}),
	/** `from` must name exactly one mailbox (RFC 5322 section 3.6.2). */
	multipleFromAddresses: (from: string) =>
		createError({
			status: 400,
			message: "Invalid sender address",
			why: `The 'from' field must contain exactly one address, but '${from}' contains a list, a group or an address in the display name`,
			fix: "Send from a single address, e.g. 'Your Name <you@example.com>'",
		}),
	templateSlugNotFound: (slug: string) =>
		createError({
			status: 404,
			message: "Template not found",
			why: `No template with slug "${slug}" exists in your organization`,
			fix: "Verify the template slug; it is shown under the template name in the dashboard",
		}),
	templateRefRequired: () =>
		createError({
			status: 400,
			message: "Template id or slug is required",
			why: "The 'template' object has neither 'id' nor 'slug'",
			fix: "Pass template.id or template.slug",
		}),
	templateNotFound: (templateId: string) =>
		createError({
			status: 404,
			message: "Template not found",
			why: `The template with ID ${templateId} was not found or is not authorized for your organization`,
			fix: "Verify the template ID and ensure it exists and is not deleted",
		}),
	kumoMtaError: (status: number, body: string) => {
		// Preserve 413 so callers can tell "too large" apart from MTA outages.
		// KumoMTA's default `request_body_limit` (2 MB) returns exactly:
		// "Failed to buffer the request body: length limit exceeded".
		if (status === 413) {
			return createError({
				status: 413,
				message: "Email too large",
				why: `KumoMTA rejected the request as too large (413): ${body}`,
				fix: "Reduce attachment size or HTML body, or upgrade your plan for a larger attachment limit, then send again",
			});
		}
		return createError({
			status: 500,
			message: "Failed to transmit email",
			why: `KumoMTA server rejected the request with status ${status}: ${body}`,
			fix: "Check the mail service logs and ensure KumoMTA is healthy",
		});
	},
	/**
	 * KumoMTA may already hold the message (timeout or dropped connection
	 * after the request was sent, or only some recipients accepted). The send
	 * is kept as `pending` with its idempotency key, and credits are kept, so
	 * a retry with the same Idempotency-Key replays instead of sending twice.
	 * Callers must not retry automatically without an idempotency key.
	 * `kumoOutcomeUnknown` lets the pipeline tell this apart from a definite
	 * rejection; see isTransmissionOutcomeUnknown.
	 */
	transmissionOutcomeUnknown: (emailLogId: string) =>
		Object.assign(
			createError({
				status: 502,
				message: "Email send status unknown",
				why: `The mail server did not confirm whether email ${emailLogId} was accepted. It may already be on its way, so it was not marked as failed`,
				fix: "Do not resend it right away. Check the email's status in the logs; retrying with the same Idempotency-Key is always safe and returns this send",
			}),
			{ [OUTCOME_UNKNOWN]: true },
		),
	attachmentTooLarge: ({
		filename,
		actualBytes,
		limitBytes,
		planId,
	}: {
		filename: string;
		actualBytes: number;
		limitBytes: number;
		planId: string;
	}) => {
		const actualMb = (actualBytes / (1024 * 1024)).toFixed(2);
		const limitMb = (limitBytes / (1024 * 1024)).toFixed(2);
		return createError({
			status: 413,
			message: "Attachment too large",
			why: `Attachment '${filename}' is ${actualMb} MB, but your '${planId}' plan allows ${limitMb} MB (per file and total per email)`,
			fix: "Remove or compress the attachment, or upgrade your plan for a larger attachment limit",
		});
	},
	payloadTooLarge: ({
		actualBytes,
		limitBytes,
	}: {
		actualBytes: number;
		limitBytes: number;
	}) =>
		createError({
			status: 413,
			message: "Email too large",
			why: `The composed email payload is ${(actualBytes / (1024 * 1024)).toFixed(2)} MB, over the ${(limitBytes / (1024 * 1024)).toFixed(0)} MB inject limit`,
			fix: "Reduce attachment size or HTML body, or upgrade your plan, then send again",
		}),
	databaseError: (message: string) =>
		createError({
			status: 500,
			message: "Database operation failed",
			why: message,
			fix: "Please try again later or contact support if the issue persists",
		}),
	emailNotFound: (emailId: string) =>
		createError({
			status: 404,
			message: "Email not found",
			why: `The email with ID ${emailId} was not found or is not authorized for your organization`,
			fix: "Verify the email ID and ensure it belongs to your organization",
		}),
	attachmentNotFound: (attachmentId: string) =>
		createError({
			status: 404,
			message: "Attachment not found",
			why: `The attachment with ID ${attachmentId} was not found`,
			fix: "Verify the attachment ID and ensure it exists for the given email",
		}),
	attachmentLoadFailed: (path: string, reason: string) =>
		createError({
			status: 400,
			message: "Attachment could not be loaded",
			why: `Could not read attachment '${path}': ${reason}`,
			fix: "Re-upload the file and send again. Attachments are loaded from the upload service, not from the mail server disk.",
		}),
	invalidTrackingUrl: (url: string) =>
		createError({
			status: 400,
			message: "Invalid tracking URL",
			why: `The provided URL '${url}' is not valid or missing`,
			fix: "Ensure the tracking link includes a valid destination URL",
		}),
	invalidTrackingSignature: () =>
		createError({
			status: 403,
			message: "Invalid tracking signature",
			why: "The tracking link has been tampered with or is invalid",
			fix: "Ensure the tracking link has not been modified or corrupted",
		}),
	missingEmailBody: () =>
		createError({
			status: 400,
			message: "Missing email body",
			why: "Neither 'html' nor 'text' body was provided, and the referenced template has no rendered content",
			fix: "Provide at least one of 'html' or 'text' in the request body, or ensure the template has rendered HTML",
		}),
	quotaExceeded: ({
		remaining,
		required,
		monthlyCredits,
	}: {
		remaining: number;
		required: number;
		monthlyCredits: number;
	}) =>
		createError({
			status: 402,
			message: "Email quota exceeded",
			why: `This send needs ${required} credit${required === 1 ? "" : "s"}, but only ${remaining} remain of ${monthlyCredits} this period`,
			fix: "Upgrade your plan, wait for the monthly reset, or reduce recipients for this send",
		}),
	paymentOverdue: () =>
		createError({
			status: 402,
			message: "Payment overdue",
			why: "Your subscription payment failed and the grace period has ended, so sending is paused",
			fix: "Update your payment method in Billing; sending resumes as soon as the payment succeeds",
		}),
	dailyQuotaExceeded: ({
		used,
		limit,
		required,
	}: {
		used: number;
		limit: number;
		required: number;
	}) =>
		createError({
			status: 402,
			message: "Daily email limit reached",
			why: `This send needs ${required} email${required === 1 ? "" : "s"}, but you have already sent ${used} of ${limit} today`,
			fix: "Wait until the daily limit resets, or upgrade your plan to remove the daily cap",
		}),
	abuseBlocked: (reasons: string[]) =>
		createError({
			status: 403,
			message: "Message rejected",
			why: `This send matches outbound spam/abuse patterns (${reasons.join(", ")}) and was not accepted`,
			fix: "Remove phishing or spam content and carrier SMS/MMS gateway recipients, then contact support if this is legitimate mail",
		}),
	organizationSuspended: (status: "suspended" | "deleted") =>
		createError({
			status: 403,
			message: "Organization suspended",
			why: `This organization is ${status} and cannot send email`,
			fix: "Contact support to review the suspension",
		}),
	domainAgeDailyCapExceeded: ({
		domainName,
		ageDays,
		cap,
		sentToday,
		required,
	}: {
		domainName: string;
		ageDays: number;
		cap: number;
		sentToday: number;
		required: number;
	}) =>
		createError({
			status: 429,
			message: "New domain daily limit reached",
			why: `Domain ${domainName} is ${ageDays} day(s) old and limited to ${cap} emails/day for the first 30 days. Already sent ${sentToday} today, this send needs ${required} more`,
			fix: "Send to highly engaged/verified contacts only for new domains, warm up gradually, or try again tomorrow. Limits automatically increase as the domain ages (20 → 50 → 100 → 250 → 500 → dynamic after 30 days) for all plans",
		}),
	undeliverableRecipientDomain: (recipient: string, domainName: string) => {
		const detail = `Email was not sent. Recipient "${recipient}" uses "${domainName}", which never accepts mail (reserved for documentation/testing) and delivery would always fail.`;
		return createError({
			status: 400,
			message: `Recipient domain "${domainName}" is not deliverable`,
			why: detail,
			fix: "Send to a real mailbox domain instead. Replace example.com / example.org / example.net and .test / .invalid / .example / .localhost recipients",
		});
	},
};

export const RateLimitErrors = {
	rateLimitExceeded: (layer: string, retryAfter: number) =>
		createError({
			status: 429,
			message: "Too Many Requests",
			why: `Rate limit exceeded on the ${layer} layer. You have sent too many requests in the current time window.`,
			fix: `Please wait ${retryAfter} seconds before retrying, or contact support to increase your limits.`,
		}),
};
