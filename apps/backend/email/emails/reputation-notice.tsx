import {
	Body,
	Button,
	Head,
	Heading,
	Hr,
	Html,
	Section,
	Tailwind,
	Text,
} from "react-email";
import { defaultBaseUrl } from "../components/base-url";
import { Footer } from "../components/footer";
import { appName, JFor, JIf, JPreview, jif, jv } from "../components/jinja";
import { Wrapper } from "../components/wrapper";

type NoticeLevel = 1 | 2 | 3 | 4;
type NoticeReason = "bounce_rate" | "complaint_rate" | "duplicate_burst";

interface ReputationNoticeEmailProps {
	fullName?: string | null;
	organizationName: string;
	/** The sending domain this notice is about; pauses are per domain. */
	domain: string;
	/** 1–3 = escalating warnings, 4 = sending paused. */
	level: NoticeLevel;
	reason: NoticeReason;
	sent: number;
	bounced: number;
	complaint: number;
	bounceRate: number;
	complaintRate: number;
	bounceBlockRate: number;
	complaintBlockRate: number;
	/** Level 4 only, already formatted for display. */
	pausedUntil?: string | null;
	dashboardUrl: string;
	baseUrl?: string;
	theme?: "light" | "dark";
}

export function formatRate(rate: number): string {
	return `${(rate * 100).toFixed(rate < 0.01 ? 2 : 1)}%`;
}

export function reputationNoticeSubject({
	domain,
	level,
	reason,
	bounceRate,
	complaintRate,
	bounceBlockRate,
	complaintBlockRate,
}: Pick<
	ReputationNoticeEmailProps,
	| "domain"
	| "level"
	| "reason"
	| "bounceRate"
	| "complaintRate"
	| "bounceBlockRate"
	| "complaintBlockRate"
>): string {
	const isComplaint = reason === "complaint_rate";
	const metric = isComplaint ? "spam complaint rate" : "bounce rate";
	const rate = formatRate(isComplaint ? complaintRate : bounceRate);
	const limit = formatRate(isComplaint ? complaintBlockRate : bounceBlockRate);
	switch (level) {
		case 1:
			return `Heads-up: ${domain}'s ${metric} is ${rate}`;
		case 2:
			return `Warning: ${domain}'s ${metric} is ${rate} and rising`;
		case 3:
			return `Final warning: ${domain} pauses at a ${limit} ${metric} (it's at ${rate})`;
		case 4:
			return `Sending paused for ${domain}: ${metric} reached ${rate}`;
	}
}

const HEADINGS: Record<NoticeLevel, [string, string]> = {
	1: ["Your bounce rate", "is climbing."],
	2: ["Your bounce rate", "is still rising."],
	3: ["Sending will pause", "if this continues."],
	4: ["Sending is paused", "for this domain."],
};

const COMPLAINT_HEADINGS: Record<NoticeLevel, [string, string]> = {
	1: ["Spam complaints", "are climbing."],
	2: ["Spam complaints", "are still rising."],
	3: ["Sending will pause", "if this continues."],
	4: ["Sending is paused", "for this domain."],
};

const BOUNCE_FIXES = [
	"Remove addresses that hard-bounced. Reloop suppresses them automatically, but drop them from your own lists and imports too.",
	"Stop sending to old, purchased or scraped lists. Addresses that haven't engaged in months are the usual source of bounces.",
	"Validate new addresses at signup, and use double opt-in so typos never reach your list.",
	"Slow down large sends. Send to your most engaged contacts first, then widen the audience gradually.",
];

const COMPLAINT_FIXES = [
	"Only email people who explicitly opted in to hear from you.",
	"Put a clear unsubscribe link in every marketing email, and honor it right away.",
	"Make the sender name and subject recognizable, so recipients know who is writing to them.",
	"Send less often to contacts who haven't opened anything recently.",
];

