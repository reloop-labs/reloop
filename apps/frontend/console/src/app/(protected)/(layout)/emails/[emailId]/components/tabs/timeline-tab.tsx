"use client";

import { formatDateTime } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { EmailDetailData } from "../../types";

export function TimelineTab({
	email,
}: {
	email: EmailDetailData | undefined;
}): React.JSX.Element {
	return (
		<TabMenu.Content value="timeline">
			<div className="space-y-4 rounded-xl border border-stroke-soft-100 bg-bg-white-0 p-4 dark:border-stroke-soft-100/40 dark:bg-black">
				<div className="flex items-start gap-3">
					<div className="mt-1 flex h-6 w-6 shrink-0 items-center justify-center rounded-full bg-information-lighter text-information-base dark:bg-information-base/15">
						<Icon name="plus" className="h-3 w-3" />
					</div>
					<div className="min-w-0 flex-1">
						<div className="flex items-center justify-between gap-2">
							<p className="font-medium text-[13px] text-text-strong-950">
								Email queued / created
							</p>
							<span className="text-[11px] text-text-sub-600">
								{formatDateTime(email?.createdAt)}
							</span>
						</div>
						<p className="text-[12px] text-text-sub-600">
							Message accepted by SMTP gateway
						</p>
					</div>
				</div>

				{email?.events?.map((ev) => (
					<div
						key={ev.id}
						className="flex items-start gap-3 border-stroke-soft-100 border-t pt-3 dark:border-stroke-soft-100/40"
					>
						<div
							className={cn(
								"mt-1 flex h-6 w-6 shrink-0 items-center justify-center rounded-full",
								ev.type === "delivered"
									? "bg-success-lighter text-success-base dark:bg-success-base/15"
									: ev.type === "failed" || ev.type === "bounced"
										? "bg-error-lighter text-error-base dark:bg-error-base/15"
										: "bg-information-lighter text-information-base dark:bg-information-base/15",
							)}
						>
							<Icon
								name={
									ev.type === "delivered"
										? "check"
										: ev.type === "failed" || ev.type === "bounced"
											? "alert-circle"
											: "history"
								}
								className="h-3 w-3"
							/>
						</div>
						<div className="min-w-0 flex-1">
							<div className="flex items-center justify-between gap-2">
								<p className="font-medium text-[13px] text-text-strong-950 capitalize">
									{ev.type}
								</p>
								<span className="text-[11px] text-text-sub-600">
									{formatDateTime(ev.createdAt)}
								</span>
							</div>
							{ev.metadata ? (
								<pre className="mt-1.5 overflow-x-auto rounded-lg bg-bg-weak-50 p-2 font-mono text-[11px] text-text-sub-600 dark:bg-white/[0.04]">
									{JSON.stringify(ev.metadata, null, 2)}
								</pre>
							) : null}
						</div>
					</div>
				))}
			</div>
		</TabMenu.Content>
	);
}
