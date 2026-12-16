import { BusEvent } from "./events";

export interface UserCreatedPayload {
	id: string;
	email: string;
	name?: string;
}

export interface UserUpdatedPayload {
	id: string;
	email?: string;
	name?: string;
}

export interface UserDeletedPayload {
	id: string;
}

export interface DomainVerifiedPayload {
	domainId: string;
	domain: string;
	organizationId: string;
}
export interface DomainCreatedPayload {
	domainId: string;
	domain: string;
	organizationId: string;
}
export interface DomainUpdatedPayload {
	domainId: string;
	domain: string;
	organizationId: string;
}
export interface DomainDeletedPayload {
	domainId: string;
	domain: string;
	organizationId: string;
}
export interface DomainUndeletedPayload {
	domainId: string;
	domain: string;
	organizationId: string;
}

export interface WebhookTriggeredPayload {
	event: string;
	payload: Record<string, any>;
	organizationId?: string;
	userId?: string;
}

/**
 * Asks workflow (the BullMQ owner) to queue a `webhook_delivery` row that the
 * publisher already inserted as `pending`. Publish with
 * `Nats-Msg-Id = deliveryId`. Workflow re-reads the row, so the payload can
 * only point at a delivery, never choose what is sent or where.
 */
export interface WebhookDeliveryEnqueuePayload {
	/** `whde_…` id of the pending delivery row. */
	deliveryId: string;
	/** Total attempts including the first; workflow clamps it to 1..7. */
	attempts: number;
}

export interface EmailSentPayload {
	organizationId: string;
	emailLogId: string;
	recipientCount: number;
	/** True when the send path already reserved monthly/daily credits. */
	creditsReserved?: boolean;
	/** Recipients paid from prepaid (pay-as-you-go) credits; never metered. */
	prepaidCharged?: number;
	timestamp: string;
}

export interface AbuseSuspectedPayload {
	organizationId: string;
	emailLogId?: string | null;
	fromEmail: string;
	subject: string;
	recipientCount: number;
	severity: "medium" | "high";
	reasons: string[];
	action: "blocked" | "allowed";
	timestamp: string;
	/** Where the message was submitted. */
	source?: "api" | "smtp" | "reputation";
	/** Unique http(s) URLs in the message (at most 50). */
	urls?: string[];
	/** Start of the message as plain text (at most 2000 characters). */
	bodyExcerpt?: string;
	/**
	 * A link on Spamhaus DBL / Google Safe Browsing, or a credential form
	 * dressed up as a brand. Escalates straight to an account restriction.
	 */
	strongEvidence?: boolean;
	/**
	 * Machine codes, e.g. `credential_form`, `link_text_mismatch`,
	 * `lookalike_link:<host>`, `lookalike_from`, `brand_spoof`,
	 * `dbl_link:<host>:<code>`, `safe_browsing:<host>:<threat>`.
	 */
	evidence?: string[];
}

export interface EmailScheduledPayload {
	organizationId: string;
	emailLogId: string;
	recipientCount: number;
	/** ISO timestamp when the message should be sent. */
	scheduledAt: string;
	timestamp: string;
}

export interface EmailOpenedPayload {
	organizationId: string;
	emailLogId: string;
	/** email_event row id for idempotent webhook fan-out */
	emailEventId: string;
	timestamp: string;
}

export interface EmailClickedPayload {
	organizationId: string;
	emailLogId: string;
	emailEventId: string;
	url: string;
	timestamp: string;
}

export interface EmailFailedPayload {
	organizationId: string;
	emailLogId: string;
	errorMessage: string;
	timestamp: string;
}

export interface ContactLifecyclePayload {
	organizationId: string;
	contactId: string;
	email: string;
	firstName?: string | null;
	lastName?: string | null;
	status: string;
}

export interface ContactGroupLifecyclePayload {
	organizationId: string;
	groupId: string;
	name: string;
}

export interface ContactExportReadyPayload {
	organizationId: string;
	/** Recipient of the download link (requesting user's email). */
	to: string;
	/** Backend export id, for dedup/logging. */
	exportId: string;
	/** Signed download URL, expires per token TTL. */
	downloadUrl: string;
	totalRows: number;
	fileName: string;
	/** ISO timestamp when the link + file expire. */
	expiresAt: string;
}

export interface OrganizationCreatedPayload {
	id: string;
	name: string;
	slug: string;
}

