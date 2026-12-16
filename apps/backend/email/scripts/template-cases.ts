/**
 * Fixed props for the golden tests of the Rust renderer (`src/`).
 *
 * `build-templates.ts` renders every case with react-email and writes the
 * HTML next to the props under `tests/golden/`; the Rust test renders
 * the same props through MiniJinja and must produce the same bytes. Add a case
 * whenever a template gains a branch. Props use the TSX names (camelCase), which
 * are also the serde names of the Rust context structs.
 */

export interface TemplateCase {
	/** File-safe case name. */
	name: string;
	/** Raw `APP_NAME` value (default: unset, i.e. "Reloop"). */
	appName?: string;
	props: Record<string, unknown>;
}

const BASE = "https://reloop.sh";
/** Hostile user-controlled text: every character React escapes, plus `/`. */
const XSS = `<script>alert("x")</script> & 'o'/`;

const dkim = {
	recordType: "TXT",
	recordTypeName: "DKIM",
	name: "reloop._domainkey",
	value: "v=DKIM1; k=rsa; p=MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A",
	ttl: "Auto",
	priority: null,
};
const spf = {
	recordType: "TXT",
	recordTypeName: "SPF",
	name: "@",
	value: "v=spf1 include:reloop.sh -all",
	ttl: "Auto",
	priority: null,
};
const dmarc = {
	recordType: "TXT",
	recordTypeName: "DMARC",
	name: "_dmarc",
	value: "v=DMARC1; p=reject;",
	ttl: "Auto",
	priority: null,
};
const mx = {
	recordType: "MX",
	recordTypeName: "MX",
	name: "@",
	value: "inbound.reloop.sh",
	ttl: "3600",
	priority: 10,
};
const cname = {
	recordType: "CNAME",
	recordTypeName: "CNAME",
	name: "tracking",
	value: "track.reloop.sh",
	ttl: "Auto",
	priority: null,
};

const reputationBase = {
	fullName: "Dana Scully",
	organizationName: "Acme",
	domain: "mail.acme.com",
	sent: 1240,
	bounced: 48,
	complaint: 3,
	bounceRate: 0.0387,
	complaintRate: 0.0024,
	bounceBlockRate: 0.05,
	complaintBlockRate: 0.003,
	pausedUntil: null,
	dashboardUrl: `${BASE}/dashboard/emails?status=bounced`,
	baseUrl: BASE,
};

