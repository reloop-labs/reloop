"use client";

import {
	AbuseActionDrawer,
	useAbuseActionDrawer,
} from "@fe/console/components/abuse/abuse-action-drawer";
import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { restrictedByLabel, useRestrictedOrgs } from "@fe/console/lib/abuse";
import { adminGet, adminPatch, adminPost } from "@fe/console/lib/admin-api";
import { formatNumber, formatRelativeTime } from "@fe/console/lib/format";
import type { SupportConversation } from "@fe/console/lib/support-types";
import { authClient } from "@reloop/auth/client";
import { PLATFORM_ADMIN_ROLE } from "@reloop/auth/roles";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as Input from "@reloop/ui/input";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import { type ReactElement, type ReactNode, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";
import { avatarInitials, SupportPersonAvatar } from "./support-avatar";

type OrgDetail = {
	id: string;
	name: string;
	slug: string;
	status: string;
	createdAt: string;
	billingEmail: string | null;
	counts?: {
		members: number;
		domains: number;
		apiKeys: number;
		templates: number;
		webhooks: number;
		emails: number;
		supportThreads: number;
	};
	members: Array<{
		id: string;
		role: string;
		userId: string;
		userName: string;
		userEmail: string;
		createdAt: string;
	}>;
	domains: Array<{
		id: string;
		domain: string;
		status: string;
		createdAt: string;
	}>;
	credits: {
		creditsUsed: number;
		creditsRemaining: number;
		monthlyCredits: number;
		status: string;
		currentPeriodStart: string;
		currentPeriodEnd: string;
	} | null;
};

type AdminUser = {
	id: string;
	name: string;
	email: string;
	role?: string | null;
	banned?: boolean | null;
	banReason?: string | null;
	emailVerified?: boolean | null;
	createdAt?: string | Date;
	activeOrganizationId?: string | null;
	image?: string | null;
};

const QUICK_AMOUNTS = [500, 1000, 5000];

async function fetchAdminUser(userId: string): Promise<AdminUser | null> {
	const { data, error } = await authClient.admin.getUser({
		query: { id: userId },
	});
	if (error || !data) return null;
	return data as AdminUser;
}

function SectionLabel({ children }: { children: ReactNode }): ReactElement {
	return (
		<p className="font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
			{children}
		</p>
	);
}

function ActionLink({
	href,
	icon,
	label,
	hint,
}: {
	href: string;
	icon: string;
	label: string;
	hint?: string;
}): ReactElement {
	return (
		<Link
			href={href}
			className="group flex items-center gap-2.5 rounded-xl border border-stroke-soft-100 bg-bg-white-0 px-3 py-2.5 transition-colors hover:border-stroke-soft-200 hover:bg-bg-weak-50 dark:border-stroke-soft-100/40 dark:bg-black dark:hover:bg-white/[0.04]"
		>
			<span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-bg-weak-50 text-text-sub-600 dark:bg-white/[0.06]">
				<Icon name={icon} className="h-3.5 w-3.5" />
			</span>
			<span className="min-w-0 flex-1">
				<span className="block font-medium text-[12px] text-text-strong-950">
					{label}
				</span>
				{hint ? (
					<span className="block truncate text-[11px] text-text-sub-600">
						{hint}
					</span>
				) : null}
			</span>
			<Icon
				name="arrow-right"
				className="h-3.5 w-3.5 shrink-0 text-text-soft-400 opacity-0 transition-opacity group-hover:opacity-100"
			/>
		</Link>
	);
}

function Collapsible({
	title,
	defaultOpen = false,
	badge,
	children,
}: {
	title: string;
	defaultOpen?: boolean;
	badge?: ReactNode;
	children: ReactNode;
}): ReactElement {
	const [open, setOpen] = useState(defaultOpen);
	return (
		<div className="border-stroke-soft-100 border-t dark:border-stroke-soft-100/40">
			<button
				type="button"
				aria-expanded={open}
				onClick={() => setOpen((v) => !v)}
				className="flex w-full items-center gap-2 px-4 py-3 text-left hover:bg-bg-weak-50/80 dark:hover:bg-white/[0.03]"
			>
				<Icon
					name="chevron-right"
					className={cn(
						"h-3.5 w-3.5 text-text-soft-400 transition-transform duration-200",
						open && "rotate-90",
					)}
				/>
				<span className="flex-1 font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
					{title}
				</span>
				{badge}
			</button>
			{open ? <div className="px-4 pb-4">{children}</div> : null}
		</div>
	);
}

function DetailRow({
	label,
	children,
}: {
	label: string;
	children: ReactNode;
}): ReactElement {
	return (
		<div className="flex justify-between gap-2">
			<span className="text-text-sub-600">{label}</span>
			<span className="max-w-[60%] text-right font-medium text-text-strong-950">
				{children}
			</span>
		</div>
	);
}

/** Small token-styled text field for the narrow panel. */
function PanelInput({
	value,
	onChange,
	placeholder,
	type,
	ariaLabel,
	className,
}: {
	value: string;
	onChange: (value: string) => void;
	placeholder: string;
	type?: "number";
	ariaLabel: string;
	className?: string;
}): ReactElement {
	return (
		<Input.Root size="small" className={cn("rounded-lg", className)}>
			<Input.Wrapper>
				<Input.Input
					type={type}
					min={type === "number" ? 1 : undefined}
					aria-label={ariaLabel}
					value={value}
					onChange={(e) => onChange(e.target.value)}
					placeholder={placeholder}
				/>
			</Input.Wrapper>
		</Input.Root>
	);
}

/** Right column: who the customer is, credit top-ups, jump links and sensitive actions. */
export function SupportContextPanel({
	conversation,
	className,
}: {
	conversation: SupportConversation;
	/** Sizing / visibility; the page shows it as a column at xl and in a drawer below. */
	className?: string;
}): ReactElement {
	const [amount, setAmount] = useState("1000");
	const [reason, setReason] = useState("");
	const [applying, setApplying] = useState(false);
	const [showTopupConfirm, setShowTopupConfirm] = useState(false);
	const [suspendOpen, setSuspendOpen] = useState(false);
	const [impersonateOpen, setImpersonateOpen] = useState(false);

	const { data: user, isLoading: userLoading } = useSWR(
		conversation.userId ? ["support-user", conversation.userId] : null,
		() => fetchAdminUser(conversation.userId),
	);

	const orgId =
		conversation.organizationId || user?.activeOrganizationId || null;

	const {
		data: org,
		isLoading: orgLoading,
		error: orgError,
		mutate: mutateOrg,
	} = useSWR<OrgDetail>(orgId ? `/organizations/${orgId}` : null, () =>
		adminGet<OrgDetail>(`/organizations/${orgId}`),
	);

	const { restricted: restrictedOrgs } = useRestrictedOrgs();
	const restriction = org
		? (restrictedOrgs.get(org.id)?.restricted ?? null)
		: null;
	const abuseDrawer = useAbuseActionDrawer();

	const displayName = user?.name || conversation.userName || "Unknown";
	const displayEmail = user?.email || conversation.userEmail || "-";
	const displayImage = user?.image || conversation.userImage;
	const role = user?.role || "user";
	const isPlatformAdmin = role === PLATFORM_ADMIN_ROLE;
	const balance = org?.credits?.creditsRemaining ?? null;
	const lowCredits = balance !== null && balance <= 100;

	const failedDomains = useMemo(
		() => (org?.domains ?? []).filter((d) => d.status === "failed"),
		[org?.domains],
	);

	const copyEmail = async () => {
		try {
			await navigator.clipboard.writeText(displayEmail);
			toast.success("Email copied");
		} catch {
			toast.error("Could not copy");
		}
	};

	const applyTopup = async () => {
		if (!org) {
			toast.error("No organization to top up");
			return;
		}
		const value = Number(amount);
		if (!Number.isFinite(value) || value <= 0) {
			toast.error("Enter a positive amount");
			return;
		}
		setApplying(true);
		try {
			await adminPost("/credits/topup", {
				organizationId: org.id,
				amount: value,
				reason:
					reason.trim() ||
					`Support top-up for ${displayEmail} (${conversation.id})`,
			});
			toast.success(`Added ${value.toLocaleString()} credits`);
			setReason("");
			setShowTopupConfirm(false);
			void mutateOrg();
		} catch (e) {
			toast.error(e instanceof Error ? e.message : "Failed to top up");
		} finally {
			setApplying(false);
		}
	};

	return (
		<aside
			className={cn(
				"flex-col overflow-hidden border-stroke-soft-100 bg-bg-weak-50/50 dark:border-stroke-soft-100/40 dark:bg-black",
				className,
			)}
		>
			{/* Customer identity */}
			<div className="border-stroke-soft-100 border-b bg-bg-white-0 px-4 py-4 dark:border-stroke-soft-100/40 dark:bg-black">
				<div className="flex items-start gap-3">
					<SupportPersonAvatar
						name={displayName}
						email={displayEmail}
						image={displayImage}
						size="40"
						initials={avatarInitials(displayName, displayEmail)}
					/>
					<div className="min-w-0 flex-1">
						{userLoading ? (
							<Skeleton className="mt-0.5 h-4 w-32" />
						) : (
							<p className="truncate font-semibold text-[14px] text-text-strong-950">
								{displayName}
							</p>
						)}
						<button
							type="button"
							onClick={() => void copyEmail()}
							className="mt-0.5 flex max-w-full items-center gap-1 truncate text-[12px] text-text-sub-600 hover:text-text-strong-950"
							title="Copy email"
						>
							<span className="truncate">{displayEmail}</span>
							<Icon name="copy" className="h-3 w-3 shrink-0 opacity-60" />
						</button>
						<div className="mt-2 flex flex-wrap gap-1.5">
							<StatusPill status={user?.banned ? "banned" : "active"} />
							{isPlatformAdmin ? (
								<StatusPill status="super-admin" />
							) : (
								<StatusPill status={role} tone="gray" />
							)}
							{conversation.status === "open" ? (
								<StatusPill status="open" />
							) : (
								<StatusPill status="closed" />
							)}
						</div>
					</div>
				</div>
			</div>

			<div className="min-h-0 flex-1 overflow-y-auto">
				{/* Snapshot */}
				<div className="space-y-2 border-stroke-soft-100 border-b px-4 py-3 dark:border-stroke-soft-100/40">
					<SectionLabel>At a glance</SectionLabel>
					<div className="grid grid-cols-2 gap-2">
						<div
							className={cn(
								"rounded-xl border px-3 py-2.5",
								lowCredits
									? "border-warning-base/30 bg-warning-lighter"
									: "border-stroke-soft-100 bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-black",
							)}
						>
							<p className="text-[10px] text-text-sub-600 uppercase tracking-wide">
								Credits
							</p>
							{orgLoading ? (
								<Skeleton className="mt-1.5 h-4 w-14" />
							) : (
								<p
									className={cn(
										"mt-0.5 font-semibold text-[16px] tabular-nums",
										lowCredits ? "text-warning-base" : "text-text-strong-950",
									)}
								>
									{balance === null ? "-" : formatNumber(balance)}
								</p>
							)}
							{lowCredits ? (
								<p className="mt-0.5 font-medium text-[10px] text-warning-base">
									Low balance
								</p>
							) : null}
						</div>
						<div className="rounded-xl border border-stroke-soft-100 bg-bg-white-0 px-3 py-2.5 dark:border-stroke-soft-100/40 dark:bg-black">
							<p className="text-[10px] text-text-sub-600 uppercase tracking-wide">
								Org
							</p>
							{orgLoading ? (
								<Skeleton className="mt-1.5 h-4 w-20" />
							) : (
								<p className="mt-0.5 truncate font-semibold text-[13px] text-text-strong-950">
									{org?.name || "None"}
								</p>
							)}
							{org ? (
								<p className="mt-0.5 truncate text-[10px] text-text-sub-600">
									{org.status} · {org.slug}
								</p>
							) : null}
						</div>
					</div>
					{org && restriction ? (
						<div className="space-y-2 rounded-xl border border-error-base/25 bg-error-lighter px-3 py-2.5">
							<div className="flex items-start justify-between gap-2">
								<div className="min-w-0">
									<p className="font-medium text-[12px] text-error-base">
										Restricted for abuse
									</p>
									<p className="mt-0.5 text-[11px] text-error-base/80">
										{restrictedByLabel(restriction.by)} ·{" "}
										{formatRelativeTime(restriction.at)}
									</p>
								</div>
								<Link
									href={`/organizations/${org.id}?tab=abuse`}
									className="shrink-0 text-[11px] text-error-base underline-offset-2 hover:underline"
								>
									Events
								</Link>
							</div>
							{restriction.reason ? (
								<p className="text-[11px] text-text-strong-950">
									{restriction.reason}
								</p>
							) : null}
							{restriction.message ? (
								<p className="text-[11px] text-text-sub-600">
									Customer sees: “{restriction.message}”
								</p>
							) : null}
							<Button.Root
								variant="error"
								mode="stroke"
								size="xsmall"
								className="w-full rounded-lg"
								onClick={() =>
									abuseDrawer.show({
										kind: "lift",
										organizationId: org.id,
										name: org.name,
										slug: org.slug,
									})
								}
							>
								Lift restriction
							</Button.Root>
						</div>
					) : null}
					{failedDomains.length > 0 ? (
						<div className="rounded-xl border border-error-base/25 bg-error-lighter px-3 py-2">
							<p className="font-medium text-[11px] text-error-base">
								{failedDomains.length} failed domain
								{failedDomains.length === 1 ? "" : "s"}
							</p>
							<p className="mt-0.5 truncate text-[11px] text-error-base/80">
								{failedDomains.map((d) => d.domain).join(", ")}
							</p>
						</div>
					) : null}
				</div>

				{/* Act now: credits */}
				<div className="space-y-2 border-stroke-soft-100 border-b px-4 py-3 dark:border-stroke-soft-100/40">
					<SectionLabel>Resolve with credits</SectionLabel>
					{!org ? (
						<p className="text-[12px] text-text-sub-600">
							No organization linked. Open the user hub to pick context.
						</p>
					) : (
						<>
							<div className="space-y-2">
								<div className="flex gap-2">
									<PanelInput
										type="number"
										ariaLabel="Amount"
										value={amount}
										onChange={setAmount}
										placeholder="Amount"
										className="min-w-0 flex-1"
									/>
									<Button.Root
										variant="neutral"
										mode="filled"
										size="small"
										onClick={() => setShowTopupConfirm(true)}
										disabled={!amount.trim()}
										className="shrink-0 gap-1.5 rounded-lg"
									>
										<Icon name="plus" className="h-3.5 w-3.5" />
										Top up
									</Button.Root>
								</div>
								<PanelInput
									ariaLabel="Reason for audit"
									value={reason}
									onChange={setReason}
									placeholder="Reason for audit (optional)"
								/>
								<div className="flex flex-wrap gap-1.5">
									{QUICK_AMOUNTS.map((n) => (
										<button
											key={n}
											type="button"
											aria-pressed={amount === String(n)}
											onClick={() => setAmount(String(n))}
											className={cn(
												"rounded-full px-2.5 py-1 font-medium text-[11px] transition-colors",
												amount === String(n)
													? "bg-bg-strong-950 text-text-white-0"
													: "bg-bg-white-0 text-text-sub-600 ring-1 ring-stroke-soft-100 hover:text-text-strong-950 dark:bg-transparent dark:ring-stroke-soft-100/40",
											)}
										>
											+{n.toLocaleString()}
										</button>
									))}
								</div>
							</div>
							<ActionDrawer
								open={showTopupConfirm}
								title={`Add ${Number(amount) || 0} credits?`}
								description={`To ${org.name}. Logged in audit.`}
								confirmLabel={applying ? "Applying…" : "Confirm top-up"}
								onClose={() => setShowTopupConfirm(false)}
								onConfirm={() => applyTopup()}
							>
								<div className="grid gap-2">
									<PanelInput
										type="number"
										ariaLabel="Amount"
										value={amount}
										onChange={setAmount}
										placeholder="Amount"
									/>
									<PanelInput
										ariaLabel="Reason"
										value={reason}
										onChange={setReason}
										placeholder="Reason (optional)"
									/>
								</div>
							</ActionDrawer>
						</>
					)}
				</div>

				{/* Navigate */}
				<div className="space-y-2 border-stroke-soft-100 border-b px-4 py-3 dark:border-stroke-soft-100/40">
					<SectionLabel>Jump to</SectionLabel>
					<div className="space-y-1.5">
						<ActionLink
							href={`/users/${conversation.userId}`}
							icon="user"
							label="User hub"
							hint="Ban, promote, memberships"
						/>
						{org ? (
							<>
								<ActionLink
									href={`/organizations/${org.id}`}
									icon="users"
									label="Organization hub"
									hint={org.name}
								/>
								<ActionLink
									href={`/credits?organizationId=${org.id}`}
									icon="invoice"
									label="Credits ledger"
									hint={`${formatNumber(balance)} remaining`}
								/>
								<ActionLink
									href={`/emails?organizationId=${org.id}&status=failed`}
									icon="mail"
									label="Failed emails"
									hint="Delivery issues for this org"
								/>
								{failedDomains.length > 0 ? (
									<ActionLink
										href={`/organizations/${org.id}`}
										icon="globe"
										label="Domains"
										hint={`${failedDomains.length} failed`}
									/>
								) : null}
							</>
						) : null}
					</div>
				</div>

				{/* Sensitive actions */}
				<div className="space-y-2 border-stroke-soft-100 border-b px-4 py-3 dark:border-stroke-soft-100/40">
					<SectionLabel>Sensitive</SectionLabel>
					<ActionDrawer
						open={impersonateOpen}
						title={`Impersonate ${displayEmail}?`}
						description="Opens the customer dashboard as this user."
						confirmLabel="Impersonate"
						destructive
						onClose={() => setImpersonateOpen(false)}
						onConfirm={async () => {
							const { error } = await authClient.admin.impersonateUser({
								userId: conversation.userId,
							});
							if (error) {
								toast.error(error.message || "Failed to impersonate");
								throw new Error(error.message);
							}
							toast.success("Impersonation started");
							window.location.href = "/dashboard";
						}}
					/>
					<Button.Root
						variant="neutral"
						mode="stroke"
						size="small"
						onClick={() => {
							setSuspendOpen(false);
							setImpersonateOpen(true);
						}}
						disabled={!!user?.banned}
						className="w-full gap-2 rounded-xl"
					>
						<Icon
							name="eye-outline"
							className="h-3.5 w-3.5 text-text-sub-600"
						/>
						Impersonate customer
					</Button.Root>
					{org ? (
						<ActionDrawer
							open={suspendOpen}
							title={`Suspend ${org.name}?`}
							description="All members lose access until reactivated."
							confirmLabel="Suspend org"
							destructive
							onClose={() => setSuspendOpen(false)}
							onConfirm={async () => {
								try {
									await adminPatch(`/organizations/${org.id}/status`, {
										status: "suspended",
										reason: `Suspended from support chat (${conversation.id})`,
									});
								} catch (e) {
									toast.error(
										e instanceof Error
											? e.message
											: "Failed to suspend organization",
									);
									throw e;
								}
								toast.success("Organization suspended");
								setSuspendOpen(false);
								void mutateOrg();
							}}
						/>
					) : null}
					<Button.Root
						variant="neutral"
						mode="stroke"
						size="small"
						onClick={() => {
							setImpersonateOpen(false);
							setSuspendOpen(true);
						}}
						disabled={!org || org.status === "suspended"}
						className="w-full gap-2 rounded-xl text-error-base"
					>
						<Icon name="slash" className="h-3.5 w-3.5" />
						{org?.status === "suspended"
							? "Org already suspended"
							: "Suspend org"}
					</Button.Root>
				</div>

				<AbuseActionDrawer
					target={abuseDrawer.target}
					open={abuseDrawer.open}
					onClose={abuseDrawer.close}
				/>

				{/* Details */}
				<Collapsible
					title="Customer details"
					defaultOpen={false}
					badge={
						<span className="text-[10px] text-text-soft-400">
							{user?.createdAt
								? `Joined ${formatRelativeTime(String(user.createdAt))}`
								: null}
						</span>
					}
				>
					{userLoading ? (
						<div className="space-y-2">
							<Skeleton className="h-3.5 w-full" />
							<Skeleton className="h-3.5 w-3/4" />
						</div>
					) : (
						<div className="space-y-2 text-[12px]">
							<DetailRow label="Email verified">
								{user?.emailVerified ? "Yes" : "No"}
							</DetailRow>
							{user?.banned && user.banReason ? (
								<DetailRow label="Ban reason">{user.banReason}</DetailRow>
							) : null}
							<DetailRow label="User ID">
								<span className="break-all font-mono font-normal text-[10px]">
									{conversation.userId}
								</span>
							</DetailRow>
						</div>
					)}
				</Collapsible>

				{org ? (
					<Collapsible
						title="Organization"
						defaultOpen
						badge={<StatusPill status={org.status} />}
					>
						{orgError ? (
							<p className="text-[12px] text-text-sub-600">
								Couldn’t load organization.
							</p>
						) : (
							<div className="space-y-3">
								<div className="space-y-2 text-[12px]">
									<DetailRow label="Name">{org.name}</DetailRow>
									<DetailRow label="Slug">
										<span className="font-mono font-normal text-[11px]">
											{org.slug}
										</span>
									</DetailRow>
									<DetailRow label="Members">
										{org.counts?.members ?? org.members.length}
									</DetailRow>
									<DetailRow label="Domains">
										{org.counts?.domains ?? org.domains.length}
									</DetailRow>
								</div>
								{org.domains.length > 0 ? (
									<div className="space-y-1">
										<p className="text-[11px] text-text-sub-600">Domains</p>
										{org.domains.slice(0, 5).map((d) => (
											<div
												key={d.id}
												className="flex items-center justify-between gap-2 rounded-lg bg-bg-weak-50 px-2 py-1.5 dark:bg-white/[0.04]"
											>
												<span className="truncate font-medium text-[11px] text-text-strong-950">
													{d.domain}
												</span>
												<StatusPill status={d.status} />
											</div>
										))}
									</div>
								) : null}
							</div>
						)}
					</Collapsible>
				) : null}

				<Collapsible title="Thread" defaultOpen={false}>
					<div className="space-y-2 text-[12px]">
						<DetailRow label="Status">
							<StatusPill status={conversation.status} />
						</DetailRow>
						<DetailRow label="Started">
							{formatRelativeTime(conversation.createdAt)}
						</DetailRow>
						<DetailRow label="Last message">
							{formatRelativeTime(conversation.lastMessageAt)}
						</DetailRow>
						<DetailRow label="Customer last active">
							{conversation.customerLastActiveAt
								? formatRelativeTime(conversation.customerLastActiveAt)
								: "—"}
						</DetailRow>
					</div>
				</Collapsible>
			</div>
		</aside>
	);
}
