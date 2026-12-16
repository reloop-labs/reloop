"use client";

import { CodePanel } from "@fe/console/components/kit/code-panel";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { ReactElement } from "react";
import { copyToClipboard } from "../../clipboard";
import { formatHtml } from "../../format";
import type { EmailDetailData } from "../../types";

export function HtmlSourceTab({
	email,
}: {
	email: EmailDetailData | undefined;
}): ReactElement {
	return (
		<TabMenu.Content value="html">
			{email?.htmlBody ? (
				<CodePanel
					label="text/html"
					actions={
						<Button.Root
							size="xsmall"
							variant="neutral"
							mode="stroke"
							onClick={() => copyToClipboard(email.htmlBody || "", "HTML")}
						>
							<Icon name="copy" className="h-3 w-3" />
							Copy
						</Button.Root>
					}
				>
					{formatHtml(email.htmlBody)}
				</CodePanel>
			) : (
				<div className="p-6 text-paragraph-sm text-text-sub-600">
					No HTML content available
				</div>
			)}
		</TabMenu.Content>
	);
}
