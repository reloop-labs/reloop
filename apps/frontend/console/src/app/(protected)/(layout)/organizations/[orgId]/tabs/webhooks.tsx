"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import type { ReactElement } from "react";
import { TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

type Webhook = OrgDetail["webhooks"][number];

const columns: ColumnDef<Webhook, unknown>[] = [
	{
		id: "name",
		header: "Name",
		meta: { width: "minmax(160px,1fr)" },
		cell: ({ row }) => (
			<span className="block truncate font-medium text-text-strong-950">
				{row.original.name}
			</span>
		),
	},
	{
		id: "url",
		header: "URL",
		meta: { width: "minmax(240px,2fr)" },
		cell: ({ row }) => (
			<span
				className="block truncate font-mono text-[12px] text-text-sub-600"
				title={row.original.url}
			>
				{row.original.url}
			</span>
		),
	},
	{
		id: "status",
		header: "Status",
		meta: { width: "110px" },
		cell: ({ row }) => <StatusPill status={row.original.status} />,
	},
	{
		id: "updated",
		header: "Updated",
		meta: { width: "110px" },
		cell: ({ row }) => (
			<span className="text-[12px] text-text-sub-600 tabular-nums">
				{formatRelativeTime(row.original.updatedAt)}
			</span>
		),
	},
];

export function WebhooksTab({ data }: { data: OrgDetail }): ReactElement {
	return (
		<TabSection
			title={`Webhooks (${data.webhooks.length})`}
			description="Delivery event endpoints"
		>
			<DataTable
				data={data.webhooks}
				columns={columns}
				getRowId={(w) => w.id}
				minWidth={720}
				empty={
					<EmptyState
						icon="webhook"
						title="No webhooks"
						description="This organization hasn't registered any endpoints."
					/>
				}
			/>
		</TabSection>
	);
}
