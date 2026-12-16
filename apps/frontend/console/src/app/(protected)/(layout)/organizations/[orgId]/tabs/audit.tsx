"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState } from "@fe/console/components/kit/states";
import { isSystemActor, SYSTEM_ACTOR_LABEL } from "@fe/console/lib/audit-actor";
import { formatRelativeTime, truncateId } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import type { ReactElement } from "react";
import { SectionLink, TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

type AuditRow = OrgDetail["recentAudit"][number];

const columns: ColumnDef<AuditRow, unknown>[] = [
	{
		id: "when",
		header: "When",
		meta: { width: "110px" },
		cell: ({ row }) => (
			<span
				className="whitespace-nowrap text-[12px] text-text-sub-600 tabular-nums"
				title={row.original.createdAt}
			>
				{formatRelativeTime(row.original.createdAt)}
			</span>
		),
	},
	{
		id: "actor",
		header: "Actor",
		meta: { width: "minmax(180px,1.2fr)" },
		cell: ({ row }) => (
			<span className="block truncate text-text-strong-950">
				{isSystemActor(row.original.actorUserId)
					? SYSTEM_ACTOR_LABEL
					: row.original.actorEmail ||
						row.original.actorName ||
						row.original.actorUserId}
			</span>
		),
	},
	{
		id: "action",
		header: "Action",
		meta: { width: "minmax(180px,1.2fr)" },
		cell: ({ row }) => (
			<span className="block truncate font-medium font-mono text-[12px] text-text-strong-950">
				{row.original.action}
			</span>
		),
	},
	{
		id: "resource",
		header: "Resource",
		meta: { width: "minmax(160px,1fr)" },
		cell: ({ row }) => (
			<span className="block truncate text-text-sub-600">
				{row.original.resourceType}
				{row.original.resourceId
					? ` · ${truncateId(row.original.resourceId)}`
					: ""}
			</span>
		),
	},
];

export function AuditTab({ data }: { data: OrgDetail }): ReactElement {
	return (
		<TabSection
			title="Admin audit for this org"
			description="Privileged actions that touched this organization"
			actions={<SectionLink href="/audit">Full audit log</SectionLink>}
		>
			<DataTable
				data={data.recentAudit}
				columns={columns}
				getRowId={(r) => r.id}
				minWidth={720}
				empty={
					<EmptyState
						icon="audit"
						title="No admin activity"
						description="No privileged actions have touched this organization yet."
					/>
				}
			/>
		</TabSection>
	);
}
