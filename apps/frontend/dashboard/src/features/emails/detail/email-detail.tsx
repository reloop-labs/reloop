import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import { AnimatePresence, motion } from "motion/react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useQueryState } from "nuqs";
import { useCallback, useMemo, useRef, useState } from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { toast } from "sonner";
import { MessageAttachments } from "#/features/agent-inbox/components/thread-detail/message-attachments";
import { ShortcutHint } from "#/features/dashboard/keyboard-shortcuts-reveal";
import { emailSendVia } from "#/features/emails/lib/email-send-via";
import { CopyCodeBlock } from "#/features/onboarding/step4/copy-code-block";
import { useSmtpProviders } from "#/features/smtp/own-smtp/use-smtp-providers";
import { EmailActivity } from "./email-activity";
import { EmailHtmlPreview } from "./email-html-preview";
import { EmailInsightsPanel } from "./email-insights-panel";
import { EngagementDrawer, type EngagementKind } from "./engagement-drawer";
import { formatHtml } from "./format-html";
import { type SmtpDetailRow, SmtpResponseDrawer } from "./smtp-response-drawer";
import { EmailTimeline } from "./timeline";

// ─── Error classification ──────────────────────────────────────────────────

interface ErrorClassification {
	category: string;
	summary: string;
	fixes: string[];
}

function classifyError(msg: string): ErrorClassification {
	const m = msg.toLowerCase();

	// The send was accepted but Reloop's mail server never confirmed it.
	if (m.startsWith("outcome_unknown:")) {
		return {
			category: "Delivery Status Unknown",
			summary:
				"The mail server may have accepted this email, but never confirmed it.",
			fixes: [
				"Wait a few minutes: the status updates if it was delivered",
				"Check with the recipient before resending",
				"Resend only if it never arrives",
			],
		};
	}

	// Reloop's own mail server refused or could not take the message.
	if (m.includes("failed to transmit email")) {
		return {
			category: "Not Sent",
			summary:
				"Reloop's mail server could not accept this email, so it was never sent.",
			fixes: [
				"Resend the email",
				"Wait a few minutes and resend if it keeps failing",
				"Contact support with this email's ID",
			],
		};
	}

	// SMTP authentication / credential issues
	if (
		m.includes("535") ||
		m.includes("authentication") ||
		m.includes("auth failed") ||
		m.includes("invalid credentials") ||
		m.includes("username") ||
		m.includes("password") ||
		m.includes("unauthorized")
	) {
		return {
			category: "Authentication Failure",
			summary: "SMTP credentials were rejected by the sending server.",
			fixes: [
				"Verify SMTP username & password",
				"Use an App Password (Gmail)",
				"Regenerate API key or credentials",
			],
		};
	}

	// DNS / domain resolution failures
	if (
		m.includes("dns") ||
		m.includes("no mx") ||
		m.includes("no such host") ||
		m.includes("name or service not known") ||
		m.includes("could not resolve") ||
		m.includes("domain not found")
	) {
		return {
			category: "DNS Resolution Error",
			summary: "Recipient domain has no valid MX record or doesn't exist.",
			fixes: [
				"Check recipient address spelling",
				"Verify domain MX records exist",
				"Allow DNS propagation time",
			],
		};
	}

	// Bounce / recipient rejection
	if (
		m.includes("550") ||
		m.includes("551") ||
		m.includes("552") ||
		m.includes("553") ||
		m.includes("bounce") ||
		m.includes("user unknown") ||
		m.includes("no such user") ||
		m.includes("mailbox not found") ||
		m.includes("recipient rejected") ||
		m.includes("does not exist")
	) {
		return {
			category: "Mailbox Rejected",
			summary: "Receiving server rejected the address. Inbox may not exist.",
			fixes: [
				"Confirm recipient address is valid",
				"Add SPF & DKIM to your domain",
				"Check IP blocklists (MXToolbox)",
			],
		};
	}

	// Spam / policy block
	if (
		m.includes("spam") ||
		m.includes("blocked") ||
		m.includes("policy") ||
		m.includes("abuse") ||
		m.includes("blacklist") ||
		m.includes("dnsbl") ||
		m.includes("content rejected")
	) {
		return {
			category: "Spam / Policy Block",
			summary:
				"A spam filter or policy on the receiving server blocked delivery.",
			fixes: [
				"Remove IP from blocklists",
				"Configure SPF, DKIM & DMARC",
				"Clean your mailing list",
			],
		};
	}

	// Rate limiting / throttling
	if (
		m.includes("rate limit") ||
		m.includes("too many") ||
		m.includes("throttle") ||
		m.includes("quota") ||
		m.includes("limit exceeded") ||
		m.includes("421") ||
		m.includes("452")
	) {
		return {
			category: "Rate Limit Exceeded",
			summary:
				"Sending quota was exceeded on your provider or the recipient server.",
			fixes: [
				"Reduce sending frequency",
				"Upgrade your sending plan",
				"Add retry with back-off",
			],
		};
	}

	// TLS / connection security
	if (
		m.includes("tls") ||
		m.includes("ssl") ||
		m.includes("certificate") ||
		m.includes("handshake") ||
		m.includes("secure connection") ||
		m.includes("starttls")
	) {
		return {
			category: "TLS Handshake Error",
			summary: "TLS/SSL negotiation failed, likely a cert or port mismatch.",
			fixes: [
				"Use port 587 (STARTTLS) or 465 (SSL)",
				"Renew expired SSL certificate",
				"Require TLS 1.2+",
			],
		};
	}

	// Connection / timeout
	if (
		m.includes("timeout") ||
		m.includes("connection refused") ||
		m.includes("could not connect") ||
		m.includes("network") ||
		m.includes("unreachable") ||
		m.includes("connection reset")
	) {
		return {
			category: "Connection Error",
			summary: "Could not connect to the mail server: firewall or wrong host.",
			fixes: [
				"Check SMTP host & port config",
				"Allow SMTP egress in firewall",
				"Check provider status page",
			],
		};
	}

	if (
		m.includes("enoent") ||
		m.includes("no such file") ||
		m.includes("could not be loaded") ||
		m.includes("attachment could not")
	) {
		return {
			category: "Missing Attachment",
			summary: "The attached file could not be found when sending.",
			fixes: [
				"Remove the file and upload it again",
				"Wait until the upload finishes, then send",
				"Send without the attachment if the file is no longer needed",
			],
		};
	}

	// Attachment / size
	if (
		m.includes("message too large") ||
		m.includes("size limit") ||
		m.includes("attachment") ||
		m.includes("552") ||
		m.includes("file too big")
	) {
		return {
			category: "Message Too Large",
			summary: "Email exceeds the size limit set by the receiving server.",
			fixes: [
				"Remove or compress attachments",
				"Link to files instead of attaching",
				"Check provider size limits",
			],
		};
	}

	// Generic fallback
	return {
		category: "Delivery Error",
		summary: "Email delivery failed.",
		fixes: [
			"Verify SMTP host, port & credentials",
			"Confirm recipient address is valid",
			"Contact your email provider support",
		],
	};
}

