"use client";

import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { EmailDetailData } from "../../types";

export function HeadersTab({
	email,
}: {
	email: EmailDetailData | undefined;
}): React.JSX.Element {
	return (
		<TabMenu.Content value="headers">
			{email?.headers && Object.keys(email.headers).length > 0 ? (
				<div className="overflow-hidden rounded-xl border border-stroke-soft-100 bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-black">
					<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
						{Object.entries(email.headers).map(([key, val]) => (
							<div
								key={key}
								className="flex items-start justify-between gap-4 p-3 text-[12px]"
							>
								<span className="shrink-0 font-medium font-mono text-text-sub-600">
									{key}
								</span>
								<span className="break-all font-mono text-text-strong-950">
									{val}
								</span>
							</div>
						))}
					</div>
				</div>
			) : (
				<div className="p-6 text-paragraph-sm text-text-sub-600">
					No custom headers stored with this record.
				</div>
			)}
		</TabMenu.Content>
	);
}
