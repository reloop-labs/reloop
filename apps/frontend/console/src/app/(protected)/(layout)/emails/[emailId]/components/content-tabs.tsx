"use client";

import {
	type DetailTab,
	useDetailTab,
} from "@fe/console/components/kit/detail-layout";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import { type ReactElement, useMemo, useState } from "react";
import type { EmailDetailData, Insight, PreviewTheme } from "../types";
import { AttachmentsTab } from "./tabs/attachments-tab";
import { HeadersTab } from "./tabs/headers-tab";
import { HtmlSourceTab } from "./tabs/html-source-tab";
import { InsightsTab } from "./tabs/insights-tab";
import { PlainTextTab } from "./tabs/plain-text-tab";
import { PreviewTab } from "./tabs/preview-tab";
import { RawTab } from "./tabs/raw-tab";
import { TimelineTab } from "./tabs/timeline-tab";

/**
 * Preview / plain text / HTML / raw / headers / files / timeline / insights
 * tabs for one email. The active tab lives in `?tab=`; emails without HTML
 * drop Preview and HTML Source and open on Plain Text.
 */
export function ContentTabs({
	email,
	isLoading,
	insights,
}: {
	email: EmailDetailData | undefined;
	isLoading: boolean;
	insights: Insight[];
}): ReactElement {
	const [previewTheme, setPreviewTheme] = useState<PreviewTheme>("light");

	const attachmentCount = email?.attachments?.length ?? 0;
	const eventCount = email?.events?.length ?? 0;
	const hasHtml = !email || Boolean(email.htmlBody);

	const tabs = useMemo<DetailTab[]>(() => {
		const items: DetailTab[] = [
			{ value: "preview", label: "Preview", icon: "mail-single" },
			{ value: "plain", label: "Plain Text", icon: "file-text" },
			{ value: "html", label: "HTML Source", icon: "code" },
			{ value: "raw", label: "Raw", icon: "file-code" },
			{ value: "headers", label: "Headers", icon: "list" },
			{
				value: "attachments",
				label: "Files",
				icon: "paperclip",
				count: attachmentCount,
			},
			{
				value: "timeline",
				label: "Timeline",
				icon: "history",
				count: eventCount,
			},
			{ value: "insights", label: "Insights", icon: "bulb" },
		];
		return hasHtml
			? items
			: items.filter((t) => t.value !== "preview" && t.value !== "html");
	}, [attachmentCount, eventCount, hasHtml]);

	const [activeTab, setActiveTab] = useDetailTab(tabs);

	return (
		<section>
			<TabMenu.Root value={activeTab} onValueChange={setActiveTab}>
				<div className="mb-4 flex flex-wrap items-center justify-between gap-2">
					<div className="-mx-1 max-w-full overflow-x-auto px-1">
						<TabMenu.List className="relative h-11 w-max gap-0 border-b! py-0 dark:border-stroke-soft-100/40">
							{tabs.map((item) => (
								<TabMenu.Trigger
									key={item.value}
									value={item.value}
									className="flex cursor-pointer items-center gap-2 px-3 py-0! font-medium text-sm"
								>
									{item.icon ? (
										<Icon name={item.icon} className="h-4 w-4" />
									) : null}
									{item.label}
									{item.count != null ? (
										<span className="rounded-full bg-bg-weak-50 px-1.5 text-[11px] text-text-sub-600 tabular-nums dark:bg-white/[0.06]">
											{item.count.toLocaleString()}
										</span>
									) : null}
								</TabMenu.Trigger>
							))}
						</TabMenu.List>
					</div>

					{activeTab === "preview" ? (
						<div className="flex items-center gap-1">
							{(["light", "dark"] as const).map((theme) => (
								<button
									key={theme}
									type="button"
									onClick={() => setPreviewTheme(theme)}
									aria-pressed={previewTheme === theme}
									className={cn(
										"rounded-lg px-2 py-1 font-medium text-[11px] capitalize transition-colors",
										previewTheme === theme
											? "bg-bg-weak-50 font-semibold text-text-strong-950 dark:bg-white/[0.08]"
											: "text-text-sub-600 hover:text-text-strong-950",
									)}
								>
									{theme}
								</button>
							))}
						</div>
					) : null}
				</div>

				<div
					className={cn(
						"mb-4",
						activeTab === "preview" &&
							"overflow-hidden rounded-xl border border-stroke-soft-100 dark:border-stroke-soft-100/40",
					)}
				>
					{isLoading ? (
						<div className="p-6">
							<Skeleton className="h-64 w-full rounded-lg" />
						</div>
					) : (
						<>
							<PreviewTab email={email} previewTheme={previewTheme} />
							<PlainTextTab email={email} />
							<HtmlSourceTab email={email} />
							<RawTab email={email} />
							<HeadersTab email={email} />
							<AttachmentsTab email={email} />
							<TimelineTab email={email} />
							<InsightsTab insights={insights} />
						</>
					)}
				</div>
			</TabMenu.Root>
		</section>
	);
}