interface EmailDetailProps {
	email?: {
		id: string;
		status?: string;
		fromEmail: string;
		fromName: string | null;
		toEmails: string[];
		ccEmails: string[] | null;
		bccEmails: string[] | null;
		subject: string;
		textBody: string | null;
		htmlBody: string | null;
		rawMessage?: string | null;
		errorMessage: string | null;
		provider: string;
		size: number;
		headers: Record<string, string> | null;
		sentAt: string | null;
		deliveredAt: string | null;
		failedAt?: string | null;
		createdAt: string;
		updatedAt?: string;
		attachments?: Array<{
			id: string;
			filename: string;
			contentType: string;
			size: number;
			storagePath: string;
			contentDisposition?: string | null;
			contentId?: string | null;
		}>;
		events?: {
			id: string;
			type: string;
			metadata: Record<string, unknown> | null;
			createdAt: string;
		}[];
		source?: string;
		origin?: {
			type: "campaign" | "automation";
			id: string;
			name: string;
		} | null;
	};
	isLoading: boolean;
	onResend?: () => void;
	isResending?: boolean;
}

const SMTP_EVENT_TYPES = new Set([
	"sent",
	"delivered",
	"bounced",
	"deferred",
	"complaint",
	"failed",
]);

function buildSmtpRows(
	events: NonNullable<EmailDetailProps["email"]>["events"],
): SmtpDetailRow[] {
	return (events || [])
		.filter((e) => SMTP_EVENT_TYPES.has(e.type))
		.map((e) => {
			const meta = (e.metadata || {}) as {
				kumoType?: string;
				recipient?: string;
				response?: {
					code?: number | null;
					content?: string | null;
				} | null;
				bounceClassification?: string | null;
			};
			const code = meta.response?.code;
			const content = meta.response?.content;
			if (code == null && !content) return null;
			return {
				id: e.id,
				type: e.type,
				kumoType: meta.kumoType || e.type,
				recipient: meta.recipient,
				code,
				content,
				classification: meta.bounceClassification,
				createdAt: e.createdAt,
			} satisfies SmtpDetailRow;
		})
		.filter(Boolean) as SmtpDetailRow[];
}

