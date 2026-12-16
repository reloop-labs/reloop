"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import {
	type OverflowAction,
	OverflowActionsMenu,
} from "@fe/console/components/kit/overflow-actions-menu";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	formatDateTime,
	formatNumber,
	formatRelativeTime,
} from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useMemo } from "react";
import { isProPlan, planLabel } from "../plan";
import type { UserDetail, UserOrganization } from "../types";

export function OrganizationsTab({
	user,
	onConvert,
}: {
	user: UserDetail;
	onConvert: (orgId: string) => void;
}): React.JSX.Element {
	const router = useRouter();

	const columns = useMemo<ColumnDef<UserOrganization, unknown>[]>(
		() => [
			{
				id: "organization",
				header: "Organization",
				meta: { width: "minmax(200px,1.6fr)" },
				cell: ({ row }) => {
					const org = row.original;
					return (
						<div className="min-w-0">
							<Link
								href={`/organizations/${org.id}`}
								className="block truncate font-medium text-text-strong-950 hover:underline"
							>
								{org.name}
							</Link>
							<p className="truncate text-[12px] text-text-sub-600">
								{org.slug}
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
				id: "plan",
				header: "Plan",
				meta: { width: "100px" },
				cell: ({ row }) => (
					<StatusPill
						status={planLabel(row.original.planId)}
						tone={isProPlan(row.original.planId) ? "green" : "gray"}
					/>
				),
			},
			{
				id: "role",
				header: "Role",
				meta: { width: "130px" },
				cell: ({ row }) => (
					<span className="inline-flex items-center gap-1">
						<StatusPill status={row.original.role} />
						{row.original.id === user.activeOrganizationId ? (
							<span className="text-[11px] text-text-sub-600">active</span>
						) : null}
					</span>
				),
			},
			{
				id: "domains",
				header: "Domains",
				meta: { width: "80px" },
				cell: ({ row }) => (
					<span className="text-text-strong-950 tabular-nums">
						{row.original.domainCount}
					</span>
				),
			},
			{
				id: "credits",
				header: "Credits",
				meta: { width: "minmax(130px,1fr)" },
				cell: ({ row }) => {
					const org = row.original;
					return (
						<span className="text-text-strong-950 tabular-nums">
							{formatNumber(org.creditsRemaining)}
							{org.prepaidCredits ? (
								<span className="ml-1 text-[11px] text-text-sub-600">
									+ {formatNumber(org.prepaidCredits)} prepaid
								</span>
							) : null}
						</span>
					);
				},
			},
			{
				id: "joined",
				header: "Joined",
				meta: { width: "100px" },
				cell: ({ row }) => (
					<span
						className="text-[12px] text-text-sub-600 tabular-nums"
						title={formatDateTime(row.original.joinedAt)}
					>
						{formatRelativeTime(row.original.joinedAt)}
					</span>
				),
			},
		],
		[user.activeOrganizationId],
	);

	const rowActions = (org: UserOrganization): OverflowAction[] => [
		{
			id: "hub",
			label: "Open org hub",
			icon: "arrow-right",
			onSelect: () => router.push(`/organizations/${org.id}`),
		},
		...(isProPlan(org.planId)
			? []
			: [
					{
						id: "to-pro",
						label: "Convert to Pro",
						icon: "rocket",
						onSelect: () => onConvert(org.id),
					},
				]),
		{
			id: "ledger",
			label: "Credits ledger",
			icon: "invoice",
			onSelect: () => router.push(`/credits?organizationId=${org.id}`),
		},
		{
			id: "fails",
			label: "Failed emails",
			icon: "alert-circle",
			onSelect: () =>
				router.push(`/emails?organizationId=${org.id}&status=failed`),
		},
	];

	return (
		<div className="space-y-3">
			<div>
				<h2 className="font-medium text-[13px] text-text-strong-950">
					Organizations ({user.organizations.length})
				</h2>
				<p className="text-[12px] text-text-sub-600">
					Full membership map: open any hub end-to-end
				</p>
			</div>
			<DataTable
				data={user.organizations}
				columns={columns}
				getRowId={(org) => org.memberId}
				getRowHref={(org) => `/organizations/${org.id}`}
				renderRowActions={(org) => (
					<OverflowActionsMenu
						actions={rowActions(org)}
						label={`Actions for ${org.name}`}
					/>
				)}
				empty={
					<EmptyState
						icon="modules"
						title="No organizations"
						description="This user is not a member of any organization."
					/>
				}
			/>
		</div>
	);
}
