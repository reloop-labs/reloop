"use client";

import type { OverflowAction } from "@fe/console/components/kit/overflow-actions-menu";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { ActionKbd } from "@fe/console/components/shell/keyboard-shortcuts-reveal";
import { UserAvatar } from "@fe/console/components/shell/user-avatar";
import { formatDateTime, truncateId } from "@fe/console/lib/format";
import { authClient } from "@reloop/auth/client";
import { PLATFORM_ADMIN_ROLE } from "@reloop/auth/roles";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import { type ReactElement, useCallback, useMemo } from "react";
import { toast } from "sonner";
import type { UserDetail, UserOrganization } from "../types";

/** Avatar shown next to the title in `DetailLayout`. */
export function UserHeadingIcon({ user }: { user: UserDetail }): ReactElement {
	return (
		<UserAvatar
			name={user.name}
			email={user.email}
			image={user.image}
			size="40"
			className="[&>span]:text-[13px]"
		/>
	);
}

/** Pills + email / joined / id line under the title. */
export function UserHeadingMeta({ user }: { user: UserDetail }): ReactElement {
	return (
		<>
			<StatusPill status={user.role} />
			<StatusPill status={user.banned ? "banned" : "active"} />
			{user.isSuspect ? (
				<StatusPill
					status={`Suspect (${user.suspectCategory || "abuse"})`}
					tone="red"
				/>
			) : null}
			{user.emailVerified ? (
				<StatusPill status="verified" tone="green" />
			) : (
				<StatusPill status="unverified" tone="gray" />
			)}
			<span aria-hidden className="text-text-soft-400">
				·
			</span>
			<span className="text-text-strong-950">{user.email}</span>
			<span aria-hidden className="text-text-soft-400">
				·
			</span>
			<span title={formatDateTime(user.createdAt)}>
				Joined {formatDateTime(user.createdAt)}
			</span>
			<span aria-hidden className="text-text-soft-400">
				·
			</span>
			<span className="font-mono text-[11px]" title={user.id}>
				{truncateId(user.id, 16)}
			</span>
		</>
	);
}

/** Primary buttons on the right of the title. */
export function UserHeadingActions({
	primaryOrg,
	onImpersonate,
}: {
	primaryOrg: UserOrganization | null;
	onImpersonate: () => void;
}): ReactElement {
	return (
		<>
			{primaryOrg ? (
				<Button.Root
					asChild
					variant="neutral"
					mode="stroke"
					size="small"
					className="rounded-xl"
				>
					<Link href={`/organizations/${primaryOrg.id}`}>
						<Icon name="modules" className="size-3.5" />
						Primary org hub
					</Link>
				</Button.Root>
			) : null}
			<Button.Root
				variant="neutral"
				mode="filled"
				size="small"
				className="gap-2 rounded-xl"
				onClick={onImpersonate}
				aria-keyshortcuts="i"
			>
				<Icon name="user-circle" className="size-3.5" />
				Impersonate
				<ActionKbd>I</ActionKbd>
			</Button.Root>
		</>
	);
}

/**
 * Ban / unban, super-admin and suspection actions for the ⋯ menu. Unban and
 * demote run immediately (same as before); the rest open inline panels.
 */
export function useUserOverflowActions({
	user,
	onChanged,
	onBan,
	onPromote,
	onSuspect,
}: {
	user: UserDetail | undefined;
	onChanged: () => void;
	onBan: () => void;
	onPromote: () => void;
	onSuspect: () => void;
}): OverflowAction[] {
	const unban = useCallback(async () => {
		if (!user) return;
		const { error: err } = await authClient.admin.unbanUser({
			userId: user.id,
		});
		if (err) {
			toast.error(err.message || "Failed to unban");
			return;
		}
		toast.success("User unbanned");
		onChanged();
	}, [onChanged, user]);

	const demote = useCallback(async () => {
		if (!user) return;
		const { error: err } = await authClient.admin.setRole({
			userId: user.id,
			role: "user",
		});
		if (err) {
			toast.error(err.message || "Failed to demote");
			return;
		}
		toast.success("Removed super-admin role");
		onChanged();
	}, [onChanged, user]);

	return useMemo<OverflowAction[]>(() => {
		if (!user) return [];
		const isPlatformAdmin = user.role === PLATFORM_ADMIN_ROLE;
		return [
			{
				id: "suspect",
				label: user.isSuspect ? "Edit suspection" : "Mark as suspect",
				icon: "shield",
				onSelect: onSuspect,
			},
			isPlatformAdmin
				? {
						id: "demote",
						label: "Remove super-admin",
						icon: "user-minus",
						onSelect: () => void demote(),
					}
				: {
						id: "promote",
						label: "Make super-admin",
						icon: "shield-check",
						onSelect: onPromote,
					},
			user.banned
				? {
						id: "unban",
						label: "Unban",
						icon: "rotate-cw",
						onSelect: () => void unban(),
					}
				: {
						id: "ban",
						label: "Ban user",
						icon: "slash",
						isDanger: true,
						onSelect: onBan,
					},
		];
	}, [demote, onBan, onPromote, onSuspect, unban, user]);
}
