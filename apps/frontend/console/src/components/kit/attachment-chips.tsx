"use client";

import { formatBytes } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import type { ReactElement, ReactNode } from "react";

export type AttachmentItem = {
	id?: string;
	filename: string;
	contentType?: string;
	size?: number;
	contentDisposition?: string | null;
	contentId?: string | null;
};

const CHIP =
	"inline-flex max-w-[200px] items-center gap-1 rounded-md border border-stroke-soft-200 bg-bg-weak-50/70 px-1.5 py-0.5 dark:border-stroke-soft-100/40 dark:bg-white/[0.04]";

/**
 * Attachment filenames as small chips for table cells (token-only re-skin of
 * `ui/attachment-chips`, same props). Clicking a chip calls
 * `onAttachmentClick` without triggering the row.
 */
export function AttachmentChips({
	attachments,
	className,
	onAttachmentClick,
}: {
	attachments?: AttachmentItem[] | null;
	className?: string;
	onAttachmentClick?: (attachment: AttachmentItem) => void;
}): ReactElement {
	if (!attachments || attachments.length === 0) {
		return <span className="text-[12px] text-text-soft-400">-</span>;
	}

	return (
		<div
			className={cn(
				"flex max-w-[320px] flex-wrap items-center gap-1.5 py-0.5",
				className,
			)}
		>
			{attachments.map((att, i) => {
				const key = att.id || `${att.filename}-${i}`;
				const title = [
					att.filename,
					att.contentType,
					att.size != null ? formatBytes(att.size) : null,
				]
					.filter(Boolean)
					.join(" · ");

				const content: ReactNode = (
					<>
						<Icon
							name="paperclip"
							className="h-3 w-3 shrink-0 text-text-soft-400"
						/>
						<span className="max-w-[130px] truncate font-medium text-[11px] text-text-strong-950">
							{att.filename}
						</span>
						{att.size != null ? (
							<span className="shrink-0 text-[10px] text-text-sub-600">
								{formatBytes(att.size)}
							</span>
						) : null}
					</>
				);

				if (onAttachmentClick) {
					return (
						<button
							key={key}
							type="button"
							onClick={(e) => {
								e.stopPropagation();
								onAttachmentClick(att);
							}}
							title={title}
							className={cn(
								CHIP,
								"text-left transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.08]",
							)}
						>
							{content}
						</button>
					);
				}

				return (
					<span key={key} title={title} className={CHIP}>
						{content}
					</span>
				);
			})}
		</div>
	);
}
