"use client";

import { cn } from "@reloop/ui/cn";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { EmailDetailData, PreviewTheme } from "../../types";

export function PreviewTab({
	email,
	previewTheme,
}: {
	email: EmailDetailData | undefined;
	previewTheme: PreviewTheme;
}): React.JSX.Element {
	return (
		<TabMenu.Content value="preview">
			{email?.htmlBody ? (
				<div
					className={cn(
						"min-h-[360px] p-4 transition-colors",
						previewTheme === "dark"
							? "bg-[#181818] text-white"
							: "bg-white text-black",
					)}
				>
					<iframe
						srcDoc={`<!DOCTYPE html><html><head><meta charset="utf-8"/><style>body{font-family:-apple-system,BlinkMacSystemFont,Segoe UI,Roboto,sans-serif;margin:0;padding:16px;color:${previewTheme === "dark" ? "#e5e5e5" : "#1a1a1a"};background:${previewTheme === "dark" ? "#181818" : "#ffffff"};word-break:break-word;}img{max-width:100%;height:auto;}</style></head><body>${email.htmlBody}</body></html>`}
						title="Email Preview"
						className="h-[480px] w-full rounded-lg border-0"
						sandbox="allow-popups allow-popups-to-escape-sandbox"
					/>
				</div>
			) : email?.textBody ? (
				<pre className="min-h-[200px] whitespace-pre-wrap p-6 font-mono text-[12px]">
					{email.textBody}
				</pre>
			) : (
				<div className="p-6 text-paragraph-sm text-text-sub-600">
					No HTML or text body available for preview.
				</div>
			)}
		</TabMenu.Content>
	);
}
