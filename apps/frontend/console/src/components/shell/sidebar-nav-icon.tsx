import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import type { ReactElement } from "react";
import { AnimatedBillingIcon } from "./icons/animated-billing-icon";
import { AnimatedGlobeIcon } from "./icons/animated-globe-icon";
import { AnimatedGroupsIcon } from "./icons/animated-groups-icon";
import { AnimatedHomeIcon } from "./icons/animated-home-icon";
import { AnimatedLogsIcon } from "./icons/animated-logs-icon";
import { AnimatedMailActionIcon } from "./icons/animated-mail-action-icon";
import { AnimatedMailIcon } from "./icons/animated-mail-icon";
import { AnimatedSecurityIcon } from "./icons/animated-security-icon";
import { AnimatedTeamsIcon } from "./icons/animated-teams-icon";
import { AnimatedUsageIcon } from "./icons/animated-usage-icon";

type SidebarNavIconProps = {
	name: string;
	className?: string;
	isActive?: boolean;
};

/**
 * Sidebar row icon. Icons with a dashboard animation play it on sustained
 * hover (see `usePlayAnimationOnHover`); the rest fall back to the sprite.
 */
export function SidebarNavIcon({
	name,
	className,
	isActive,
}: SidebarNavIconProps): ReactElement {
	const tone = cn(
		"transition-colors duration-200",
		isActive
			? "text-text-strong-950"
			: "text-text-sub-600 opacity-70 group-hover:text-text-strong-950 group-hover:opacity-100",
		className,
	);

	switch (name) {
		case "home":
			return <AnimatedHomeIcon className={tone} />;
		case "modules":
			return <AnimatedGroupsIcon className={tone} />;
		case "mail-single":
			return <AnimatedMailIcon className={tone} />;
		case "mail-send":
			return <AnimatedMailActionIcon direction="send" className={tone} />;
		case "mail-receive":
			return <AnimatedMailActionIcon direction="receive" className={tone} />;
		case "logs":
			return <AnimatedLogsIcon className={tone} />;
		case "globe":
			return <AnimatedGlobeIcon className={tone} />;
		case "doughnut":
			return <AnimatedUsageIcon className={tone} />;
		case "billing-custom":
			return <AnimatedBillingIcon className={tone} />;
		case "users":
			return <AnimatedTeamsIcon className={tone} />;
		case "shield-check":
			return <AnimatedSecurityIcon className={tone} />;
		default:
			return (
				<Icon
					name={name}
					className={cn("h-4 w-4 shrink-0 transition-all duration-200", tone)}
				/>
			);
	}
}
