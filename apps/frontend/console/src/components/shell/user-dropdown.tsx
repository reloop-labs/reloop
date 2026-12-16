"use client";

import { authClient } from "@reloop/auth/client";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import * as Dropdown from "@reloop/ui/dropdown";
import { Icon } from "@reloop/ui/icon";
import { useTheme } from "next-themes";
import { forwardRef, type ReactElement, useRef, useState } from "react";
import { toast } from "sonner";
import { AnimatedHoverBackground } from "./animated-hover-background";
import { SidebarNavIcon } from "./sidebar-nav-icon";
import { ThemeToggle } from "./theme-toggle";
import { usePlayAnimationOnHover } from "./use-play-animation-on-hover";
import { UserAvatar } from "./user-avatar";

type HeaderUser = {
	name: string;
	email: string;
	image?: string | null;
};

interface UserDropdownItemProps
	extends React.ComponentPropsWithoutRef<typeof Dropdown.Item> {
	onHoverEnter?: () => void;
	onHoverLeave?: () => void;
}

const UserDropdownItem = forwardRef<HTMLDivElement, UserDropdownItemProps>(
	function UserDropdownItem(
		{ onHoverEnter, onHoverLeave, className, children, ...props },
		ref,
	) {
		const { groupProps } = usePlayAnimationOnHover();

		return (
			<Dropdown.Item
				ref={ref}
				className={cn("group", className)}
				{...groupProps}
				onPointerEnter={(e) => {
					groupProps.onPointerEnter();
					onHoverEnter?.();
					props.onPointerEnter?.(e);
				}}
				onPointerLeave={(e) => {
					groupProps.onPointerLeave();
					onHoverLeave?.();
					props.onPointerLeave?.(e);
				}}
				{...props}
			>
				{children}
			</Dropdown.Item>
		);
	},
);

/** Trigger is a 28px circle; the panel is inset 4px on every side, avatar included. */
const TRIGGER_SIZE = 28;
const ISLAND_INSET = 4;

const ROW_CLASS =
	"relative z-10 h-8 gap-2.5 rounded-lg px-2.5 py-0 font-medium text-[13px] text-text-sub-600 outline-none transition-colors duration-150 ease-out hover:text-text-strong-950 data-[highlighted]:bg-transparent!";

/** Same 28px circle as the avatar trigger. */
export function UserDropdownSkeleton(): ReactElement {
	return <div className="h-7 w-7 animate-pulse rounded-full bg-bg-weak-50" />;
}

/**
 * Admin menu (dashboard "island" user menu): who is signed in, a link out to
 * the customer dashboard, theme, and sign out. No org/settings entries.
 */
