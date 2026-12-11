import { DEFAULT_APP_NAME } from "@reloop/email/brand";
import { Link, Section, Text } from "react-email";
import { defaultBaseUrl } from "./base-url";
import { appName, JIf } from "./jinja";

interface FooterProps {
	baseUrl?: string;
	theme?: "light" | "dark";
}

export const Footer = ({ baseUrl = defaultBaseUrl }: FooterProps) => {
	return (
		<Section className="text-[#707070]">
			<Text className="m-0 text-[12px] leading-[24px]">
				If you'd like to report an issue, reach out to{" "}
				<Link href={`${baseUrl}/contact`} className="text-[#707070] underline">
					Reloop Help
				</Link>
				.
			</Text>
			<Text className="m-0 text-[12px] leading-[24px]">
				<Link
					href={`${baseUrl}/dashboard/settings`}
					className="text-[#707070] underline"
				>
					Manage your account settings
				</Link>
			</Text>

			<Text className="m-0 mt-4 text-[12px] leading-[24px]">
				<JIf test="custom_brand" when={appName !== DEFAULT_APP_NAME}>
					{appName}
					<br />
				</JIf>
				Copyright © 2026 Reloop Inc. All rights reserved.
				<br />
				440 N Barranca Ave #4133 Covina, CA 91723
			</Text>
		</Section>
	);
};

export default Footer;
