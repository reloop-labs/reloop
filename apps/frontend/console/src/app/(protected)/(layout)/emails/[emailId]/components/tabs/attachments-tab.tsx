"use client";

import { formatBytes } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { EmailDetailData } from "../../types";

export function AttachmentsTab({
	email,
}: {
	email: EmailDetailData | undefined;
}): React.JSX.Element {
	return (
		<TabMenu.Content value="attachments">
			{email?.attachments && email.attachments.length > 0 ? (
				<ul className="divide-y divide-stroke-soft-100 overflow-hidden rounded-xl border border-stroke-soft-100 bg-bg-white-0 dark:divide-stroke-soft-100/40 dark:border-stroke-soft-100/40 dark:bg-black">
					{email.attachments.map((att, i) => (
						<li
							key={att.id || `${att.filename}-${i}`}
							className="flex items-center justify-between gap-3 px-4 py-3 text-[13px]"
						>
							<div className="min-w-0">
								<div className="flex items-center gap-2">
									<Icon
										name="paperclip"
										className="h-4 w-4 shrink-0 text-text-soft-400"
									/>
									<p className="truncate font-medium text-text-strong-950">
										{att.filename}
									</p>
								</div>
								<p className="mt-0.5 pl-6 text-[12px] text-text-sub-600">
									{att.contentType} · {formatBytes(att.size)}
								</p>
							</div>
							{email ? (
								<Button.Root
									asChild
									size="xsmall"
									variant="neutral"
									mode="stroke"
									className="shrink-0"
								>
									<a
										href={`/api/admin/v1/emails/${email.id}/attachments/${att.id}/download`}
										download={att.filename}
									>
										<Icon name="file-download" className="h-3 w-3" />
										Download
									</a>
								</Button.Root>
							) : null}
						</li>
					))}
				</ul>
			) : (
				<div className="p-6 text-paragraph-sm text-text-sub-600">
					No attachments on this message.
				</div>
			)}
		</TabMenu.Content>
	);
}
