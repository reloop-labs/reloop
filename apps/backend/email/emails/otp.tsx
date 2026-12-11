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

interface OTPTokenEmailProps {
	otp: string;
	email: string;
	baseUrl: string;
	theme?: "light" | "dark";
}

export const OTPTokenEmail = ({
	otp = "888888",
	email = "user@example.com",
	baseUrl = defaultBaseUrl,
	theme = "light",
}: OTPTokenEmailProps) => {
	const url = jv(
		"otp_url",
		`${baseUrl}/dashboard/verify?otpSent=${encodeURIComponent(email)}&otp=${otp}`,
	);

	const isDark = theme === "dark";

	// Full class strings — must be static so Tailwind JIT can detect them
	const cls = {
		body: isDark
			? "m-0 p-0 bg-[#0e0e0e] text-white font-sans"
			: "m-0 p-0 bg-white text-[#0e0e0e] font-sans",
		label:
			"m-0 font-mono font-medium text-[#707070] text-[12px] uppercase tracking-[0.2em]",
		heading: isDark
			? "mt-6 mb-8 p-0 font-normal text-[32px] text-white leading-[1.2]"
			: "mt-6 mb-8 p-0 font-normal text-[32px] text-[#0e0e0e] leading-[1.2]",
		hr: isDark ? "my-8 border-[#222222]" : "my-8 border-[#e0e0e0]",
		bodyText: isDark
			? "text-[#b0b0b0] text-[15px] leading-[1.6]"
			: "text-[#555555] text-[15px] leading-[1.6]",
		otpBox: isDark
			? "mt-8 rounded-2xl border border-[#222222] border-solid py-10 text-center"
			: "mt-8 rounded-2xl border border-[#e0e0e0] border-solid py-10 text-center",
		otpText: isDark
			? "m-0 font-medium font-mono text-5xl text-white tracking-[0.2em]"
			: "m-0 font-medium font-mono text-5xl text-[#0e0e0e] tracking-[0.2em]",
		btn: isDark
			? "rounded-xl bg-[#edece1] px-6 py-3 text-center font-bold text-[12px] text-black uppercase tracking-wider"
			: "rounded-xl bg-[#0e0e0e] px-6 py-3 text-center font-bold text-[12px] text-white uppercase tracking-wider",
		footerText: isDark
			? "mt-8 text-[#707070] text-[13px] leading-[1.6]"
			: "mt-8 text-[#888888] text-[13px] leading-[1.6]",
		footerHr: isDark ? "my-10 border-[#222222]" : "my-10 border-[#e0e0e0]",
	};

	return (
		<Html>
			<Head />
			<JPreview>
				Your login code for {appName} is {otp}
			</JPreview>
			<Tailwind>
				<Body className={cls.body}>
					<Wrapper baseUrl={baseUrl} theme={theme}>
						{/* Small Label */}
						<Text className={cls.label}>Login Verification</Text>

						{/* Main Headline */}
						<Heading
							className={cls.heading}
							style={{ fontFamily: "Georgia, serif" }}
						>
							Your login code for {appName}.
						</Heading>

						<Hr className={cls.hr} />

						<Text className={cls.bodyText}>
							This link and code will only be valid for the next 5 minutes. If
							the link does not work, you can use the login verification code
							directly:
						</Text>

						{/* OTP Block */}
						<Section className={cls.otpBox}>
							<Text className={cls.otpText}>{otp}</Text>
						</Section>

						{/* CTA Button */}
						<Section className="mt-10">
							<Button className={cls.btn} href={url}>
								Login to {appName}
							</Button>
						</Section>

						<Text className={cls.footerText}>
							If you didn't request this code, you can safely ignore this email.
						</Text>

						<Hr className={cls.footerHr} />

						<Footer baseUrl={baseUrl} theme={theme} />
					</Wrapper>
				</Body>
			</Tailwind>
		</Html>
	);
};

export default OTPTokenEmail;