/** Synthetic row id used when an email is delivered but has no SMTP event. */
const DELIVERED_SUMMARY_ROW_ID = "delivered-summary";
const SENT_SUMMARY_ROW_ID = "sent-summary";

/** Prefer the Reception/sent row (our server accepting the message) for the Sent step. */
function pickSentSmtpRow(rows: SmtpDetailRow[]): SmtpDetailRow | null {
	return (
		rows.find((r) => r.kumoType.toLowerCase() === "reception") ??
		rows.find((r) => r.type === "sent") ??
		null
	);
}

/** Prefer Delivery/delivered rows for the timeline Delivered step. */
function pickDeliveredSmtpRow(rows: SmtpDetailRow[]): SmtpDetailRow | null {
	const byKumo = rows.find((r) => r.kumoType.toLowerCase() === "delivery");
	if (byKumo) return byKumo;
	const byType = rows.find((r) => r.type === "delivered");
	if (byType) return byType;
	// Fall back to last successful 2xx response
	const success = [...rows]
		.reverse()
		.find((r) => r.code != null && r.code >= 200 && r.code < 300);
	return success ?? rows[rows.length - 1] ?? null;
}

function EmailSentVia({
	source,
	origin,
}: {
	source?: string;
	origin?: {
		type: "campaign" | "automation";
		id: string;
		name: string;
	} | null;
}) {
	const router = useRouter();
	const via = emailSendVia({ source, origin });
	const href = via.href;
	const label = href ? (
		<button
			type="button"
			onClick={() => router.push(href)}
			className="underline decoration-dotted underline-offset-2 transition-colors hover:text-text-sub-600"
		>
			{via.label}
		</button>
	) : (
		<span>{via.label}</span>
	);

	return (
		<span className="inline-flex items-center gap-1.5">
			<Icon name={via.icon} className="h-3.5 w-3.5 text-text-sub-600" />
			{label}
		</span>
	);
}

function CopyButton({ value, label }: { value: string; label?: string }) {
	const [copied, setCopied] = useState(false);

	const handleCopy = useCallback(async () => {
		try {
			await navigator.clipboard.writeText(value);
			setCopied(true);
			toast.success(label ? `${label} copied` : "Copied");
			setTimeout(() => setCopied(false), 2000);
		} catch {
			toast.error("Failed to copy");
		}
	}, [value, label]);

	return (
		<button
			type="button"
			onClick={handleCopy}
			className="rounded p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950"
			title={`Copy ${label || "value"}`}
		>
			<Icon
				name={copied ? "check" : "copy"}
				className={cn("h-3 w-3", copied && "text-success-base")}
			/>
		</button>
	);
}

function ErrorDetailsPanel({
	errorMessage,
	onResend,
	isResending,
}: {
	errorMessage: string;
	onResend?: () => void;
	isResending?: boolean;
}) {
	const { summary } = classifyError(errorMessage);
	const outcomeUnknown = errorMessage.startsWith("outcome_unknown:");

	return (
		<section>
			<div className="overflow-hidden rounded-2xl border border-error-light/40 bg-error-lighter/30 dark:bg-error-lighter/10">
				{/* Top row */}
				<div className="flex items-center justify-between gap-3 px-3.5 py-2.5 text-paragraph-sm">
					<div className="flex min-w-0 items-center gap-2.5">
						<Icon
							name="cross-circle"
							className="h-4 w-4 flex-shrink-0 text-error-base"
						/>
						<span className="flex-shrink-0 font-semibold text-error-base">
							{outcomeUnknown ? "Delivery status unknown" : "Delivery Failed"}
						</span>
						<span className="flex-shrink-0 text-stroke-sub-300 dark:text-stroke-sub-300/40">
							|
						</span>
						<span className="truncate font-medium text-text-sub-600">
							{summary}
						</span>
					</div>
					{onResend && (
						<div className="flex items-center gap-2">
							<Button.Root
								size="xsmall"
								variant="neutral"
								mode="stroke"
								disabled={isResending}
								onClick={onResend}
								className="h-7 shrink-0 gap-1.5 rounded-lg px-2.5 font-medium text-[12px]"
							>
								<Icon
									name={isResending ? "loader-2" : "send-2"}
									className={cn(
										"h-3.5 w-3.5 shrink-0",
										isResending && "animate-spin",
									)}
								/>
								<span>{isResending ? "Resending…" : "Resend email"}</span>
							</Button.Root>
						</div>
					)}
				</div>

				{/* Error details content - always visible */}
				<div className="relative border-error-light/20 border-t bg-bg-weak-50/30 p-3.5 dark:bg-bg-weak-50/5">
					<pre className="overflow-x-auto whitespace-pre-wrap break-all font-mono text-error-base text-xs leading-relaxed">
						{errorMessage}
					</pre>
				</div>
			</div>
		</section>
	);
}

