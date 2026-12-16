"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import {
	type OverflowAction,
	OverflowActionsMenu,
} from "@fe/console/components/kit/overflow-actions-menu";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { adminPost } from "@fe/console/lib/admin-api";
import { formatRelativeTime } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import type { ColumnDef } from "@tanstack/react-table";
import { type ReactElement, useMemo, useState } from "react";
import { toast } from "sonner";
import { TabSection } from "../components/tab-section";
import type {
	BlockTarget,
	CapTarget,
	OrgDetail,
	OrgDomain,
	OrgMutate,
} from "../types";

function isAtCap(d: OrgDomain): boolean {
	return d.dailyCap !== null && d.sentToday >= d.dailyCap;
}

function buildColumns(
	busy: Record<string, "verifying" | "enabling" | undefined>,
): ColumnDef<OrgDomain, unknown>[] {
	return [
		{
			id: "domain",
			header: "Domain",
			meta: { width: "minmax(220px,1.6fr)", skeleton: "h-4 w-40" },
			cell: ({ row }) => {
				const d = row.original;
				const state = busy[d.id];
				return (
					<div className="min-w-0">
						<p className="truncate font-medium text-text-strong-950">
							{d.domain}
						</p>
						{d.sendingBlockedAt ? (
							<p
								className="truncate text-[11px] text-error-base"
								title={d.sendingBlockedMessage ?? undefined}
							>
								{d.sendingBlockedSource === "spamhaus"
									? "Blocked by Spamhaus DBL"
									: "Disabled"}
								{d.sendingBlockedMessage
									? ` · ${d.sendingBlockedMessage}`
									: null}
							</p>
						) : null}
						<p className="text-[11px]">
							{d.dailyCap !== null ? (
								<span className="text-warning-base">Warming up</span>
							) : (
								<span className="text-success-base">Warm</span>
							)}
							{state ? (
								<span className="ml-1.5 text-text-soft-400">
									· {state === "verifying" ? "Verifying…" : "Enabling…"}
								</span>
							) : null}
						</p>
					</div>
				);
			},
		},
		{
			id: "status",
			header: "Status",
			meta: { width: "100px" },
			cell: ({ row }) => <StatusPill status={row.original.status} />,
		},
		{
			id: "age",
			header: "Age",
			meta: { width: "minmax(120px,0.8fr)" },
			cell: ({ row }) => {
				const d = row.original;
				return (
					<span className="text-text-strong-950 tabular-nums">
						{d.ageDays}d
						<span
							className="ml-1 text-[11px] text-text-sub-600"
							title={
								d.registrarCreatedAt
									? `Registrar: ${new Date(d.registrarCreatedAt).toLocaleDateString()} via ${d.source}`
									: `Added: ${new Date(d.createdAt).toLocaleDateString()}`
							}
						>
							(
							{d.source === "rdap" && d.registrarCreatedAt
								? `reg ${new Date(d.registrarCreatedAt).toLocaleDateString()}`
								: d.ageDays <= 1
									? "today"
									: `${d.ageDays}d ago`}
							)
						</span>
					</span>
				);
			},
		},
		{
			id: "dailyCap",
			header: "Daily cap",
			meta: { width: "110px" },
			cell: ({ row }) => {
				const d = row.original;
				if (d.dailyCap === null) {
					return <span className="text-text-sub-600">Dynamic</span>;
				}
				return (
					<span
						className={cn(
							"tabular-nums",
							isAtCap(d)
								? "font-semibold text-warning-base"
								: "text-text-strong-950",
						)}
					>
						{d.dailyCap}
						{d.dailyCapOverride != null ? (
							<span
								className="ml-1 font-medium text-[10px] text-information-base"
								title={`Admin override (automatic would be ${d.ageCap ?? "dynamic"})`}
							>
								· raised
							</span>
						) : null}
					</span>
				);
			},
		},
		{
			id: "sentToday",
			header: "Sent today",
			meta: { width: "minmax(130px,0.9fr)" },
			cell: ({ row }) => {
				const d = row.original;
				if (d.dailyCap === null) {
					return (
						<span className="text-text-sub-600 tabular-nums">
							{d.sentToday} sent
						</span>
					);
				}
				return (
					<span
						className={cn(
							"tabular-nums",
							isAtCap(d)
								? "font-semibold text-warning-base"
								: "text-text-strong-950",
						)}
					>
						{d.sentToday} / {d.dailyCap}
						<span className="ml-1 font-normal text-[11px] text-text-sub-600">
							· {d.remaining} left
						</span>
					</span>
				);
			},
		},
		{
			id: "verified",
			header: "Verified",
			meta: { width: "80px" },
			cell: ({ row }) => (
				<span className="text-text-sub-600">
					{row.original.systemVerified ? "Yes" : "No"}
				</span>
			),
		},
		{
			id: "created",
			header: "Created",
			meta: { width: "100px" },
			cell: ({ row }) => (
				<span className="text-[12px] text-text-sub-600 tabular-nums">
					{formatRelativeTime(row.original.createdAt)}
				</span>
			),
		},
	];
}

