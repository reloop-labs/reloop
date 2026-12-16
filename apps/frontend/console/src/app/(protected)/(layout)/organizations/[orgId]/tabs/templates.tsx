"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import type { ReactElement } from "react";
import { TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

type Template = OrgDetail["templates"][number];

const columns: ColumnDef<Template, unknown>[] = [
	{
		id: "name",
		header: "Name",
		meta: { width: "minmax(180px,1.2fr)" },
		cell: ({ row }) => (
			<span className="block truncate font-medium text-text-strong-950">
				{row.original.name}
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
		id: "subject",
		header: "Subject",
		meta: { width: "minmax(180px,1.4fr)" },
		cell: ({ row }) => (
			<span
				className="block truncate text-text-sub-600"
				title={row.original.subject ?? undefined}
			>
				{row.original.subject || "-"}
			</span>
		),
	},
	{
		id: "from",
		header: "From",
		meta: { width: "minmax(160px,1fr)" },
		cell: ({ row }) => (
			<span className="block truncate text-text-sub-600">
				{row.original.fromEmail || "-"}
			</span>
		),
	},
	{
		id: "version",
		header: "Version",
		meta: { width: "80px" },
		cell: ({ row }) => (
			<span className="text-text-strong-950 tabular-nums">
				v{row.original.currentVersion}
			</span>
		),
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

export function TemplatesTab({ data }: { data: OrgDetail }): ReactElement {
	return (
		<TabSection
			title={`Templates (${data.templates.length})`}
			description="Email templates in this organization"
		>
			<DataTable
				data={data.templates}
				columns={columns}
				getRowId={(t) => t.id}
				empty={
					<EmptyState
						icon="file-code"
						title="No templates"
						description="This organization hasn't created any templates."
					/>
				}
			/>
		</TabSection>
	);
}