export const templateCases: Record<string, TemplateCase[]> = {
	"api-key-created": [
		{
			name: "basic",
			props: {
				fullName: "Dana Scully",
				keyName: "Production Key",
				keyPrefix: "rl_live_abc1",
				createdAt: "12/11/2026, 3:27:00 PM",
				ipAddress: "Unknown",
				location: "Unknown",
				manageKeysUrl: `${BASE}/dashboard/api-keys`,
				baseUrl: BASE,
			},
		},
		{
			name: "hostile",
			appName: "Acme Mail",
			props: {
				fullName: XSS,
				keyName: XSS,
				keyPrefix: "rl_<b>",
				createdAt: XSS,
				ipAddress: XSS,
				location: XSS,
				manageKeysUrl: `${BASE}/dashboard/api-keys?a=1&b="2"`,
				baseUrl: BASE,
			},
		},
	],
	"dedicated-ip-assigned": [
		{
			name: "warmup-shared",
			props: {
				fullName: "Dana Scully",
				organizationName: "Acme",
				address: "203.0.113.10",
				hostname: "smtp1.reloop.sh",
				warmup: { day: 3, totalDays: 42, overflow: "shared" },
				dashboardUrl: `${BASE}/dashboard/settings/dedicated-ip`,
				baseUrl: BASE,
			},
		},
		{
			name: "warmup-defer-day0",
			props: {
				fullName: null,
				organizationName: XSS,
				address: "203.0.113.10",
				hostname: XSS,
				warmup: { day: 0, totalDays: 30, overflow: "defer" },
				dashboardUrl: `${BASE}/dashboard/settings/dedicated-ip`,
				baseUrl: BASE,
			},
		},
		{
			name: "no-warmup",
			appName: "Acme Mail",
			props: {
				fullName: "",
				organizationName: "Acme",
				address: "2001:db8::1",
				hostname: "smtp1.reloop.sh",
				warmup: null,
				dashboardUrl: `${BASE}/dashboard/settings/dedicated-ip`,
				baseUrl: BASE,
			},
		},
	],
	"dns-config": [
		{
			name: "all-groups",
			props: {
				fullName: "User",
				domain: "mail.acme.com",
				dkimRecords: [dkim],
				sendingRecords: [spf],
				dmarcRecords: [dmarc],
				receivingRecords: [
					mx,
					{ ...mx, value: "inbound2.reloop.sh", priority: 20 },
				],
				trackingRecords: [cname],
				dashboardUrl: `${BASE}/dashboard/domain`,
				baseUrl: BASE,
			},
		},
		{
			name: "some-groups",
			appName: "Acme Mail",
			props: {
				fullName: "Fox Mulder",
				domain: XSS,
				dkimRecords: [
					dkim,
					{ ...dkim, recordTypeName: "", name: XSS, value: XSS },
				],
				sendingRecords: [],
				dmarcRecords: [],
				receivingRecords: [{ ...mx, recordType: "mx", priority: 0 }],
				trackingRecords: [{ ...cname, recordTypeName: "Tracking" }],
				dashboardUrl: `${BASE}/dashboard/domain?x=1&y=2`,
				baseUrl: BASE,
			},
		},
		{
			name: "empty",
			props: {
				fullName: "",
				domain: "empty.example",
				dkimRecords: [],
				sendingRecords: [],
				dmarcRecords: [],
				receivingRecords: [],
				trackingRecords: [],
				dashboardUrl: `${BASE}/dashboard/domain`,
				baseUrl: BASE,
			},
		},
	],
	"domain-verified": [
		{
			name: "sending-only",
			props: {
				fullName: "Dana Scully",
				domain: "mail.acme.com",
				dashboardUrl: `${BASE}/dashboard/domain`,
				baseUrl: BASE,
				isSendingEmailEnabled: true,
				isReceivingEmailEnabled: false,
				isTrackingEnabled: false,
			},
		},
		{
			name: "all-features",
			appName: "Acme Mail",
			props: {
				fullName: XSS,
				domain: XSS,
				dashboardUrl: `${BASE}/dashboard/domain`,
				baseUrl: BASE,
				isSendingEmailEnabled: true,
				isReceivingEmailEnabled: true,
				isTrackingEnabled: true,
			},
		},
		{
			name: "receive-only",
			props: {
				fullName: "",
				domain: "in.acme.com",
				dashboardUrl: `${BASE}/dashboard/domain`,
				baseUrl: BASE,
				isSendingEmailEnabled: false,
				isReceivingEmailEnabled: true,
				isTrackingEnabled: false,
			},
		},
		{
			name: "nothing-enabled",
			props: {
				fullName: "User",
				domain: "bare.acme.com",
				dashboardUrl: `${BASE}/dashboard/domain`,
				baseUrl: BASE,
				isSendingEmailEnabled: false,
				isReceivingEmailEnabled: false,
				isTrackingEnabled: false,
			},
		},
	],
	"export-ready": [
		{
			name: "with-expiry",
			props: {
				totalRows: 1234567,
				fileName: "contacts-2026-12-11.csv",
				downloadUrl: `${BASE}/dashboard/contacts/exports/exp_1?download=1&x=2`,
				expiresAt: "2026-12-18T23:30:00.000Z",
				dashboardUrl: `${BASE}/dashboard/contacts`,
				baseUrl: BASE,
			},
		},
		{
			name: "no-expiry",
			appName: "Acme Mail",
			props: {
				totalRows: 0,
				fileName: XSS,
				downloadUrl: `${BASE}/dashboard/contacts`,
				expiresAt: "",
				dashboardUrl: `${BASE}/dashboard/contacts`,
				baseUrl: BASE,
			},
		},
	],
	invite: [
		{
			name: "basic",
			props: {
				inviteeName: "dana",
				inviterName: "Pranav Patel",
				inviterEmail: "pranav@reloop.sh",
				teamName: "Contoso",
				inviteUrl: `${BASE}/dashboard/signup?inviteId=abc123&x=1`,
				baseUrl: BASE,
			},
		},
		{
			name: "hostile-no-invitee",
			appName: "Acme Mail",
			props: {
				inviteeName: "",
				inviterName: XSS,
				inviterEmail: XSS,
				teamName: XSS,
				inviteUrl: `${BASE}/dashboard/signup?inviteId="><script>`,
				baseUrl: BASE,
			},
		},
	],
	"org-joined": [
		{
			name: "basic",
			props: {
				memberName: "Alex Krycek",
				orgName: "Contoso",
				role: "admin",
				inviterName: "Dana",
				dashboardUrl: `${BASE}/dashboard`,
				baseUrl: BASE,
			},
		},
		{
			name: "hostile",
			appName: "Acme Mail",
			props: {
				memberName: "",
				orgName: XSS,
				role: XSS,
				inviterName: XSS,
				dashboardUrl: `${BASE}/dashboard`,
				baseUrl: BASE,
			},
		},
	],
	otp: [
		{
			name: "basic",
			props: { otp: "012345", email: "dana@acme.com", baseUrl: BASE },
		},
		{
			name: "encoded-email",
			appName: "Acme Mail",
			props: {
				otp: "999999",
				email: `o'brien+test/é&"<x>"@exämple.com`,
				baseUrl: BASE,
			},
		},
	],
	"payment-failed": [
		{
			name: "basic",
			props: {
				fullName: "Dana Scully",
				planName: "Pro",
				amount: "$29.00",
				failureReason: "Your card was declined.",
				nextRetryDate: "May 13, 2026",
				updateBillingUrl: `${BASE}/dashboard/settings/billing`,
				baseUrl: BASE,
			},
		},
		{
			name: "hostile",
			appName: "Acme Mail",
			props: {
				fullName: XSS,
				planName: XSS,
				amount: XSS,
				failureReason: XSS,
				nextRetryDate: XSS,
				updateBillingUrl: `${BASE}/dashboard/settings/billing`,
				baseUrl: BASE,
			},
		},
	],
	"quota-warning": [
		{
			name: "warning",
			props: {
				fullName: "User",
				percentUsed: 80,
				emailsSent: 8000,
				emailsLimit: 10000,
				resetDate: "Next Month",
				upgradeUrl: `${BASE}/dashboard/settings/billing/plans`,
				dashboardUrl: `${BASE}/dashboard`,
				baseUrl: BASE,
			},
		},
		{
			name: "low",
			props: {
				fullName: "Dana Scully",
				percentUsed: 50,
				emailsSent: 1500000,
				emailsLimit: 3000000,
				resetDate: XSS,
				upgradeUrl: `${BASE}/dashboard/settings/billing/plans`,
				dashboardUrl: `${BASE}/dashboard`,
				baseUrl: BASE,
			},
		},
		{
			name: "over",
			appName: "Acme Mail",
			props: {
				fullName: "",
				percentUsed: 120,
				emailsSent: 12000,
				emailsLimit: 10000,
				resetDate: "January 1, 2027",
				upgradeUrl: `${BASE}/dashboard/settings/billing/plans`,
				dashboardUrl: `${BASE}/dashboard`,
				baseUrl: BASE,
			},
		},
	],
	"organization-restricted": [
		{
			name: "auto",
			props: {
				fullName: "Dana Scully",
				organizationName: "Acme",
				message:
					"We paused sending on your account because recent emails looked like phishing or scam messages. If this is a mistake, message our team here and we'll review it quickly.",
				supportUrl: `${BASE}/dashboard/restricted`,
				baseUrl: BASE,
			},
		},
		{
			name: "hostile-text",
			props: {
				fullName: null,
				organizationName: XSS,
				message: XSS,
				supportUrl: `${BASE}/dashboard/restricted`,
				baseUrl: BASE,
			},
		},
		{
			name: "custom-brand",
			appName: "Mailer",
			props: {
				fullName: "Fox Mulder",
				organizationName: "Acme",
				message: "Sending is paused while we review your recent campaigns.",
				supportUrl: `${BASE}/dashboard/restricted`,
				baseUrl: BASE,
			},
		},
	],
	"reputation-notice": [
		{
			name: "bounce-l1",
			props: { ...reputationBase, level: 1, reason: "bounce_rate" },
		},
		{
			name: "bounce-l2",
			props: { ...reputationBase, level: 2, reason: "bounce_rate" },
		},
		{
			name: "complaint-l3",
			props: {
				...reputationBase,
				level: 3,
				reason: "complaint_rate",
				complaintRate: 0.00125,
				dashboardUrl: `${BASE}/dashboard/metrics`,
			},
		},
		{
			name: "bounce-l4-paused",
			appName: "Acme Mail",
			props: {
				...reputationBase,
				fullName: null,
				organizationName: XSS,
				domain: XSS,
				level: 4,
				reason: "bounce_rate",
				sent: 2000000,
				bounced: 123456,
				bounceRate: 0.061728,
				pausedUntil: "Dec 12, 2026, 15:00 UTC",
			},
		},
		{
			name: "duplicate-l4-no-until",
			props: {
				...reputationBase,
				level: 4,
				reason: "duplicate_burst",
				bounceRate: 0.005,
				pausedUntil: null,
			},
		},
	],
	"signin-detected": [
		{
			name: "basic",
			props: {
				fullName: "Dana Scully",
				email: "dana@acme.com",
				location: "San Francisco, CA, US",
				time: "Dec 11, 2026, 15:27 UTC",
				browser: "Chrome 124 on macOS 15.4",
				device: "Desktop",
				ipAddress: "203.0.113.7",
				baseUrl: BASE,
			},
		},
		{
			name: "hostile",
			appName: "Acme Mail",
			props: {
				fullName: "",
				email: XSS,
				location: XSS,
				time: XSS,
				browser: XSS,
				device: XSS,
				ipAddress: XSS,
				baseUrl: BASE,
			},
		},
	],
	"startup-approved": [
		{
			name: "with-email",
			props: {
				fullName: "Dana Scully",
				company: "Acme",
				email: "dana@acme.com",
				baseUrl: BASE,
			},
		},
		{
			name: "hostile-no-email",
			appName: "Acme Mail",
			props: {
				fullName: XSS,
				company: XSS,
				baseUrl: BASE,
			},
		},
	],
	"trial-ending": [
		{
			name: "plural",
			props: {
				fullName: "Dana Scully",
				daysLeft: 3,
				trialEndDate: "May 9, 2026",
				currentPlan: "Pro Trial",
				upgradeUrl: `${BASE}/dashboard/settings/billing/plans`,
				baseUrl: BASE,
			},
		},
		{
			name: "singular",
			appName: "Acme Mail",
			props: {
				fullName: XSS,
				daysLeft: 1,
				trialEndDate: XSS,
				currentPlan: XSS,
				upgradeUrl: `${BASE}/dashboard/settings/billing/plans`,
				baseUrl: BASE,
			},
		},
	],
	welcome: [
		{ name: "basic", props: { fullName: "Dana Scully", baseUrl: BASE } },
		{
			name: "custom-brand",
			appName: "Acme Mail",
			props: { fullName: XSS, baseUrl: BASE },
		},
	],
};
