"use client";

import { SectionCard } from "@fe/console/components/kit/section-card";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	formatDateTime,
	formatRelativeTime,
	truncateId,
} from "@fe/console/lib/format";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import type { UserDetail } from "../types";

export function SupportTab({ user }: { user: UserDetail }): React.JSX.Element {
	return (
		<SectionCard
			title={`Support (${user.supportConversations.length})`}
			description="Every conversation this person has opened"
		>
			{user.supportConversations.length === 0 ? (
				<EmptyState
					icon="headset"
					title="No support conversations"
					description="Threads this person opens from the dashboard show up here."
				/>
			) : (
				<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
					{user.supportConversations.map((thread) => (
						<Link
							key={thread.id}
							href={`/support?c=${thread.id}`}
							className="group/row flex items-start justify-between gap-3 px-4 py-3 transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.04]"
						>
							<div className="min-w-0">
								<div className="flex flex-wrap items-center gap-2">
									<StatusPill status={thread.status} />
									<span
										className="text-[12px] text-text-sub-600 tabular-nums"
										title={formatDateTime(thread.lastMessageAt)}
									>
										{formatRelativeTime(thread.lastMessageAt)}
									</span>
									{thread.organizationId ? (
										<span className="font-mono text-[11px] text-text-soft-400">
											org {truncateId(thread.organizationId, 10)}
										</span>
									) : null}
								</div>
								<p className="mt-1 truncate text-[13px] text-text-strong-950">
									{thread.lastMessagePreview || (
										<span className="text-text-soft-400">No preview</span>
									)}
								</p>
							</div>
							<Icon
								name="arrow-right"
								className="mt-1 size-3.5 shrink-0 text-text-soft-400 transition-transform group-hover/row:translate-x-0.5"
							/>
						</Link>
					))}
				</div>
			)}
		</SectionCard>
	);
}
