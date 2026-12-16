"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { DataTable } from "@fe/console/components/kit/data-table";
import { FilterChip } from "@fe/console/components/kit/filter-chip";
import { OrgSearchPicker } from "@fe/console/components/kit/org-search-picker";
import {
	type OverflowAction,
	OverflowActionsMenu,
} from "@fe/console/components/kit/overflow-actions-menu";
import {
	CountChip,
	PageContainer,
	PageHeader,
} from "@fe/console/components/kit/page-header";
import { EmptyState, ErrorState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	RefreshButton,
	Toolbar,
	ToolbarSearch,
} from "@fe/console/components/kit/toolbar";
import { useNotifyIpOwner } from "@fe/console/components/notify-ip-owner-button";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import {
	ActionKbd,
	actionKbdOnSolidClassName,
} from "@fe/console/components/shell/keyboard-shortcuts-reveal";
import {
	adminErrorMessage,
	adminGet,
	adminPatch,
	adminPost,
} from "@fe/console/lib/admin-api";
import * as Button from "@reloop/ui/button";
import * as FancyButton from "@reloop/ui/fancy-button";
import { Icon } from "@reloop/ui/icon";
import * as Input from "@reloop/ui/input";
import * as SegmentedControl from "@reloop/ui/segmented-control";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { toast } from "sonner";
import useSWR from "swr";

type WarmupView = {
	status: string;
	day: number;
	dailyCap: number | null;
	sentToday: number;
};

type SendingIpItem = {
	id: string;
	address: string;
	hostname: string;
	kind: "shared" | "dedicated";
	status: string;
	notes: string | null;
	createdAt: string;
	assignment: {
		id: string;
		organizationId: string;
		organizationName: string | null;
		isPrimary: boolean;
		assignedAt: string;
		warmup: WarmupView | null;
	} | null;
};

type SendingIpsResponse = { items: SendingIpItem[]; total: number };

const KIND_OPTIONS = [
	{ label: "Dedicated", value: "dedicated" },
	{ label: "Shared", value: "shared" },
];

const STATUS_OPTIONS = [
	{ label: "Active", value: "active" },
	{ label: "Disabled", value: "disabled" },
	{ label: "Retired", value: "retired" },
];

function warmupLabel(warmup: WarmupView | null): string {
	if (!warmup) return "-";
	if (warmup.status === "completed") return "Warmed";
	if (warmup.status === "paused") return "Paused";
	if (warmup.status === "pending") return "Scheduled";
	if (warmup.status === "active") return `Day ${warmup.day} of 42`;
	return warmup.status;
}

const columns: ColumnDef<SendingIpItem, unknown>[] = [
	{
		id: "address",
		header: "Address",
		meta: { width: "minmax(150px,1fr)", skeleton: "h-4 w-28" },
		cell: ({ row }) => (
			<span className="font-medium font-mono text-[13px] text-text-strong-950">
				{row.original.address}
			</span>
		),
	},
	{
		id: "hostname",
		header: "Hostname",
		meta: { width: "minmax(170px,1.2fr)", skeleton: "h-4 w-32" },
		cell: ({ row }) => (
			<span className="block truncate text-text-sub-600">
				{row.original.hostname}
			</span>
		),
	},
	{
		id: "kind",
		header: "Kind",
		meta: { width: "110px", skeleton: "h-5 w-16 rounded-full" },
		cell: ({ row }) => <StatusPill status={row.original.kind} />,
	},
	{
		id: "status",
		header: "Status",
		meta: { width: "100px", skeleton: "h-5 w-14 rounded-full" },
		cell: ({ row }) => <StatusPill status={row.original.status} />,
	},
	{
		id: "organization",
		header: "Organization",
		meta: { width: "minmax(160px,1.2fr)", skeleton: "h-4 w-28" },
		cell: ({ row }) => {
			const assignment = row.original.assignment;
			return assignment ? (
				<Link
					href={`/organizations/${assignment.organizationId}`}
					className="block truncate font-medium text-text-strong-950 hover:underline"
				>
					{assignment.organizationName || assignment.organizationId}
				</Link>
			) : (
				<span className="text-text-soft-400">Unassigned</span>
			);
		},
	},
	{
		id: "warmup",
		header: "Warmup",
		meta: { width: "130px", skeleton: "h-5 w-20 rounded-full" },
		cell: ({ row }) => {
			const warmup = row.original.assignment?.warmup ?? null;
			return warmup ? (
				<StatusPill
					status={warmupLabel(warmup)}
					tone={
						warmup.status === "completed"
							? "green"
							: warmup.status === "paused"
								? "gray"
								: "blue"
					}
				/>
			) : (
				<span className="text-text-soft-400">-</span>
			);
		},
	},
];

