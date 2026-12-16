"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { OverflowActionsMenu } from "@fe/console/components/kit/overflow-actions-menu";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import type { ReactElement } from "react";
import { TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

type Member = OrgDetail["members"][number];

const columns: ColumnDef<Member, unknown>[] = [
	{
		id: "user",
		header: "User",
		meta: { width: "minmax(240px,1.6fr)", skeleton: "h-4 w-40" },
		cell: ({ row }) => (
			<div className="min-w-0">
				<Link
					href={`/users/${row.original.userId}`}
					className="block truncate font-medium text-text-strong-950 hover:underline"
				>
					{row.original.userName}
				</Link>
				<p className="truncate text-[12px] text-text-sub-600">
					{row.original.userEmail}
				</p>
			</div>
		),
	},
	{
		id: "role",
		header: "Org role",
		meta: { width: "120px" },
		cell: ({ row }) => <StatusPill status={row.original.role} />,
	},
	{
		id: "platform",
		header: "Platform",
		meta: { width: "130px" },
		cell: ({ row }) => <StatusPill status={row.original.userRole} />,
	},
	{
		id: "status",
		header: "Status",
		meta: { width: "110px" },
		cell: ({ row }) => (
			<StatusPill status={row.original.userBanned ? "banned" : "active"} />
		),
	},
	{
		id: "joined",
		header: "Joined",
		meta: { width: "110px" },
		cell: ({ row }) => (
			<span
				className="text-[12px] text-text-sub-600 tabular-nums"
				title={row.original.createdAt}
			>
				{formatRelativeTime(row.original.createdAt)}
			</span>
		),
	},
];

export function MembersTab({ data }: { data: OrgDetail }): ReactElement {
	const router = useRouter();
	return (
		<TabSection
			title={`Members (${data.members.length})`}
			description="Everyone with access to this organization"
		>
			<DataTable
				data={data.members}
				columns={columns}
				getRowId={(m) => m.id}
				minWidth={760}
				getRowHref={(m) => `/users/${m.userId}`}
				renderRowActions={(m) => (
					<OverflowActionsMenu
						label={`Actions for ${m.userName}`}
						actions={[
							{
								id: "open",
								label: "Open hub",
								icon: "arrow-right",
								onSelect: () => router.push(`/users/${m.userId}`),
							},
						]}
					/>
				)}
				empty={
					<EmptyState
						icon="users"
						title="No members"
						description="Nobody has joined this organization yet."
					/>
				}
			/>
		</TabSection>
	);
}