export interface LogCreatedPayload {
	event: string;
	level: "debug" | "info" | "warn" | "error" | "fatal";
	trace_id?: string;
	metadata?: Record<string, unknown>;
	requestDetails?: {
		endpoint?: string;
		method?: string;
		userAgent?: string;
		ipAddress?: string;
		statusCode?: number;
		requestBody?: Record<string, unknown> | null;
	};

	// Who performed the action
	actor_type?: "user" | "api_key" | "system";
	actor_id?: string; // user_id or api_key_id

	// Tenant context — sent by the publisher
	organization_id?: string;
	user_id?: string;

	// What was acted on
	resource_type?: string; // 'api_key' | 'domain' | 'email' | 'organization' | etc.
	resource_id?: string;

	// Context
	service?: string; // source microservice: 'api_key' | 'domain' | 'mail' | 'auth' | 'billing'
	action?: string; // verb: 'created' | 'updated' | 'deleted' | 'sent' | 'verified' | etc.
	ip_address?: string;
	user_agent?: string;
	environment?: "production" | "development" | "test";
	// NOTE: never add `cookie` here — session tokens must not be persisted in audit logs
}

export interface OrganizationJoinedPayload {
	organizationId: string;
	orgName: string;
	userId: string;
	userEmail: string;
	memberName: string;
	role: string;
	inviterName: string;
}

/**
 * Sending paused for abuse (phishing / scams). `message` is the text shown
 * to the customer; consumers re-read it from `organization` rather than
 * trusting the payload.
 */
export interface OrganizationRestrictedPayload {
	organizationId: string;
	message: string;
	source: "auto" | "admin";
	reasons: string[];
	timestamp: string;
}

/** A platform admin lifted an abuse restriction. */
export interface OrganizationUnrestrictedPayload {
	organizationId: string;
	source: "admin";
	timestamp: string;
}

export interface ApiKeyCreatedPayload {
	api_key_id: string;
	organizationId: string;
}

export interface ApiKeyDeletedPayload {
	api_key_id: string;
	organizationId: string;
}

export interface ApiKeyDisabledPayload {
	api_key_id: string;
	organizationId: string;
}

export interface ApiKeyEnabledPayload {
	api_key_id: string;
	organizationId: string;
}

export interface ApiKeyRotatedPayload {
	api_key_id: string;
	organizationId: string;
}

export interface ApiKeyUpdatedPayload {
	api_key_id: string;
	organizationId: string;
}

export interface InviteCreatedPayload {
	email: string;
	organizationName: string;
	inviteLink: string;
	inviterName: string;
	inviterEmail: string;
	isResend?: boolean;
}

export interface OtpRequestedPayload {
	email: string;
	otp: string;
	type:
		| "sign-in"
		| "email-verification"
		| "forget-password"
		| "change-email"
		| "two-factor";
}

export interface PaymentFailedPayload {
	email: string;
	amount: string;
	planName: string;
}

export interface QuotaWarningPayload {
	email: string;
	percentage: number;
	resourceType: string;
}

export interface SigninDetectedPayload {
	email: string;
	fullName: string;
	browser: string;
	os: string;
	ip: string;
	location: string;
}

export interface TrialEndingPayload {
	email: string;
	daysLeft: number;
}

export interface DnsConfigRequestedPayload {
	email: string;
	domain: string;
	records: Array<{
		type: string;
		name: string;
		value: string;
		priority?: number;
		ttl?: string;
		/** Logical record kind: SPF | DKIM | DMARC | MX | CNAME */
		recordTypeName?: string;
		/** Why the record exists: sending | receiving | tracking */
		purpose?: "sending" | "receiving" | "tracking";
	}>;
}

export interface DomainDnsReverificationRequestedPayload {
	domainId: string;
	organizationId: string;
	domain: string;
	/** ISO timestamp of when the check that triggered this event ran */
	triggeredAt: string;
}

export interface UsageUpdatedPayload {
	organizationId: string;
	creditsUsed: number;
	creditsRemaining: number;
	monthlyCredits: number;
	periodStart: string; // ISO
	periodEnd: string; // ISO
	emailsSentToday: number;
}

export interface QuotaExceededPayload {
	organizationId: string;
	creditsUsed: number;
	monthlyCredits: number;
}