export default function SendingIpsPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [kind, setKind] = useQueryState("kind", parseAsString.withDefault(""));
	const [status, setStatus] = useQueryState(
		"status",
		parseAsString.withDefault(""),
	);
	const [registerOpen, setRegisterOpen] = useState(false);
	const [address, setAddress] = useState("");
	const [hostname, setHostname] = useState("");
	const [registerKind, setRegisterKind] = useState<"dedicated" | "shared">(
		"dedicated",
	);
	const [notes, setNotes] = useState("");
	const [assignTarget, setAssignTarget] = useState<SendingIpItem | null>(null);
	const [unassignTarget, setUnassignTarget] = useState<SendingIpItem | null>(
		null,
	);
	const [selectedOrg, setSelectedOrg] = useState<{
		id: string;
		name: string;
	} | null>(null);
	const { notify, sendingId } = useNotifyIpOwner();

	const { data, error, isLoading, mutate } = useSWR<SendingIpsResponse>(
		["/sending-ips", q, kind, status],
		() =>
			adminGet<SendingIpsResponse>("/sending-ips", {
				q: q || undefined,
				kind: kind || undefined,
				status: status || undefined,
				limit: 200,
			}),
		{ keepPreviousData: true },
	);

	const setIpKind = useCallback(
		async (ip: SendingIpItem, next: "shared" | "dedicated") => {
			try {
				await adminPatch(`/sending-ips/${ip.id}`, { kind: next });
				toast.success(`${ip.address} is now ${next}`);
				void mutate();
			} catch (err) {
				toast.error(adminErrorMessage(err));
			}
		},
		[mutate],
	);

	const isFiltered = Boolean(q || kind || status);
	const clearFilters = useCallback(() => {
		void setQ(null);
		void setKind(null);
		void setStatus(null);
	}, [setKind, setQ, setStatus]);

	const openRegister = useCallback(() => {
		setAssignTarget(null);
		setUnassignTarget(null);
		setRegisterOpen(true);
	}, []);

	useHotkeys(
		"c",
		(e) => {
			e.preventDefault();
			openRegister();
		},
		{ enableOnFormTags: false, preventDefault: true },
	);

	const closeAssign = useCallback(() => {
		setAssignTarget(null);
		setSelectedOrg(null);
	}, []);

	const rowActions = useCallback(
		(ip: SendingIpItem): OverflowAction[] => {
			const actions: OverflowAction[] = [];
			const isDedicatedActive =
				ip.kind === "dedicated" && ip.status === "active";
			if (isDedicatedActive && ip.assignment) {
				actions.push({
					id: "notify",
					label: sendingId === ip.id ? "Notifying…" : "Notify owner",
					icon: "mail-send",
					disabled: sendingId === ip.id,
					onSelect: () => void notify(ip.id),
				});
			}
			if (isDedicatedActive && !ip.assignment) {
				actions.push(
					{
						id: "assign",
						label: "Assign to organization",
						icon: "user-plus",
						onSelect: () => {
							setRegisterOpen(false);
							setUnassignTarget(null);
							setSelectedOrg(null);
							setAssignTarget(ip);
						},
					},
					{
						id: "make-shared",
						label: "Make shared",
						icon: "users",
						onSelect: () => void setIpKind(ip, "shared"),
					},
				);
			}
			if (ip.kind === "shared") {
				actions.push({
					id: "make-dedicated",
					label: "Make dedicated",
					icon: "dedicated-ip",
					onSelect: () => void setIpKind(ip, "dedicated"),
				});
			}
			if (ip.assignment) {
				const orgId = ip.assignment.organizationId;
				actions.push({
					id: "open-org",
					label: "Open organization",
					icon: "arrow-right",
					onSelect: () => router.push(`/organizations/${orgId}`),
				});
			}
			actions.push({
				id: "copy",
				label: "Copy address",
				icon: "copy",
				onSelect: () => {
					void navigator.clipboard
						.writeText(ip.address)
						.then(() => toast.success("Address copied"))
						.catch(() => toast.error("Could not copy"));
				},
			});
			if (isDedicatedActive && ip.assignment) {
				actions.push({
					id: "unassign",
					label: "Unassign",
					icon: "user-minus",
					isDanger: true,
					onSelect: () => {
						setRegisterOpen(false);
						closeAssign();
						setUnassignTarget(ip);
					},
				});
			}
			return actions;
		},
		[closeAssign, notify, router, sendingId, setIpKind],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "sending-ips-register",
				label: "Register sending IP",
				icon: "plus",
				shortcut: { label: "C", keys: ["c"] },
				onSelect: openRegister,
			},
			{
				id: "sending-ips-dedicated",
				label: "Show dedicated IPs",
				icon: "dedicated-ip",
				onSelect: () => void setKind("dedicated"),
			},
			{
				id: "sending-ips-shared",
				label: "Show shared pool",
				icon: "users",
				onSelect: () => void setKind("shared"),
			},
			{
				id: "sending-ips-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, openRegister, setKind],
	);
	useRegisterCommandActions("sending-ips", "Sending IPs", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Sending IPs"
				meta={
					data ? (
						<CountChip>{data.total.toLocaleString()} in inventory</CountChip>
					) : null
				}
				description="Register platform IPs, then assign dedicated addresses to a paid organization. Warmup starts on assign."
				actions={
					<FancyButton.Root
						type="button"
						variant="neutral"
						size="small"
						onClick={openRegister}
						className="gap-1.5 rounded-xl"
						aria-keyshortcuts="c"
					>
						<Icon name="plus" className="h-4 w-4" />
						Register IP
						<ActionKbd className={actionKbdOnSolidClassName}>C</ActionKbd>
					</FancyButton.Root>
				}
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload the IP inventory from the server."
					/>
				}
			>
				<ToolbarSearch
					placeholder="Address or hostname…"
					ariaLabel="Search sending IPs"
				/>
				<FilterChip
					title="Kind"
					multiple={false}
					options={KIND_OPTIONS}
					selectedValues={kind ? [kind] : []}
					onSelectedValuesChange={(values) => void setKind(values[0] ?? null)}
				/>
				<FilterChip
					title="Status"
					multiple={false}
					options={STATUS_OPTIONS}
					selectedValues={status ? [status] : []}
					onSelectedValuesChange={(values) => void setStatus(values[0] ?? null)}
				/>
			</Toolbar>

			{registerOpen ? (
				<ActionDrawer
					open
					title="Register a sending IP"
					description="Dedicated IPs can be assigned to one organization. Shared IPs stay in the pool."
					confirmLabel="Register"
					onClose={() => setRegisterOpen(false)}
					onConfirm={async () => {
						try {
							await adminPost("/sending-ips", {
								address: address.trim(),
								hostname: hostname.trim(),
								kind: registerKind,
								notes: notes.trim() || null,
							});
							toast.success(`Registered ${address.trim()}`);
							setRegisterOpen(false);
							setAddress("");
							setHostname("");
							setNotes("");
							void mutate();
						} catch (err) {
							toast.error(adminErrorMessage(err));
							throw err;
						}
					}}
				>
					<div className="grid gap-2 sm:grid-cols-2">
						<Input.Root size="small" className="rounded-xl">
							<Input.Wrapper>
								<Input.Input
									aria-label="IP address"
									value={address}
									onChange={(e) => setAddress(e.target.value)}
									placeholder="203.0.113.10"
									className="font-mono"
								/>
							</Input.Wrapper>
						</Input.Root>
						<Input.Root size="small" className="rounded-xl">
							<Input.Wrapper>
								<Input.Input
									aria-label="Hostname"
									value={hostname}
									onChange={(e) => setHostname(e.target.value)}
									placeholder="mta1.reloop.sh"
								/>
							</Input.Wrapper>
						</Input.Root>
						<SegmentedControl.Root
							value={registerKind}
							onValueChange={(v) =>
								setRegisterKind(v === "shared" ? "shared" : "dedicated")
							}
						>
							<SegmentedControl.List
								aria-label="IP kind"
								className="h-9 rounded-xl dark:bg-white/[0.06]"
							>
								<SegmentedControl.Trigger
									value="dedicated"
									className="cursor-pointer px-2.5 text-xs"
								>
									Dedicated
								</SegmentedControl.Trigger>
								<SegmentedControl.Trigger
									value="shared"
									className="cursor-pointer px-2.5 text-xs"
								>
									Shared pool
								</SegmentedControl.Trigger>
							</SegmentedControl.List>
						</SegmentedControl.Root>
						<Input.Root size="small" className="rounded-xl">
							<Input.Wrapper>
								<Input.Input
									aria-label="Notes"
									value={notes}
									onChange={(e) => setNotes(e.target.value)}
									placeholder="Notes (optional)"
								/>
							</Input.Wrapper>
						</Input.Root>
					</div>
				</ActionDrawer>
			) : null}

			{assignTarget ? (
				<ActionDrawer
					open
					title={`Assign ${assignTarget.address}`}
					description="The organization must have dedicated IP entitlement (Startup/Enterprise, or a plan grant). Warmup starts immediately."
					confirmLabel="Assign and start warmup"
					onClose={closeAssign}
					onConfirm={async () => {
						if (!selectedOrg) {
							toast.error("Pick an organization");
							throw new Error("no org");
						}
						try {
							await adminPost(`/sending-ips/${assignTarget.id}/assign`, {
								organizationId: selectedOrg.id,
								startWarmup: true,
							});
							toast.success(`Assigned to ${selectedOrg.name}`);
							closeAssign();
							void mutate();
						} catch (err) {
							toast.error(adminErrorMessage(err));
							throw err;
						}
					}}
				>
					<OrgSearchPicker
						swrKey="sending-ip-org-search"
						placeholder="Search organization name or slug"
						selectedLabel={selectedOrg?.name ?? null}
						onSelect={(org) => setSelectedOrg({ id: org.id, name: org.name })}
						onClearSelection={() => setSelectedOrg(null)}
					/>
				</ActionDrawer>
			) : null}

			{unassignTarget ? (
				<ActionDrawer
					open
					title={`Unassign ${unassignTarget.address}?`}
					description={
						unassignTarget.assignment?.organizationName
							? `This releases the IP from ${unassignTarget.assignment.organizationName} and aborts warmup.`
							: "This releases the IP and aborts warmup."
					}
					confirmLabel="Unassign"
					destructive
					onClose={() => setUnassignTarget(null)}
					onConfirm={async () => {
						try {
							await adminPost(`/sending-ips/${unassignTarget.id}/unassign`);
							toast.success("IP unassigned");
							setUnassignTarget(null);
							void mutate();
						} catch (err) {
							toast.error(adminErrorMessage(err));
							throw err;
						}
					}}
				/>
			) : null}

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load sending IPs"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(ip) => ip.id}
					isLoading={isLoading}
					loadingRows={6}
					isRowActive={(ip) =>
						ip.id === assignTarget?.id || ip.id === unassignTarget?.id
					}
					renderRowActions={(ip) => (
						<OverflowActionsMenu
							actions={rowActions(ip)}
							label={`Actions for ${ip.address}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "dedicated-ip"}
							title={isFiltered ? "No IPs found" : "No sending IPs yet"}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Register a platform IP to start building the inventory."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
							action={
								<Button.Root
									variant="neutral"
									mode="stroke"
									size="small"
									onClick={openRegister}
									className="gap-1.5 rounded-xl"
								>
									<Icon name="plus" className="h-4 w-4 text-text-sub-600" />
									Register IP
								</Button.Root>
							}
						/>
					}
				/>
			)}
		</PageContainer>
	);
}
