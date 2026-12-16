"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState, ErrorState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { NotifyIpOwnerButton } from "@fe/console/components/notify-ip-owner-button";
import {
	adminErrorMessage,
	adminGet,
	adminPost,
} from "@fe/console/lib/admin-api";
import { formatRelativeTime } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import type { ColumnDef } from "@tanstack/react-table";
import { type ReactElement, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";
import { SectionLink, TabSection } from "./components/tab-section";

type WarmupView = {
	status: string;
	day: number;
};

type SendingIpItem = {
	id: string;
	address: string;
	hostname: string;
	kind: string;
	status: string;
	assignment: {
		isPrimary: boolean;
		assignedAt: string;
		warmup: WarmupView | null;
	} | null;
};

type OrgSendingIps = {
	organizationId: string;
	dedicatedIpCount: number;
	assignedCount: number;
	items: SendingIpItem[];
};

type InventoryResponse = { items: SendingIpItem[]; total: number };

function warmupLabel(warmup: WarmupView | null): string {
	if (!warmup) return "-";
	if (warmup.status === "completed") return "Warmed";
	if (warmup.status === "paused") return "Paused";
	if (warmup.status === "pending") return "Scheduled";
	if (warmup.status === "active") return `Day ${warmup.day} of 42`;
	return warmup.status;
}

function warmupTone(warmup: WarmupView | null): "green" | "gray" | "blue" {
	if (warmup?.status === "completed") return "green";
	if (warmup?.status === "paused") return "gray";
	return "blue";
}

function buildColumns(
	onUnassign: (ip: SendingIpItem) => void,
): ColumnDef<SendingIpItem, unknown>[] {
	return [
		{
			id: "address",
			header: "Address",
			meta: { width: "minmax(160px,1fr)", skeleton: "h-4 w-28" },
			cell: ({ row }) => (
				<span className="font-medium font-mono text-[13px] text-text-strong-950">
					{row.original.address}
					{row.original.assignment?.isPrimary ? (
						<span className="ml-2 font-sans text-[11px] text-text-soft-400">
							primary
						</span>
					) : null}
				</span>
			),
		},
		{
			id: "hostname",
			header: "Hostname",
			meta: { width: "minmax(180px,1.2fr)", skeleton: "h-4 w-36" },
			cell: ({ row }) => (
				<span className="block truncate text-text-sub-600">
					{row.original.hostname}
				</span>
			),
		},
		{
			id: "warmup",
			header: "Warmup",
			meta: { width: "130px", skeleton: "h-5 w-20 rounded-full" },
			cell: ({ row }) => {
				const warmup = row.original.assignment?.warmup ?? null;
				return (
					<StatusPill status={warmupLabel(warmup)} tone={warmupTone(warmup)} />
				);
			},
		},
		{
			id: "assigned",
			header: "Assigned",
			meta: { width: "110px", skeleton: "h-4 w-16" },
			cell: ({ row }) => (
				<span className="text-[12px] text-text-sub-600 tabular-nums">
					{formatRelativeTime(row.original.assignment?.assignedAt ?? null)}
				</span>
			),
		},
		{
			id: "actions",
			header: "",
			meta: { width: "minmax(200px,auto)", skeleton: "h-7 w-24 rounded-lg" },
			cell: ({ row }) => (
				<div className="flex items-center justify-end gap-2">
					<NotifyIpOwnerButton sendingIpId={row.original.id} />
					<Button.Root
						type="button"
						size="xsmall"
						variant="neutral"
						mode="stroke"
						onClick={() => onUnassign(row.original)}
					>
						Unassign
					</Button.Root>
				</div>
			),
		},
	];
}

export function OrgSendingIps({
	organizationId,
	organizationName,
}: {
	organizationId: string;
	organizationName: string;
}): ReactElement {
	const [assignOpen, setAssignOpen] = useState(false);
	const [unassignId, setUnassignId] = useState<string | null>(null);
	const [pickId, setPickId] = useState("");

	const { data, error, isLoading, mutate } = useSWR<OrgSendingIps>(
		`/organizations/${organizationId}/sending-ips`,
		() =>
			adminGet<OrgSendingIps>(`/organizations/${organizationId}/sending-ips`),
	);

	const { data: available, isLoading: availableLoading } =
		useSWR<InventoryResponse>(
			assignOpen ? ["/sending-ips", "available"] : null,
			() =>
				adminGet<InventoryResponse>("/sending-ips", {
					kind: "dedicated",
					status: "active",
					assigned: false,
					limit: 200,
				}),
		);

	const availableItems = available?.items ?? [];
	const columns = useMemo(() => buildColumns((ip) => setUnassignId(ip.id)), []);
	const unassignIp = data?.items.find((ip) => ip.id === unassignId);

	return (
		<TabSection
			title="Dedicated IPs"
			description={`Plan includes ${data?.dedicatedIpCount ?? "-"} · ${data?.assignedCount ?? 0} assigned. Register addresses on Sending IPs, then assign here.`}
			actions={
				<>
					<SectionLink href="/sending-ips">Inventory</SectionLink>
					<Button.Root
						type="button"
						size="small"
						variant="neutral"
						mode="filled"
						className="gap-1.5 rounded-xl"
						onClick={() => setAssignOpen(true)}
					>
						<Icon name="plus" className="h-4 w-4" />
						Assign IP
					</Button.Root>
				</>
			}
		>
			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load dedicated IPs"
						description={adminErrorMessage(error)}
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(ip) => ip.id}
					isLoading={isLoading}
					loadingRows={2}
					minWidth={820}
					isRowActive={(ip) => ip.id === unassignId}
					empty={
						<EmptyState
							icon="dedicated-ip"
							title="No dedicated IPs"
							description="Assign an address from the Sending IPs inventory."
						/>
					}
				/>
			)}

			<ActionDrawer
				open={assignOpen}
				onClose={() => {
					setAssignOpen(false);
					setPickId("");
				}}
				title={`Assign a dedicated IP to ${organizationName}`}
				description="Warmup starts on assign. The org must have remaining dedicated IP entitlement."
				confirmLabel="Assign and start warmup"
				onConfirm={async () => {
					if (!pickId) {
						toast.error("Pick an IP from inventory");
						throw new Error("no ip");
					}
					try {
						await adminPost(`/sending-ips/${pickId}/assign`, {
							organizationId,
							startWarmup: true,
						});
						toast.success("Dedicated IP assigned");
						setAssignOpen(false);
						setPickId("");
						mutate();
					} catch (error) {
						toast.error(adminErrorMessage(error));
						throw error;
					}
				}}
			>
				{availableLoading && !available ? (
					<p className="text-[12px] text-text-sub-600">Loading inventory…</p>
				) : availableItems.length === 0 ? (
					<p className="rounded-xl bg-bg-weak-50 px-3 py-2.5 text-[12px] text-text-sub-600 dark:bg-white/[0.04]">
						No unassigned dedicated IPs. Register one on the Sending IPs page
						first.
					</p>
				) : (
					<label className="block space-y-1.5">
						<span className="font-medium text-[12px] text-text-strong-950">
							IP address
						</span>
						<select
							className="h-10 w-full rounded-xl border border-stroke-soft-200 bg-bg-white-0 px-3 text-[13px] text-text-strong-950 outline-none focus:border-text-strong-950 dark:border-stroke-soft-100/40 dark:bg-black"
							value={pickId}
							onChange={(e) => setPickId(e.target.value)}
						>
							<option value="">Select an IP…</option>
							{availableItems.map((ip) => (
								<option key={ip.id} value={ip.id}>
									{ip.address} · {ip.hostname}
								</option>
							))}
						</select>
					</label>
				)}
			</ActionDrawer>

			<ActionDrawer
				open={Boolean(unassignId)}
				onClose={() => setUnassignId(null)}
				title={
					unassignIp ? `Unassign ${unassignIp.address}?` : "Unassign this IP?"
				}
				description="The address returns to inventory and warmup is aborted."
				confirmLabel="Unassign"
				destructive
				onConfirm={async () => {
					if (!unassignId) return;
					try {
						await adminPost(`/sending-ips/${unassignId}/unassign`);
						toast.success("IP unassigned");
						setUnassignId(null);
						mutate();
					} catch (error) {
						toast.error(adminErrorMessage(error));
						throw error;
					}
				}}
			/>
		</TabSection>
	);
}
