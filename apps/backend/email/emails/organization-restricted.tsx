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
import { appName, JPreview, jv } from "../components/jinja";
import { Wrapper } from "../components/wrapper";

interface OrganizationRestrictedEmailProps {
	fullName?: string | null;
	organizationName: string;
	/** What the Reloop team (or the automatic check) tells the customer. */
	message: string;
	/** `{BASE_URL}/dashboard/restricted`: the restriction page with support chat. */
	supportUrl: string;
	baseUrl?: string;
	theme?: "light" | "dark";
}

export const OrganizationRestrictedEmail = ({
	fullName = "User",
	organizationName = "Acme",
	message = "We paused sending on your account because recent emails looked like phishing or scam messages. If this is a mistake, message our team here and we'll review it quickly.",
	supportUrl = `${defaultBaseUrl}/dashboard/restricted`,
	baseUrl = defaultBaseUrl,
	theme = "light",
}: OrganizationRestrictedEmailProps) => {
	const firstName = jv(
		"first_name",
		fullName ? fullName.split(" ").at(0) : "there",
	);
	const isDark = theme === "dark";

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
		messageBox: isDark
			? "mt-8 rounded-2xl border border-[#222222] border-solid px-6 py-2"
			: "mt-8 rounded-2xl border border-[#e0e0e0] border-solid px-6 py-2",
		messageText: isDark
			? "text-[15px] text-white leading-[1.6]"
			: "text-[15px] text-[#0e0e0e] leading-[1.6]",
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
				Sending is paused on {organizationName}. Message our team to review it.
			</JPreview>
			<Tailwind>
				<Body className={cls.body}>
					<Wrapper baseUrl={baseUrl} theme={theme}>
						<Text className={cls.label}>Account restricted</Text>

						<Heading
							className={cls.heading}
							style={{ fontFamily: "Georgia, serif" }}
						>
							Sending is paused{" "}
							<span className={cls.headingMuted}>on your account.</span>
						</Heading>

						<Hr className={cls.hr} />

						<Text className={cls.salutation}>
							Hey, <strong>{firstName}.</strong>
						</Text>

						<Text className={cls.bodyText}>
							We restricted <strong>{organizationName}</strong> on {appName}.
							Here is what our team says:
						</Text>

						<Section className={cls.messageBox}>
							<Text className={cls.messageText}>{message}</Text>
						</Section>

						<Text className={cls.bodyText}>
							While the restriction is in place, API, SMTP, campaign and
							automation sends are refused. Your contacts, templates and
							settings are untouched, and you can still sign in.
						</Text>

						<Section className="mt-10">
							<Button className={cls.btn} href={supportUrl}>
								Message our team
							</Button>
						</Section>

						<Text className={cls.footerText}>
							If this is a mistake, tell us what you were sending and we'll
							review it quickly. You can also reply to this email.
						</Text>

						<Hr className={cls.footerHr} />
						<Footer baseUrl={baseUrl} theme={theme} />
					</Wrapper>
				</Body>
			</Tailwind>
		</Html>
	);
};

export default OrganizationRestrictedEmail;