/** Statuses that still wait on the recipient's server. */
const IN_FLIGHT_STATUSES = new Set(["pending", "sent"]);

/**
 * The latest deferral while the email is still in flight: the recipient's
 * server answered with a temporary error and the mail server is retrying.
 * Without this the email only shows "Sent", with no reason.
 */
function latestDeferral(
	status: string | undefined,
	rows: SmtpDetailRow[],
): SmtpDetailRow | null {
	if (!status || !IN_FLIGHT_STATUSES.has(status.toLowerCase())) return null;
	const latest = [...rows].sort(
		(a, b) => Date.parse(a.createdAt) - Date.parse(b.createdAt),
	)[rows.length - 1];
	return latest?.type === "deferred" ? latest : null;
}

function DeliveryDelayedPanel({
	row,
	attempts,
	onDetails,
}: {
	row: SmtpDetailRow;
	attempts: number;
	onDetails: () => void;
}) {
	const response = [row.code, row.content].filter(Boolean).join(" ");
	return (
		<section>
			<div className="overflow-hidden rounded-2xl border border-warning-light/40 bg-warning-lighter/30 dark:bg-warning-lighter/10">
				<div className="flex items-center justify-between gap-3 px-3.5 py-2.5 text-paragraph-sm">
					<div className="flex min-w-0 items-center gap-2.5">
						<Icon
							name="clock"
							className="h-4 w-4 flex-shrink-0 text-warning-base"
						/>
						<span className="flex-shrink-0 font-semibold text-warning-base">
							Delivery delayed
						</span>
						<span className="flex-shrink-0 text-stroke-sub-300 dark:text-stroke-sub-300/40">
							|
						</span>
						<span className="truncate font-medium text-text-sub-600">
							The recipient's server asked us to try again later. Retrying
							automatically
							{attempts > 1 ? ` (${attempts} attempts so far)` : ""}.
						</span>
					</div>
					<Button.Root
						size="xsmall"
						variant="neutral"
						mode="stroke"
						onClick={onDetails}
						className="h-7 shrink-0 rounded-lg px-2.5 font-medium text-[12px]"
					>
						Details
					</Button.Root>
				</div>
				<div className="border-warning-light/20 border-t bg-bg-weak-50/30 p-3.5 text-text-sub-600 text-xs leading-relaxed dark:bg-bg-weak-50/5">
					{response ? (
						<pre className="mb-2 overflow-x-auto whitespace-pre-wrap break-all font-mono">
							{response}
						</pre>
					) : null}
					If it still can't be delivered when the retry window ends, the email
					is marked failed with the reason.
				</div>
			</div>
		</section>
	);
}