export function UserDropdown({
	user,
}: {
	user: HeaderUser | null;
}): ReactElement {
	const { theme } = useTheme();
	const [isOpen, setIsOpen] = useState(false);
	const [hoverIdx, setHoverIdx] = useState<number | undefined>(undefined);
	const itemRefs = useRef<(HTMLElement | null)[]>([]);
	const closePressRef = useRef(false);

	const currentTab = itemRefs.current[hoverIdx ?? -1] || undefined;
	const currentRect = currentTab?.getBoundingClientRect();

	const DASHBOARD_IDX = 0;
	const LOGOUT_IDX = 1;

	const handleSignOut = async (): Promise<void> => {
		setIsOpen(false);
		const { error } = await authClient.signOut();
		if (error) {
			toast.error(error.message || "Failed to sign out");
			return;
		}
		window.location.href = "/console/login";
	};

	if (!user) {
		return <UserDropdownSkeleton />;
	}

	return (
		<Dropdown.Root
			open={isOpen}
			onOpenChange={(open) => {
				closePressRef.current = false;
				setIsOpen(open);
			}}
		>
			<Dropdown.Trigger asChild>
				<Button.Root
					variant="neutral"
					mode="ghost"
					size="xxsmall"
					aria-label="Account menu"
					className={cn(
						"flex h-7 w-7 cursor-pointer items-center justify-center rounded-full p-0!",
						"transition-transform duration-150 ease-[cubic-bezier(0.23,1,0.32,1)] active:scale-95",
						isOpen && "bg-bg-weak-50",
					)}
				>
					<UserAvatar
						name={user.name}
						email={user.email}
						image={user.image}
						size="24"
					/>
				</Button.Root>
			</Dropdown.Trigger>
			<Dropdown.Content
				side="bottom"
				align="end"
				sideOffset={-(TRIGGER_SIZE + ISLAND_INSET)}
				alignOffset={-ISLAND_INSET}
				avoidCollisions={false}
				style={{ borderRadius: "12px 18px 12px 12px" }}
				className="user-menu-island w-[264px] gap-0 bg-bg-white-0 p-1 shadow-regular-md ring-1 ring-stroke-soft-200 ring-inset"
			>
				<div className="relative">
					<div className="user-menu-island-body min-w-0 px-2.5 pt-2.5 pr-10">
						<p className="truncate font-medium text-[13px] text-text-strong-950 leading-4">
							{user.name || "Platform admin"}
						</p>
						<p className="mt-0.5 truncate text-[12px] text-text-soft-400 leading-4">
							{user.email}
						</p>
					</div>
					<button
						type="button"
						aria-label="Close menu"
						// Sits exactly over the trigger. On touch the menu opens on
						// pointerdown and the tap's click lands here, so only close when
						// the press also started on this button.
						onPointerDown={() => {
							closePressRef.current = true;
						}}
						onClick={(e) => {
							const startedHere = closePressRef.current || e.detail === 0;
							closePressRef.current = false;
							if (startedHere) setIsOpen(false);
						}}
						className="absolute top-0 right-0 flex size-7 cursor-pointer items-center justify-center rounded-full outline-none"
					>
						<UserAvatar
							name={user.name}
							email={user.email}
							image={user.image}
							size="24"
						/>
					</button>
				</div>

				<div className="user-menu-island-body">
					<div className="mx-2.5 mt-3 mb-1.5 h-px bg-stroke-soft-200" />

					<div
						className="relative flex flex-col"
						onPointerLeave={() => setHoverIdx(undefined)}
					>
						<Dropdown.Label className="px-2.5 pt-1.5 pb-1.5 font-semibold text-[10px] text-text-soft-400 uppercase tracking-[0.06em]">
							Platform admin
						</Dropdown.Label>
						<Dropdown.Group className="gap-0">
							<UserDropdownItem
								ref={(el) => {
									itemRefs.current[DASHBOARD_IDX] = el;
								}}
								onHoverEnter={() => setHoverIdx(DASHBOARD_IDX)}
								onHoverLeave={() => setHoverIdx(undefined)}
								className={ROW_CLASS}
								onClick={() => {
									setIsOpen(false);
									window.location.href = "/dashboard";
								}}
							>
								<SidebarNavIcon name="home" />
								<span className="flex-1 truncate">Customer dashboard</span>
								<Icon
									name="arrow-up-right"
									className="size-3.5 text-text-soft-400"
								/>
							</UserDropdownItem>

							<div className="flex h-8 items-center justify-between rounded-lg pr-0.5 pl-2.5">
								<div className="flex items-center gap-2.5">
									<Icon
										name={
											theme === "system"
												? "laptop"
												: theme === "dark"
													? "moon"
													: "sun"
										}
										className="size-4 shrink-0 text-text-sub-600 opacity-70"
									/>
									<span className="font-medium text-[13px] text-text-sub-600">
										Theme
									</span>
								</div>
								<ThemeToggle subtle />
							</div>
						</Dropdown.Group>

						<div className="mx-2.5 my-1.5 h-px bg-stroke-soft-200" />

						<Dropdown.Group className="gap-0">
							<UserDropdownItem
								ref={(el) => {
									itemRefs.current[LOGOUT_IDX] = el;
								}}
								onHoverEnter={() => setHoverIdx(LOGOUT_IDX)}
								onHoverLeave={() => setHoverIdx(undefined)}
								className="relative z-10 h-8 gap-2.5 rounded-lg px-2.5 py-0 font-medium text-[13px] text-error-base outline-none transition-colors hover:text-error-dark data-[highlighted]:bg-transparent! dark:hover:text-error-light"
								onClick={() => void handleSignOut()}
							>
								<Icon
									name="arrow-right-rec"
									className="size-4 text-error-base transition-transform duration-200 group-hover:translate-x-0.5"
								/>
								<span className="flex-1 truncate">Log out</span>
							</UserDropdownItem>
						</Dropdown.Group>

						<AnimatedHoverBackground
							rect={currentRect}
							tabElement={currentTab}
							isDanger={hoverIdx === LOGOUT_IDX}
							className="rounded-lg"
						/>
					</div>
				</div>
			</Dropdown.Content>
		</Dropdown.Root>
	);
}