export interface KumomtaLogRecordPayload {
	type:
		| "Reception"
		| "Delivery"
		| "Bounce"
		| "TransientFailure"
		| "Expiration"
		| "OOB"
		| "Feedback"
		| "AdminBounce";
	id: string;
	sender: string;
	recipient: string;
	queue: string;
	site: string;
	size: number;
	bounce_classification?: string;
	response: {
		code: number;
		enhanced_code?: {
			class: number;
			subject: number;
			detail: number;
		} | null;
		content: string;
		command?: string | null;
	};
	headers: {
		Subject?: string;
		"X-Org-ID"?: string;
		"X-Domain-ID"?: string;
		"X-Email-Log-ID"?: string;
	};
	meta?: {
		"X-Email-Log-ID"?: string;
		[key: string]: unknown;
	};
	timestamp?: string | number;
}

export interface ContactAutoCreatedPayload {
	/** Internal contact ID (con_...) */
	contactId: string;
	/** Recipient email address */
	email: string;
	organizationId: string;
	/** emailLog ID that triggered creation */
	emailLogId: string;
	/** Whether this was a brand-new insert or a soft-delete restore */
	created: boolean;
}

export interface ContactDeliverabilityUpdatedPayload {
	contactId: string;
	email: string;
	organizationId: string;
	emailLogId: string;
	/** The deliverability verdict applied to the contact */
	deliverability: "delivered" | "bounced" | "spam";
	/** Whether the contact was also suppressed (blocked) as a result */
	suppressed: boolean;
}

export interface SendTestEmailPayload {
	to: string;
	from: string;
	subject: string;
	html: string;
}

export interface KumomtaInboundReceivedPayload {
	rawMessage: string;
}

export interface InboundEmailReceivedPayload {
	inboundEmailId: string;
	mailboxId: string;
	organizationId: string;
	messageId?: string;
	fromEmail: string;
	fromName?: string;
	toEmails: string[];
	ccEmails?: string[];
	subject: string;
	threadId?: string;
	hasAttachments?: boolean;
	isSpam?: boolean;
}

export interface MailboxCreatedPayload {
	mailboxId: string;
	organizationId: string;
	email: string;
}

export interface MailboxDeletedPayload {
	mailboxId: string;
	organizationId: string;
	email: string;
}

export interface StartupApplicationApprovedPayload {
	applicationId: string;
	email: string;
	fullName: string;
	company: string;
}

export interface DedicatedIpOwnerNotifiedPayload {
	assignmentId: string;
	organizationId: string;
	organizationName: string;
	ownerEmail: string;
	ownerName: string | null;
	address: string;
	hostname: string;
	/** Null when the IP was assigned without a warmup. */
	warmup: {
		day: number;
		totalDays: number;
		/** "shared": over-cap volume uses the shared pool; "defer": it waits. */
		overflow: "shared" | "defer";
	} | null;
}

/**
 * Bounce / complaint rate is climbing (level 1–3) or sending was paused
 * (level 4). Emailed to the org's owners and admins.
 */
export interface ReputationNoticePayload {
	noticeId: string;
	organizationId: string;
	/** The sending domain being warned / paused; reputation is per domain. */
	domainId: string;
	domain: string;
	level: 1 | 2 | 3 | 4;
	reason: "bounce_rate" | "complaint_rate" | "duplicate_burst";
	window: "24h";
	sent: number;
	bounced: number;
	complaint: number;
	bounceRate: number;
	complaintRate: number;
	bounceBlockRate: number;
	complaintBlockRate: number;
	/** Level 4 only: when the pause lifts. */
	pausedUntil: string | null;
}

