"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	formatDateTime,
	formatNumber,
	formatRelativeTime,
	truncateId,
} from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import type { UserApiKey, UserDetail } from "../types";

const columns: ColumnDef<UserApiKey, unknown>[] = [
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
		cell: ({ row }) => {
			const k = row.original;
			return (
				<span className="font-mono text-[12px] text-text-sub-600">
					{k.prefix || k.start || truncateId(k.id, 12)}
				</span>
			);
		},
	},
	{
		id: "organization",
		header: "Organization",
		meta: { width: "minmax(160px,1fr)" },
		cell: ({ row }) => (
			<Link
				href={`/organizations/${row.original.organizationId}`}
				className="block truncate text-text-strong-950 hover:underline"
			>
				{row.original.organizationName}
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
			<span
				className="text-[12px] text-text-sub-600 tabular-nums"
				title={formatDateTime(row.original.lastRequest)}
			>
				{formatRelativeTime(row.original.lastRequest)}
			</span>
		),
	},
];

export function ApiKeysTab({ user }: { user: UserDetail }): React.JSX.Element {
	return (
		<div className="space-y-3">
			<div>
				<h2 className="font-medium text-[13px] text-text-strong-950">
					API keys ({user.apiKeys.length})
				</h2>
				<p className="text-[12px] text-text-sub-600">
					Keys this user created across organizations
				</p>
			</div>
			<DataTable
				data={user.apiKeys}
				columns={columns}
				getRowId={(k) => k.id}
				minWidth={760}
				getRowHref={(k) => `/organizations/${k.organizationId}`}
				empty={
					<EmptyState
						icon="key"
						title="No API keys"
						description="This user has not created any API keys."
					/>
				}
			/>
		</div>
	);
}
