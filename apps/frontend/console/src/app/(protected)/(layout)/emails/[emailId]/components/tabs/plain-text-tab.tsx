"use client";

import { CodePanel } from "@fe/console/components/kit/code-panel";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { ReactElement } from "react";
import { copyToClipboard } from "../../clipboard";
import type { EmailDetailData } from "../../types";

export function PlainTextTab({
	email,
}: {
	email: EmailDetailData | undefined;
}): ReactElement {
	return (
		<TabMenu.Content value="plain">
			{email?.textBody ? (
				<CodePanel
					label="text/plain"
					wrap="words"
					preClassName="text-[12px]"
					actions={
						<Button.Root
							size="xsmall"
							variant="neutral"
							mode="stroke"
							onClick={() =>
								copyToClipboard(email.textBody || "", "Plain text")
							}
						>
							<Icon name="copy" className="h-3 w-3" />
							Copy
						</Button.Root>
					}
				>
					{email.textBody}
				</CodePanel>
			) : (
				<div className="p-6 text-paragraph-sm text-text-sub-600">
					No text content
				</div>
			)}
		</TabMenu.Content>
	);
}