export const EmailDetail = ({
	email,
	isLoading,
	onResend,
	isResending,
}: EmailDetailProps) => {
	// Active tab lives in ?tab= so a refresh or shared link lands on it.
	const [tabParam, setTabParam] = useQueryState("tab", { history: "replace" });
	const [hoveredIdx, setHoveredIdx] = useState<number | undefined>(undefined);
	const buttonRefs = useRef<HTMLButtonElement[]>([]);
	// ?modal=smtp-response&id=<event id | delivered-summary>
	const [modal, setModal] = useQueryState("modal", { history: "replace" });
	const [smtpRowId, setSmtpRowId] = useQueryState("id", { history: "replace" });

	const smtpRows = useMemo(() => buildSmtpRows(email?.events), [email?.events]);
	const deferral = useMemo(
		() => latestDeferral(email?.status, smtpRows),
		[email?.status, smtpRows],
	);
	const deferralCount = smtpRows.filter((r) => r.type === "deferred").length;

	const deliveredSummaryRow = useMemo<SmtpDetailRow | null>(
		() =>
			email?.deliveredAt
				? {
						id: DELIVERED_SUMMARY_ROW_ID,
						type: "delivered",
						kumoType: "Delivery",
						content: null,
						code: 250,
						createdAt: email.deliveredAt,
					}
				: null,
		[email?.deliveredAt],
	);

	const sentAt = email?.sentAt || email?.createdAt;
	const sentSummaryRow = useMemo<SmtpDetailRow | null>(
		() =>
			sentAt
				? {
						id: SENT_SUMMARY_ROW_ID,
						type: "sent",
						kumoType: "Reception",
						content: null,
						code: 250,
						createdAt: sentAt,
					}
				: null,
		[sentAt],
	);

	const activeSmtpRow =
		modal === "smtp-response" && smtpRowId
			? (smtpRows.find((r) => r.id === smtpRowId) ??
				(smtpRowId === DELIVERED_SUMMARY_ROW_ID
					? deliveredSummaryRow
					: smtpRowId === SENT_SUMMARY_ROW_ID
						? sentSummaryRow
						: null))
			: null;
	// Keep the last row so the drawer content stays put while it animates closed.
	const lastSmtpRowRef = useRef<SmtpDetailRow | null>(null);
	if (activeSmtpRow) lastSmtpRowRef.current = activeSmtpRow;
	const smtpDetail = activeSmtpRow ?? lastSmtpRowRef.current;
	const smtpDrawerOpen = !!activeSmtpRow;

	const openSmtpDetail = useCallback(
		(row: SmtpDetailRow) => {
			void setModal("smtp-response");
			void setSmtpRowId(row.id);
		},
		[setModal, setSmtpRowId],
	);

	const handleSmtpDrawerOpenChange = (open: boolean) => {
		if (!open) {
			void setModal(null);
			void setSmtpRowId(null);
		}
	};

	// Opened / Clicked step drawers; open state lives in ?modal= so reload keeps it.
	const engagementKind: EngagementKind | null =
		modal === "opens" ? "opened" : modal === "clicks" ? "clicked" : null;
	const lastEngagementKind = useRef<EngagementKind | null>(null);
	if (engagementKind) lastEngagementKind.current = engagementKind;
	const hasEvent = (type: string) =>
		(email?.events ?? []).some((e) => e.type === type);
	const openOpens = useCallback(() => void setModal("opens"), [setModal]);
	const openClicks = useCallback(() => void setModal("clicks"), [setModal]);

	const openSentDetail = useCallback(() => {
		const row = pickSentSmtpRow(smtpRows) ?? sentSummaryRow;
		if (row) openSmtpDetail(row);
	}, [sentSummaryRow, openSmtpDetail, smtpRows]);

	const openDeliveredDetail = useCallback(() => {
		const row = pickDeliveredSmtpRow(smtpRows) ?? deliveredSummaryRow;
		if (row) openSmtpDetail(row);
	}, [deliveredSummaryRow, openSmtpDetail, smtpRows]);

	const tabItems = useMemo(() => {
		if (email && !email.htmlBody) {
			return [
				{
					title: "Plain Text",
					value: "plain",
					icon: "file-text" as const,
					shortcut: "1",
				},
				{
					title: "Raw",
					value: "raw",
					icon: "file-code" as const,
					shortcut: "2",
				},
				{
					title: "Insights",
					value: "insights",
					icon: "bulb" as const,
					shortcut: "3",
				},
				{
					title: "Timeline",
					value: "timeline",
					icon: "activity" as const,
					shortcut: "4",
				},
			];
		}
		return [
			{
				title: "Preview",
				value: "preview",
				icon: "mail-single" as const,
				shortcut: "1",
			},
			{
				title: "Plain Text",
				value: "plain",
				icon: "file-text" as const,
				shortcut: "2",
			},
			{
				title: "HTML Source",
				value: "html",
				icon: "code" as const,
				shortcut: "3",
			},
			{
				title: "Raw",
				value: "raw",
				icon: "file-code" as const,
				shortcut: "4",
			},
			{
				title: "Insights",
				value: "insights",
				icon: "bulb" as const,
				shortcut: "5",
			},
			{
				title: "Timeline",
				value: "timeline",
				icon: "activity" as const,
				shortcut: "6",
			},
		];
	}, [email]);

	const defaultTab = email && !email.htmlBody ? "plain" : "preview";
	const activeTab =
		tabParam && tabItems.some((item) => item.value === tabParam)
			? tabParam
			: defaultTab;
	// The default tab keeps the URL clean; any other tab is written to ?tab=.
	const setActiveTab = useCallback(
		(value: string) => void setTabParam(value === defaultTab ? null : value),
		[defaultTab, setTabParam],
	);

	useHotkeys(
		"1",
		(e) => {
			e.preventDefault();
			const target = tabItems[0]?.value;
			if (target) setActiveTab(target);
		},
		{ enableOnFormTags: false, preventDefault: true },
		[tabItems],
	);

	useHotkeys(
		"2",
		(e) => {
			e.preventDefault();
			const target = tabItems[1]?.value;
			if (target) setActiveTab(target);
		},
		{ enableOnFormTags: false, preventDefault: true },
		[tabItems],
	);

	useHotkeys(
		"3",
		(e) => {
			e.preventDefault();
			const target = tabItems[2]?.value;
			if (target) setActiveTab(target);
		},
		{ enableOnFormTags: false, preventDefault: true },
		[tabItems],
	);

	useHotkeys(
		"4",
		(e) => {
			e.preventDefault();
			const target = tabItems[3]?.value;
			if (target) setActiveTab(target);
		},
		{ enableOnFormTags: false, preventDefault: true },
		[tabItems],
	);

	useHotkeys(
		"5",
		(e) => {
			e.preventDefault();
			const target = tabItems[4]?.value;
			if (target) setActiveTab(target);
		},
		{ enableOnFormTags: false, preventDefault: true },
		[tabItems],
	);

	useHotkeys(
		"6",
		(e) => {
			e.preventDefault();
			const target = tabItems[5]?.value;
			if (target) setActiveTab(target);
		},
		{ enableOnFormTags: false, preventDefault: true },
		[tabItems],
	);

	const activeIndex = tabItems.findIndex((item) => item.value === activeTab);
	const currentIdx = hoveredIdx !== undefined ? hoveredIdx : activeIndex;
	const currentTab = buttonRefs.current[currentIdx];
	const rect = currentTab?.getBoundingClientRect();

	return (
		<div className="space-y-6">
			{/* Delivery Info - Email Header Style */}
			<section>
				<div className="flex flex-col gap-3.5">
					<div className="flex items-start gap-4">
						<span className="w-16 flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600">
							From
						</span>
						<span className="min-w-0 break-words font-medium text-paragraph-sm text-text-strong-950">
							{isLoading ? (
								<Skeleton className="h-4 w-64 rounded-md" />
							) : email?.fromName ? (
								`${email.fromName} <${email.fromEmail}>`
							) : (
								email?.fromEmail
							)}
						</span>
					</div>
					<div className="flex items-start gap-4">
						<span className="w-16 flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600">
							To
						</span>
						<span className="min-w-0 break-words font-medium text-paragraph-sm text-text-strong-950">
							{isLoading ? (
								<Skeleton className="h-4 w-48 rounded-md" />
							) : (
								email?.toEmails?.map((toEmail, idx) => (
									<span key={toEmail}>
										{idx > 0 && ", "}
										<Link
											href={`/contacts/detail/${encodeURIComponent(toEmail)}`}
											className="underline decoration-dotted underline-offset-2 transition-colors hover:text-text-sub-600"
										>
											{toEmail}
										</Link>
									</span>
								))
							)}
						</span>
					</div>
					{!isLoading && email?.ccEmails && email.ccEmails.length > 0 && (
						<div className="flex items-start gap-4">
							<span className="w-16 flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600">
								Cc
							</span>
							<span className="min-w-0 break-words font-medium text-paragraph-sm text-text-strong-950">
								{email.ccEmails.map((ccEmail, idx) => (
									<span key={ccEmail}>
										{idx > 0 && ", "}
										<Link
											href={`/contacts/detail/${encodeURIComponent(ccEmail)}`}
											className="underline decoration-dotted underline-offset-2 transition-colors hover:text-text-sub-600"
										>
											{ccEmail}
										</Link>
									</span>
								))}
							</span>
						</div>
					)}
					<div className="flex items-start gap-4">
						<span className="w-16 flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600">
							Subject
						</span>
						<span className="min-w-0 break-words font-medium text-paragraph-sm text-text-strong-950">
							{isLoading ? (
								<Skeleton className="h-4 w-80 rounded-md" />
							) : (
								email?.subject
							)}
						</span>
					</div>
					<div className="flex items-start gap-4">
						<span className="w-16 flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600">
							Date
						</span>
						<span className="min-w-0 break-words font-medium text-paragraph-sm text-text-strong-950">
							{isLoading ? (
								<Skeleton className="h-4 w-40 rounded-md" />
							) : (
								email &&
								new Date(email.createdAt).toLocaleString(undefined, {
									weekday: "long",
									year: "numeric",
									month: "long",
									day: "numeric",
									hour: "2-digit",
									minute: "2-digit",
								})
							)}
						</span>
					</div>
					{email?.provider?.startsWith("smtp:") ? (
						<SentViaRow providerId={email.provider.slice(5)} />
					) : null}
					<div className="flex items-start gap-4">
						<span className="w-16 flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600">
							Via
						</span>
						<span className="min-w-0 break-words font-medium text-paragraph-sm text-text-strong-950">
							{isLoading ? (
								<Skeleton className="h-4 w-28 rounded-md" />
							) : (
								<EmailSentVia source={email?.source} origin={email?.origin} />
							)}
						</span>
					</div>
					{!isLoading &&
						email?.attachments &&
						email.attachments.filter((a) => a.contentDisposition !== "inline")
							.length > 0 && (
							<div className="flex items-start gap-4">
								<span className="w-16 flex-shrink-0 pt-0.5 font-medium text-paragraph-sm text-text-sub-600">
									Files
								</span>
								<div className="min-w-0 flex-1">
									<MessageAttachments
										attachments={email.attachments
											.filter((a) => a.contentDisposition !== "inline")
											.map((a) => ({
												id: a.id,
												name: a.filename,
												size:
													a.size > 0 ? `${(a.size / 1024).toFixed(1)} KB` : "",
												contentType: a.contentType,
												storagePath: a.storagePath,
												messageId: email.id,
											}))}
										messageId={email.id}
									/>
								</div>
							</div>
						)}
				</div>
			</section>

			{/* Event Tracking Timeline */}
			<section>
				<EmailTimeline
					events={email?.events || []}
					sentAt={email?.sentAt || email?.createdAt}
					deliveredAt={email?.deliveredAt}
					failedAt={email?.failedAt}
					errorMessage={email?.errorMessage}
					isLoading={isLoading}
					onSentClick={!isLoading && sentAt ? openSentDetail : undefined}
					onDeliveredClick={
						!isLoading && email?.deliveredAt ? openDeliveredDetail : undefined
					}
					onOpenedClick={
						!isLoading && hasEvent("opened") ? openOpens : undefined
					}
					onClickedClick={
						!isLoading && hasEvent("clicked") ? openClicks : undefined
					}
				/>
			</section>

			{!isLoading && deferral && !email?.errorMessage && (
				<DeliveryDelayedPanel
					row={deferral}
					attempts={deferralCount}
					onDetails={() => openSmtpDetail(deferral)}
				/>
			)}

			{!isLoading && email?.errorMessage && (
				<ErrorDetailsPanel
					errorMessage={email.errorMessage}
					onResend={
						email?.status?.toLowerCase() !== "bounced" ? onResend : undefined
					}
					isResending={isResending}
				/>
			)}

			<SmtpResponseDrawer
				row={smtpDetail}
				open={smtpDrawerOpen}
				onOpenChange={handleSmtpDrawerOpenChange}
			/>

			<EngagementDrawer
				kind={engagementKind ?? lastEngagementKind.current}
				events={email?.events ?? []}
				open={!!engagementKind && !isLoading}
				onOpenChange={(open) => {
					if (!open) void setModal(null);
				}}
			/>

			{/* Content Preview Tabs */}
			<section>
				<TabMenu.Root value={activeTab} onValueChange={setActiveTab}>
					<TabMenu.List
						wrapperClassName="mb-6 max-sm:-mx-4 sm:max-md:-mx-6 [-ms-overflow-style:none] [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
						className="relative h-11 w-max min-w-full gap-0 border-b! py-0 max-md:px-3 dark:border-stroke-soft-100"
					>
						{tabItems.map((item, index) => (
							<TabMenu.Trigger
								key={item.value}
								value={item.value}
								ref={(el) => {
									if (el) buttonRefs.current[index] = el;
								}}
								onPointerEnter={() => setHoveredIdx(index)}
								onPointerLeave={() => setHoveredIdx(undefined)}
								className={cn(
									"flex shrink-0 cursor-pointer items-center gap-2 px-3 py-0! font-medium text-sm",
									hoveredIdx === undefined &&
										activeIndex === index &&
										"text-text-strong-950",
								)}
							>
								<Icon name={item.icon} className="h-4 w-4" />
								{item.title}
								<ShortcutHint>{item.shortcut}</ShortcutHint>
							</TabMenu.Trigger>
						))}

						<AnimatePresence>
							{rect && activeIndex !== -1 ? (
								<motion.div
									className="absolute top-0 left-0 rounded-xl bg-neutral-alpha-10"
									initial={{
										pointerEvents: "none",
										width: rect.width,
										height: rect.height - 14,
										left:
											rect.left -
											(currentTab?.offsetParent?.getBoundingClientRect().left ||
												0),
										top:
											rect.top -
											(currentTab?.offsetParent?.getBoundingClientRect().top ||
												0) +
											7,
										opacity: 0,
									}}
									animate={{
										pointerEvents: "none",
										width: rect.width,
										height: rect.height - 14,
										left:
											rect.left -
											(currentTab?.offsetParent?.getBoundingClientRect().left ||
												0),
										top:
											rect.top -
											(currentTab?.offsetParent?.getBoundingClientRect().top ||
												0) +
											7,
										opacity: 1,
									}}
									exit={{ opacity: 0 }}
									transition={{ duration: 0.14 }}
								/>
							) : null}
						</AnimatePresence>
					</TabMenu.List>

					<div
						className={cn(
							"mb-10",
							activeTab === "preview" &&
								"overflow-hidden rounded-xl border border-stroke-soft-100",
						)}
					>
						{isLoading ? (
							<div className="p-6">
								<Skeleton className="h-64 w-full rounded-lg" />
							</div>
						) : (
							<>
								<TabMenu.Content value="preview">
									<div className="bg-white p-6 dark:bg-transparent">
										{email?.htmlBody && (
											<EmailHtmlPreview html={email.htmlBody} />
										)}
									</div>
								</TabMenu.Content>

								<TabMenu.Content value="plain">
									{email?.textBody ? (
										<CopyCodeBlock
											code={email.textBody}
											lang="text"
											label="Plain Text"
											codeExtraPadding
										/>
									) : (
										<div className="p-6 text-paragraph-sm text-text-sub-600">
											No text content
										</div>
									)}
								</TabMenu.Content>

								<TabMenu.Content value="html">
									{email?.htmlBody ? (
										<CopyCodeBlock
											code={formatHtml(email.htmlBody)}
											lang="html"
											label="HTML Source"
											codeExtraPadding
										/>
									) : (
										<div className="p-6 text-paragraph-sm text-text-sub-600">
											No HTML content available
										</div>
									)}
								</TabMenu.Content>

								<TabMenu.Content value="raw">
									{email?.rawMessage ? (
										<CopyCodeBlock
											code={email.rawMessage}
											lang="text"
											label="Raw message"
											codeExtraPadding
										/>
									) : (
										<p className="p-6 text-paragraph-sm text-text-sub-600">
											Raw message not available for this send. New messages
											store the full SMTP MIME after delivery preparation.
										</p>
									)}
								</TabMenu.Content>

								<TabMenu.Content value="insights">
									{email && <EmailInsightsPanel email={email} />}
								</TabMenu.Content>

								<TabMenu.Content value="timeline">
									{email ? (
										<EmailActivity
											events={email.events ?? []}
											sentAt={email.sentAt || email.createdAt}
											deliveredAt={email.deliveredAt}
											failedAt={email.failedAt}
										/>
									) : null}
								</TabMenu.Content>
							</>
						)}
					</div>
				</TabMenu.Root>
			</section>

			{/* Headers */}
			{!isLoading &&
				email?.headers &&
				Object.keys(email.headers).length > 0 && (
					<section>
						<div className="mb-4 flex items-center justify-between">
							<h3 className="font-medium text-paragraph-sm text-text-strong-950">
								SMTP Headers
							</h3>
							<CopyButton
								value={JSON.stringify(email.headers, null, 2)}
								label="Headers"
							/>
						</div>
						<div className="overflow-auto rounded-xl border border-stroke-soft-100 p-6">
							<pre className="font-mono text-[11px] text-text-sub-600 leading-relaxed">
								{JSON.stringify(email.headers, null, 2)}
							</pre>
						</div>
					</section>
				)}
		</div>
	);
};

/** Emails relayed through a customer's own SMTP server. */
function SentViaRow({ providerId }: { providerId: string }) {
	const { data } = useSmtpProviders();
	const name = data?.items.find((p) => p.id === providerId)?.name;
	return (
		<div className="flex items-start gap-4">
			<span className="w-16 flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600">
				Sent via
			</span>
			<span className="min-w-0 break-words font-medium text-paragraph-sm text-text-strong-950">
				{name ? `Your SMTP (${name})` : "Your SMTP server"}
			</span>
		</div>
	);
}
