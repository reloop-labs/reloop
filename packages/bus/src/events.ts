export enum BusEvent {
	// User Events
	USER_CREATED = "user.created",
	USER_UPDATED = "user.updated",
	USER_DELETED = "user.deleted",

	// Domain Events
	DOMAIN_VERIFIED = "domain.verified",
	DOMAIN_CREATED = "domain.created",
	DOMAIN_UPDATED = "domain.updated",
	DOMAIN_DELETED = "domain.deleted",
	DOMAIN_UNDELETED = "domain.undelete",
	DOMAIN_DNS_REVERIFICATION_REQUESTED = "domain.dns_reverification.requested",

	// Webhook Events
	WEBHOOK_TRIGGERED = "webhook.triggered",
	/** Queue an already-inserted `webhook_delivery` row for its first attempt. */
	WEBHOOK_DELIVERY_ENQUEUE = "webhook.delivery.enqueue",

	// Email Events
	EMAIL_SENT = "email.sent",
	ABUSE_SUSPECTED = "abuse.suspected",
	EMAIL_SCHEDULED = "email.scheduled",
	EMAIL_OPENED = "email.opened",
	EMAIL_CLICKED = "email.clicked",
	EMAIL_FAILED = "email.failed",
	SEND_TEST_EMAIL = "email.send_test",
	INVITE_CREATED = "invite.created",
	OTP_REQUESTED = "otp.requested",
	PAYMENT_FAILED = "payment.failed",
	QUOTA_WARNING = "quota.warning",
	SIGNIN_DETECTED = "signin.detected",
	TRIAL_ENDING = "trial.ending",
	DNS_CONFIG_REQUESTED = "dns_config.requested",

	// Organization Events
	ORGANIZATION_CREATED = "organization.created",
	ORGANIZATION_JOINED = "organization.joined",
	/** Sending paused for abuse (phishing / scams), automatically or by an admin. */
	ORGANIZATION_RESTRICTED = "organization.restricted",
	/** A platform admin lifted an abuse restriction. */
	ORGANIZATION_UNRESTRICTED = "organization.unrestricted",

	// Log Events
	LOG_CREATED = "log.created",

	// Billing / Usage Events
	USAGE_UPDATED = "usage.updated",
	QUOTA_EXCEEDED = "quota.exceeded",

	// API Key Events
	API_KEY_CREATED = "api_key.created",
	API_KEY_DELETED = "api_key.deleted",
	API_KEY_DISABLED = "api_key.disabled",
	API_KEY_ENABLED = "api_key.enabled",
	API_KEY_ROTATED = "api_key.rotated",
	API_KEY_UPDATED = "api_key.updated",

	// KumoMTA Events
	KUMOMTA_EVENT = "kumomta.event",
	KUMOMTA_INBOUND_RECEIVED = "kumomta.inbound_received",

	// Contact lifecycle (manual CRUD + status)
	CONTACT_CREATED = "contact.created",
	CONTACT_UPDATED = "contact.updated",
	CONTACT_DELETED = "contact.deleted",
	CONTACT_SUBSCRIBED = "contact.subscribed",
	CONTACT_UNSUBSCRIBED = "contact.unsubscribed",
	CONTACT_BLOCKED = "contact.blocked",
	CONTACT_GROUP_CREATED = "contact.group.created",
	CONTACT_GROUP_UPDATED = "contact.group.updated",
	CONTACT_GROUP_DELETED = "contact.group.deleted",
	CONTACT_EXPORT_READY = "contact.export_ready",

	// Contact Auto-Capture Events
	CONTACT_AUTO_CREATED = "contact.auto_created",
	CONTACT_DELIVERABILITY_UPDATED = "contact.deliverability_updated",

	// Inbox Events
	INBOUND_EMAIL_RECEIVED = "inbox.inbound_received",
	MAILBOX_CREATED = "mailbox.created",
	MAILBOX_DELETED = "mailbox.deleted",

	// Startup Program Events
	STARTUP_APPLICATION_APPROVED = "startup.application.approved",

	// Sending IP Events
	DEDICATED_IP_OWNER_NOTIFIED = "sending_ip.dedicated.owner_notified",

	// Reputation Events
	REPUTATION_NOTICE = "reputation.notice",
}