export function DomainsTab({
	data,
	mutate,
	onRequestCap,
	onRequestBlock,
}: {
	data: OrgDetail;
	mutate: OrgMutate;
	onRequestCap: (target: CapTarget) => void;
	/** Opens the disable-domain drawer with an empty reason. */
	onRequestBlock: (target: BlockTarget) => void;
}): ReactElement {
	const [busy, setBusy] = useState<
		Record<string, "verifying" | "enabling" | undefined>
	>({});
	const columns = useMemo(() => buildColumns(busy), [busy]);

	const setDomainBusy = (
		id: string,
		state: "verifying" | "enabling" | undefined,
	): void => setBusy((prev) => ({ ...prev, [id]: state }));

	const reverify = async (d: OrgDomain): Promise<void> => {
		try {
			setDomainBusy(d.id, "verifying");
			await adminPost(`/domains/${d.id}/verify`);
			toast.success(`Reverification started for ${d.domain}`);
			mutate();
		} catch {
			toast.error("Failed to start reverification");
		} finally {
			setDomainBusy(d.id, undefined);
		}
	};

	const enable = async (d: OrgDomain): Promise<void> => {
		try {
			setDomainBusy(d.id, "enabling");
			await adminPost(`/domains/${d.id}/unblock`);
			toast.success(`Sending re-enabled for ${d.domain}`);
			mutate();
		} catch {
			toast.error("Failed to re-enable domain");
		} finally {
			setDomainBusy(d.id, undefined);
		}
	};

	const rowActions = (d: OrgDomain): OverflowAction[] => [
		{
			id: "reverify",
			label: "Reverify DNS",
			icon: "rotate-cw",
			disabled: busy[d.id] === "verifying",
			onSelect: () => void reverify(d),
		},
		{
			id: "increase",
			label: "Increase daily cap",
			icon: "graph-up",
			onSelect: () =>
				onRequestCap({
					id: d.id,
					domain: d.domain,
					current: d.dailyCap,
					value: String(d.dailyCap ?? ""),
					reason: "",
				}),
		},
		d.sendingBlockedAt
			? {
					id: "enable",
					label: "Enable sending",
					icon: "play",
					disabled: busy[d.id] === "enabling",
					onSelect: () => void enable(d),
				}
			: {
					id: "disable",
					label: "Disable sending",
					icon: "slash",
					isDanger: true,
					onSelect: () => onRequestBlock({ id: d.id, domain: d.domain }),
				},
	];

	return (
		<TabSection
			title={`Domains (${data.domains.length})`}
			description="Sending domains attached to this org (age cap applies to all plans)"
		>
			<DataTable
				data={data.domains}
				columns={columns}
				getRowId={(d) => d.id}
				minWidth={960}
				isRowActive={(d) => isAtCap(d) || Boolean(busy[d.id])}
				renderRowActions={(d) => (
					<OverflowActionsMenu
						actions={rowActions(d)}
						label={`Actions for ${d.domain}`}
					/>
				)}
				empty={
					<EmptyState
						icon="globe"
						title="No domains"
						description="This organization hasn't added a sending domain."
					/>
				}
			/>
		</TabSection>
	);
}
