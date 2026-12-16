"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import type { ReactElement } from "react";
import { TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

type Thread = OrgDetail["supportConversations"][number];

const columns: ColumnDef<Thread, unknown>[] = [
	{
		id: "status",
		header: "Status",
		meta: { width: "90px" },
		cell: ({ row }) => <StatusPill status={row.original.status} />,
	},
	{
		id: "user",
		header: "User",
		meta: { width: "minmax(180px,1fr)" },
		cell: ({ row }) => (
			<span className="block truncate text-text-sub-600">
				{row.original.userEmail || row.original.userName || row.original.userId}
			</span>
		),
	},
	{
		id: "preview",
		header: "Last message",
		meta: { width: "minmax(240px,2fr)" },
		cell: ({ row }) => (
			<Link
				href={`/support?c=${row.original.id}`}
				className="block truncate text-text-strong-950 hover:underline"
			>
				{row.original.lastMessagePreview || "No preview"}
			</Link>
		),
	},
	{
		id: "when",
		header: "Updated",
		meta: { width: "110px" },
		cell: ({ row }) => (
			<span
				className="text-[12px] text-text-sub-600 tabular-nums"
				title={row.original.lastMessageAt}
			>
				{formatRelativeTime(row.original.lastMessageAt)}
			</span>
		),
	},
];

export function SupportTab({ data }: { data: OrgDetail }): ReactElement {
	return (
		<TabSection
			title={`Support (${data.supportConversations.length})`}
			description="Threads linked to this organization"
		>
			<DataTable
				data={data.supportConversations}
				columns={columns}
				getRowId={(t) => t.id}
				getRowHref={(t) => `/support?c=${t.id}`}
				minWidth={720}
				empty={
					<EmptyState
						icon="headset"
						title="No support threads"
						description="Nobody from this organization has opened a support thread."
					/>
				}
			/>
		</TabSection>
	);
}