export const ReputationNoticeEmail = ({
	fullName = "User",
	organizationName = "Acme",
	domain = "mail.acme.com",
	level = 2,
	reason = "bounce_rate",
	sent = 1240,
	bounced = 48,
	complaint = 0,
	bounceRate = 0.0387,
	complaintRate = 0,
	bounceBlockRate = 0.05,
	complaintBlockRate = 0.003,
	pausedUntil = null,
	dashboardUrl = `${defaultBaseUrl}/dashboard/metrics`,
	baseUrl = defaultBaseUrl,
	theme = "light",
}: ReputationNoticeEmailProps) => {
	const firstName = jv(
		"first_name",
		fullName ? fullName.split(" ").at(0) : "there",
	);
	const isDark = theme === "dark";
	const isComplaint = reason === "complaint_rate";
	const isPaused = level === 4;
	const metric = jv(
		"metric",
		isComplaint ? "spam complaint rate" : "bounce rate",
	);
	const rate = isComplaint ? complaintRate : bounceRate;
	const limit = isComplaint ? complaintBlockRate : bounceBlockRate;
	const ratePct = jv("rate_pct", formatRate(rate));
	const limitPct = jv("limit_pct", formatRate(limit));
	const count = isComplaint ? complaint : bounced;
	const countText = jv("count", count.toLocaleString("en-US"));
	const sentText = jv("sent", sent.toLocaleString("en-US"));
	const [headingLead, headingMuted] = (
		isComplaint ? COMPLAINT_HEADINGS : HEADINGS
	)[level];
	const fixes = isComplaint ? COMPLAINT_FIXES : BOUNCE_FIXES;

	const cls = {
		body: isDark
			? "m-0 p-0 bg-[#0e0e0e] text-white font-sans"
			: "m-0 p-0 bg-white text-[#0e0e0e] font-sans",
		label:
			"m-0 font-mono font-medium text-[#707070] text-[12px] uppercase tracking-[0.2em]",
		heading: isDark
			? "mt-6 mb-8 p-0 font-normal text-[32px] text-white leading-[1.2]"
			: "mt-6 mb-8 p-0 font-normal text-[32px] text-[#0e0e0e] leading-[1.2]",
		headingMuted: "text-[#707070]",
		hr: isDark ? "my-8 border-[#222222]" : "my-8 border-[#e0e0e0]",
		salutation: isDark
			? "text-[15px] text-white leading-[1.6]"
			: "text-[15px] text-[#0e0e0e] leading-[1.6]",
		bodyText: isDark
			? "mt-4 text-[#b0b0b0] text-[15px] leading-[1.6]"
			: "mt-4 text-[#555555] text-[15px] leading-[1.6]",
		rateBox: isDark
			? "mt-8 rounded-2xl border border-[#222222] border-solid py-10 text-center"
			: "mt-8 rounded-2xl border border-[#e0e0e0] border-solid py-10 text-center",
		rateText: isDark
			? "m-0 font-medium font-mono text-[32px] text-white"
			: "m-0 font-medium font-mono text-[32px] text-[#0e0e0e]",
		rateBadge:
			"mt-3 m-0 font-mono text-[12px] text-[#707070] uppercase tracking-[0.15em]",
		subheading: isDark
			? "mt-8 mb-0 font-medium text-[15px] text-white"
			: "mt-8 mb-0 font-medium text-[15px] text-[#0e0e0e]",
		listItem: isDark
			? "mt-2 mb-0 text-[#b0b0b0] text-[15px] leading-[1.6]"
			: "mt-2 mb-0 text-[#555555] text-[15px] leading-[1.6]",
		btn: isDark
			? "rounded-xl bg-[#edece1] px-6 py-3 text-center font-bold font-mono text-[12px] text-black uppercase tracking-wider no-underline"
			: "rounded-xl bg-[#0e0e0e] px-6 py-3 text-center font-bold font-mono text-[12px] text-white uppercase tracking-wider no-underline",
		footerText: isDark
			? "mt-8 text-[#707070] text-[13px] leading-[1.6]"
			: "mt-8 text-[#888888] text-[13px] leading-[1.6]",
		footerHr: isDark ? "my-10 border-[#222222]" : "my-10 border-[#e0e0e0]",
	};

	return (
		<Html>
			<Head />
			<JPreview>
				{isPaused
					? `${domain}'s ${metric} reached ${formatRate(rate)}, so we paused sending from it.`
					: `${domain}'s ${metric} is ${formatRate(rate)}. Sending from it pauses automatically at ${formatRate(limit)}.`}
			</JPreview>
			<Tailwind>
				<Body className={cls.body}>
					<Wrapper baseUrl={baseUrl} theme={theme}>
						<Text className={cls.label}>
							{jif(
								"is_paused",
								isPaused,
								"Sending paused",
								`Deliverability · Warning ${jv("level", level)} of 3`,
							)}
						</Text>

						<Heading
							className={cls.heading}
							style={{ fontFamily: "Georgia, serif" }}
						>
							{jv("heading_lead", headingLead)}{" "}
							<span className={cls.headingMuted}>
								{jv("heading_muted", headingMuted)}
							</span>
						</Heading>

						<Hr className={cls.hr} />

						<Text className={cls.salutation}>
							Hey, <strong>{firstName}.</strong>
						</Text>

						{/* biome-ignore format: split text nodes must match the pre-marker render */}
						<Text className={cls.bodyText}>
							In the last 24 hours, {countText} of the{" "}
							{sentText} emails{" "}
							<strong>{organizationName}</strong> sent from{" "}
							<strong>{domain}</strong>{" "}
							{jif(
								"is_complaint",
								isComplaint,
								"were reported as spam",
								"bounced",
							)}
							.{" "}
							{jif(
								"is_paused",
								isPaused,
								`That's above our ${limitPct} limit, so we've paused sending from ${domain} to protect its reputation and the shared IPs other senders rely on. Your other domains are not affected.`,
								`We pause a domain automatically at ${limitPct} to protect its reputation. You can still send right now, but please act before you reach the limit.`,
							)}
						</Text>

						<Section className={cls.rateBox}>
							<Text className={cls.rateText}>{ratePct}</Text>
							<Text className={cls.rateBadge}>
								{jif(
									"is_paused",
									isPaused,
									`${metric} · limit ${limitPct}`,
									`${metric} · pauses at ${limitPct}`,
								)}
							</Text>
						</Section>

						<JIf
							test="is_paused and paused_until"
							when={Boolean(isPaused && pausedUntil)}
						>
							<Text className={cls.bodyText}>
								Sending from {domain} resumes automatically on{" "}
								<strong>{pausedUntil}</strong>. Until then, API, SMTP, campaign
								and automation sends from this domain are rejected. Each repeat
								pause lasts longer, so please clean up your list before sending
								again.
							</Text>
						</JIf>

						<JIf test="level == 3" when={level === 3}>
							{/* biome-ignore format: split text nodes must match the pre-marker render */}
							<Text className={cls.bodyText}>
								This is our last warning. If your {metric} reaches{" "}
								{limitPct}, all sending from {domain} stops until the pause
								expires.
							</Text>
						</JIf>

						<Text className={cls.subheading}>How to bring it down</Text>
						<JFor each="fixes" as="fix" items={fixes}>
							{(fix) => (
								<Text key={fix} className={cls.listItem}>
									• {jv("fix", fix)}
								</Text>
							)}
						</JFor>

						<Section className="mt-10">
							<Button className={cls.btn} href={dashboardUrl}>
								{jif(
									"is_complaint",
									isComplaint,
									"View Metrics",
									"Review Bounces",
								)}
							</Button>
						</Section>

						<Text className={cls.footerText}>
							Questions, or think this is a mistake? Reply to this email or
							message us from the {appName} dashboard.
						</Text>

						<Hr className={cls.footerHr} />
						<Footer baseUrl={baseUrl} theme={theme} />
					</Wrapper>
				</Body>
			</Tailwind>
		</Html>
	);
};

export default ReputationNoticeEmail;
