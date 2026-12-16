"use client";

import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { Insight } from "../../types";

export function InsightsTab({
	insights,
}: {
	insights: Insight[];
}): React.JSX.Element {
	return (
		<TabMenu.Content value="insights">
			<div className="space-y-3">
				{insights.map((item) => (
					<div
						key={item.title}
						className="flex items-start gap-3 rounded-xl border border-stroke-soft-100 bg-bg-white-0 p-4 dark:border-stroke-soft-100/40 dark:bg-black"
					>
						<div
							className={cn(
								"mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-full",
								item.passed
									? "bg-success-lighter text-success-base dark:bg-success-base/15"
									: "bg-warning-lighter text-warning-base dark:bg-warning-base/15",
							)}
						>
							<Icon
								name={item.passed ? "check" : "alert-triangle"}
								className="h-3.5 w-3.5"
							/>
						</div>
						<div className="min-w-0 flex-1">
							<div className="flex items-center justify-between gap-2">
								<p className="font-medium text-[13px] text-text-strong-950">
									{item.title}
								</p>
								<span
									className={cn(
										"rounded-md px-2 py-0.5 font-mono text-[11px]",
										item.passed
											? "bg-success-lighter text-success-base dark:bg-success-base/15"
											: "bg-warning-lighter text-warning-base dark:bg-warning-base/15",
									)}
								>
									{item.status}
								</span>
							</div>
							<p className="mt-1 text-[12px] text-text-sub-600">
								{item.description}
							</p>
						</div>
					</div>
				))}
			</div>
		</TabMenu.Content>
	);
}