export interface EventPayloads {
	[BusEvent.USER_CREATED]: UserCreatedPayload;
	[BusEvent.USER_UPDATED]: UserUpdatedPayload;
	[BusEvent.USER_DELETED]: UserDeletedPayload;
	[BusEvent.DOMAIN_VERIFIED]: DomainVerifiedPayload;
	[BusEvent.DOMAIN_CREATED]: DomainCreatedPayload;
	[BusEvent.DOMAIN_UPDATED]: DomainUpdatedPayload;
	[BusEvent.DOMAIN_DELETED]: DomainDeletedPayload;
	[BusEvent.DOMAIN_UNDELETED]: DomainUndeletedPayload;
	[BusEvent.DOMAIN_DNS_REVERIFICATION_REQUESTED]: DomainDnsReverificationRequestedPayload;
	[BusEvent.WEBHOOK_TRIGGERED]: WebhookTriggeredPayload;
	[BusEvent.WEBHOOK_DELIVERY_ENQUEUE]: WebhookDeliveryEnqueuePayload;
	[BusEvent.EMAIL_SENT]: EmailSentPayload;
	[BusEvent.ABUSE_SUSPECTED]: AbuseSuspectedPayload;
	[BusEvent.EMAIL_SCHEDULED]: EmailScheduledPayload;
	[BusEvent.EMAIL_OPENED]: EmailOpenedPayload;
	[BusEvent.EMAIL_CLICKED]: EmailClickedPayload;
	[BusEvent.EMAIL_FAILED]: EmailFailedPayload;
	[BusEvent.SEND_TEST_EMAIL]: SendTestEmailPayload;
	[BusEvent.ORGANIZATION_CREATED]: OrganizationCreatedPayload;
	[BusEvent.ORGANIZATION_JOINED]: OrganizationJoinedPayload;
	[BusEvent.ORGANIZATION_RESTRICTED]: OrganizationRestrictedPayload;
	[BusEvent.ORGANIZATION_UNRESTRICTED]: OrganizationUnrestrictedPayload;
	[BusEvent.LOG_CREATED]: LogCreatedPayload;
	[BusEvent.API_KEY_CREATED]: ApiKeyCreatedPayload;
	[BusEvent.API_KEY_DELETED]: ApiKeyDeletedPayload;
	[BusEvent.API_KEY_DISABLED]: ApiKeyDisabledPayload;
	[BusEvent.API_KEY_ENABLED]: ApiKeyEnabledPayload;
	[BusEvent.API_KEY_ROTATED]: ApiKeyRotatedPayload;
	[BusEvent.API_KEY_UPDATED]: ApiKeyUpdatedPayload;
	[BusEvent.INVITE_CREATED]: InviteCreatedPayload;
	[BusEvent.OTP_REQUESTED]: OtpRequestedPayload;
	[BusEvent.PAYMENT_FAILED]: PaymentFailedPayload;
	[BusEvent.QUOTA_WARNING]: QuotaWarningPayload;
	[BusEvent.SIGNIN_DETECTED]: SigninDetectedPayload;
	[BusEvent.TRIAL_ENDING]: TrialEndingPayload;
	[BusEvent.DNS_CONFIG_REQUESTED]: DnsConfigRequestedPayload;
	[BusEvent.DOMAIN_DNS_REVERIFICATION_REQUESTED]: DomainDnsReverificationRequestedPayload;
	[BusEvent.USAGE_UPDATED]: UsageUpdatedPayload;
	[BusEvent.QUOTA_EXCEEDED]: QuotaExceededPayload;
	[BusEvent.KUMOMTA_EVENT]: KumomtaLogRecordPayload;
	[BusEvent.KUMOMTA_INBOUND_RECEIVED]: KumomtaInboundReceivedPayload;
	[BusEvent.CONTACT_CREATED]: ContactLifecyclePayload;
	[BusEvent.CONTACT_UPDATED]: ContactLifecyclePayload;
	[BusEvent.CONTACT_DELETED]: ContactLifecyclePayload;
	[BusEvent.CONTACT_SUBSCRIBED]: ContactLifecyclePayload;
	[BusEvent.CONTACT_UNSUBSCRIBED]: ContactLifecyclePayload;
	[BusEvent.CONTACT_BLOCKED]: ContactLifecyclePayload;
	[BusEvent.CONTACT_GROUP_CREATED]: ContactGroupLifecyclePayload;
	[BusEvent.CONTACT_GROUP_UPDATED]: ContactGroupLifecyclePayload;
	[BusEvent.CONTACT_GROUP_DELETED]: ContactGroupLifecyclePayload;
	[BusEvent.CONTACT_EXPORT_READY]: ContactExportReadyPayload;
	[BusEvent.CONTACT_AUTO_CREATED]: ContactAutoCreatedPayload;
	[BusEvent.CONTACT_DELIVERABILITY_UPDATED]: ContactDeliverabilityUpdatedPayload;
	[BusEvent.INBOUND_EMAIL_RECEIVED]: InboundEmailReceivedPayload;
	[BusEvent.MAILBOX_CREATED]: MailboxCreatedPayload;
	[BusEvent.MAILBOX_DELETED]: MailboxDeletedPayload;
	[BusEvent.STARTUP_APPLICATION_APPROVED]: StartupApplicationApprovedPayload;
	[BusEvent.DEDICATED_IP_OWNER_NOTIFIED]: DedicatedIpOwnerNotifiedPayload;
	[BusEvent.REPUTATION_NOTICE]: ReputationNoticePayload;
}
