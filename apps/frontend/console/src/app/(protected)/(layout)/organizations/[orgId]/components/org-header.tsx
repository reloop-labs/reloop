"use client";

import type { OverflowAction } from "@fe/console/components/kit/overflow-actions-menu";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { adminPatch } from "@fe/console/lib/admin-api";
import { formatDateTime, truncateId } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import { useRouter } from "next/navigation";
import { type ReactElement, useCallback, useMemo } from "react";
import { toast } from "sonner";
import { isProPlan, type OrgDetail, type OrgMutate, planLabel } from "../types";

export type OrgHeaderHandlers = {
	onConvert: () => void;
	onDowngrade: () => void;
	onTopup: () => void;
	onSuspend: () => void;
	onUnblock: () => void;
	onSuspect: () => void;
};

/** Leading avatar for the hub title: the org logo, or its initial. */
export function OrgAvatar({ data }: { data: OrgDetail }): ReactElement {
	if (data.logo) {
		return (
			<img
				src={data.logo}
				alt=""
				className="h-10 w-10 rounded-xl border border-stroke-soft-100 object-cover dark:border-stroke-soft-100/40"
			/>
		);
	}
	return (
		<div className="flex h-10 w-10 items-center justify-center rounded-xl border border-stroke-soft-100 bg-bg-weak-50 font-semibold text-[15px] text-text-strong-950 uppercase dark:border-stroke-soft-100/40 dark:bg-white/[0.06]">
			{data.name.slice(0, 1) || "?"}
		</div>
	);
}

/** Line under the title: status pills, slug, created, billing, customer. */
export function OrgHeaderMeta({ data }: { data: OrgDetail }): ReactElement {
	return (
		<>
			<StatusPill status={data.status} />
			{data.isSuspect ? (
				<StatusPill
					status={`Suspect (${data.suspectCategory || "abuse"})`}
					tone="red"
				/>
			) : null}
			{data.sendingBlock ? (
				<StatusPill
					status={
						data.sendingBlock.domain
							? `Sending paused: ${data.sendingBlock.domain}`
							: "Sending paused"
					}
					tone="orange"
				/>
			) : null}
			<StatusPill
				status={planLabel(data.plan?.planId)}
				tone={isProPlan(data.plan?.planId) ? "green" : "gray"}
			/>
			<span className="font-mono text-text-sub-600">{data.slug}</span>
			<span className="text-text-soft-400">·</span>
			<span>Created {formatDateTime(data.createdAt)}</span>
			{data.billingEmail ? (
				<>
					<span className="text-text-soft-400">·</span>
					<span>Billing {data.billingEmail}</span>
				</>
			) : null}
			{data.externalCustomerId ? (
				<>
					<span className="text-text-soft-400">·</span>
					<span className="font-mono" title={data.externalCustomerId}>
						Customer {truncateId(data.externalCustomerId, 14)}
					</span>
				</>
			) : null}
		</>
	);
}

/** The two primary header buttons: plan change and top up. */
export function OrgPrimaryActions({
	data,
	onConvert,
	onDowngrade,
	onTopup,
}: { data: OrgDetail } & Pick<
	OrgHeaderHandlers,
	"onConvert" | "onDowngrade" | "onTopup"
>): ReactElement {
	return (
		<>
			<Button.Root
				type="button"
				variant="neutral"
				mode="stroke"
				size="small"
				className="gap-1.5 rounded-xl"
				onClick={onTopup}
			>
				<Icon name="plus" className="h-4 w-4 text-text-sub-600" />
				Top up credits
			</Button.Root>
			{isProPlan(data.plan?.planId) ? (
				<Button.Root
					type="button"
					variant="neutral"
					mode="stroke"
					size="small"
					className="rounded-xl"
					onClick={onDowngrade}
				>
					Downgrade to Free
				</Button.Root>
			) : (
				<Button.Root
					type="button"
					variant="neutral"
					mode="filled"
					size="small"
					className="gap-1.5 rounded-xl"
					onClick={onConvert}
				>
					<Icon name="rocket" className="h-4 w-4" />
					Convert to Pro
				</Button.Root>
			)}
		</>
	);
}

/**
 * Everything else from the old header button row, for the ⋯ menu, plus the
 * same set (and the primary actions) registered in ⌘K.
 */
export function useOrgOverflowActions(
	data: OrgDetail | undefined,
	mutate: OrgMutate,
	handlers: OrgHeaderHandlers,
): OverflowAction[] {
	const router = useRouter();
	const { onConvert, onDowngrade, onTopup, onSuspend, onUnblock, onSuspect } =
		handlers;

	const reactivate = useCallback(async () => {
		if (!data) return;
		try {
			await adminPatch(`/organizations/${data.id}/status`, {
				status: "active",
				reason: "Reactivated by admin",
			});
			toast.success("Organization reactivated");
			mutate();
		} catch {
			toast.error("Failed to reactivate organization");
		}
	}, [data, mutate]);

	const overflow = useMemo<OverflowAction[]>(() => {
		if (!data) return [];
		const items: OverflowAction[] = [
			{
				id: "all-emails",
				label: "All emails",
				icon: "mail-single",
				onSelect: () => router.push(`/emails?organizationId=${data.id}`),
			},
			{
				id: "received",
				label: "Received",
				icon: "mail-receive",
				onSelect: () => router.push(`/inbound?organizationId=${data.id}`),
			},
			{
				id: "ledger",
				label: "Credit ledger",
				icon: "invoice",
				onSelect: () => router.push(`/credits?organizationId=${data.id}`),
			},
			{
				id: "suspect",
				label: data.isSuspect ? "Edit suspect status" : "Mark as suspect",
				icon: "shield",
				isDanger: data.isSuspect,
				onSelect: onSuspect,
			},
		];
		if (data.sendingBlock) {
			items.push({
				id: "unblock",
				label: "Unblock sending",
				icon: "play",
				onSelect: onUnblock,
			});
		}
		items.push(
			data.status === "suspended"
				? {
						id: "reactivate",
						label: "Reactivate",
						icon: "rotate-cw",
						onSelect: () => void reactivate(),
					}
				: {
						id: "suspend",
						label: "Suspend",
						icon: "slash",
						isDanger: true,
						onSelect: onSuspend,
					},
		);
		return items;
	}, [data, onSuspect, onUnblock, onSuspend, reactivate, router]);

	const commandActions = useMemo<CommandAction[]>(() => {
		if (!data) return [];
		const primary: CommandAction[] = [
			{
				id: "org-topup",
				label: "Top up credits",
				icon: "plus",
				onSelect: onTopup,
			},
			isProPlan(data.plan?.planId)
				? {
						id: "org-downgrade",
						label: "Downgrade to Free",
						icon: "arrow-down",
						onSelect: onDowngrade,
					}
				: {
						id: "org-convert",
						label: "Convert to Pro",
						icon: "rocket",
						onSelect: onConvert,
					},
		];
		return [
			...primary,
			...overflow.map((a) => ({
				id: `org-${a.id}`,
				label: a.label,
				icon: a.icon,
				onSelect: a.onSelect,
				variant: a.isDanger ? ("danger" as const) : ("default" as const),
			})),
		];
	}, [data, overflow, onConvert, onDowngrade, onTopup]);

	useRegisterCommandActions(
		"organization-detail",
		data ? data.name : "Organization",
		commandActions,
	);

	return overflow;
}
