"use client";

import { AttachmentChips } from "@fe/console/components/kit/attachment-chips";
import { DataTable } from "@fe/console/components/kit/data-table";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { formatRecipients, formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import type { ReactElement } from "react";
import { SectionLink, TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

type RecentEmail = OrgDetail["recentEmails"][number];

const columns: ColumnDef<RecentEmail, unknown>[] = [
	{
		id: "when",
		header: "When",
		meta: { width: "100px" },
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
		id: "from",
		header: "From",
		meta: { width: "minmax(160px,1fr)" },
		cell: ({ row }) => (
			<span className="block truncate font-medium text-text-strong-950">
				{row.original.fromEmail}
			</span>
		),
	},
	{
		id: "to",
		header: "To",
		meta: { width: "minmax(140px,1fr)" },
		cell: ({ row }) => (
			<span className="block truncate text-text-sub-600">
				{formatRecipients(row.original.toEmails)}
			</span>
		),
	},
	{
		id: "subject",
		header: "Subject",
		meta: { width: "minmax(180px,1.4fr)" },
		cell: ({ row }) => (
			<Link
				href={`/emails/${row.original.id}`}
				className="block truncate font-medium text-text-strong-950 hover:underline"
			>
				{row.original.subject || "(no subject)"}
			</Link>
		),
	},
	{
		id: "attachments",
		header: "Attachments",
		meta: { width: "minmax(120px,0.8fr)" },
		cell: ({ row }) => (
			<AttachmentChips attachments={row.original.attachments} />
		),
	},
	{
		id: "status",
		header: "Status",
		meta: { width: "110px" },
		cell: ({ row }) => <StatusPill status={row.original.status} />,
	},
];

export function EmailsTab({ data }: { data: OrgDetail }): ReactElement {
	return (
		<TabSection
			title="Recent emails"
			description="Latest 40 messages for this organization"
			actions={
				<SectionLink href={`/emails?organizationId=${data.id}`}>
					Open emails explorer
				</SectionLink>
			}
		>
			<DataTable
				data={data.recentEmails}
				columns={columns}
				getRowId={(e) => e.id}
				getRowHref={(e) => `/emails/${e.id}`}
				empty={
					<EmptyState
						icon="mail-single"
						title="No emails yet"
						description="This organization hasn't sent any email."
					/>
				}
			/>
		</TabSection>
	);
}
