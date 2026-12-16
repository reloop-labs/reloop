"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	formatNumber,
	formatRelativeTime,
	truncateId,
} from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import type { ReactElement } from "react";
import { TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

type ApiKey = OrgDetail["apiKeys"][number];

const columns: ColumnDef<ApiKey, unknown>[] = [
	{
		id: "name",
		header: "Name",
		meta: { width: "minmax(160px,1.2fr)" },
		cell: ({ row }) => (
			<span className="block truncate font-medium text-text-strong-950">
				{row.original.name || "-"}
			</span>
		),
	},
	{
		id: "prefix",
		header: "Prefix",
		meta: { width: "140px" },
		cell: ({ row }) => (
			<span className="block truncate font-mono text-[12px] text-text-sub-600">
				{row.original.prefix ||
					row.original.start ||
					truncateId(row.original.id, 12)}
			</span>
		),
	},
	{
		id: "owner",
		header: "Owner",
		meta: { width: "minmax(180px,1.2fr)" },
		cell: ({ row }) => (
			<Link
				href={`/users/${row.original.userId}`}
				className="block truncate text-text-strong-950 hover:underline"
			>
				{row.original.userEmail}
			</Link>
		),
	},
	{
		id: "enabled",
		header: "Enabled",
		meta: { width: "100px" },
		cell: ({ row }) => (
			<StatusPill status={row.original.enabled ? "enabled" : "disabled"} />
		),
	},
	{
		id: "requests",
		header: "Requests",
		meta: { width: "100px" },
		cell: ({ row }) => (
			<span className="text-text-strong-950 tabular-nums">
				{formatNumber(row.original.requestCount)}
			</span>
		),
	},
	{
		id: "lastUsed",
		header: "Last used",
		meta: { width: "110px" },
		cell: ({ row }) => (
			<span className="text-[12px] text-text-sub-600 tabular-nums">
				{formatRelativeTime(row.original.lastRequest)}
			</span>
		),
	},
	{
		id: "created",
		header: "Created",
		meta: { width: "110px" },
		cell: ({ row }) => (
			<span className="text-[12px] text-text-sub-600 tabular-nums">
				{formatRelativeTime(row.original.createdAt)}
			</span>
		),
	},
];

export function ApiKeysTab({ data }: { data: OrgDetail }): ReactElement {
	return (
		<TabSection
			title={`API keys (${data.apiKeys.length})`}
			description="Keys used for programmatic send access (secret values never shown)"
		>
			<DataTable
				data={data.apiKeys}
				columns={columns}
				getRowId={(k) => k.id}
				empty={
					<EmptyState
						icon="key"
						title="No API keys"
						description="This organization hasn't created any API keys."
					/>
				}
			/>
		</TabSection>
	);
}
