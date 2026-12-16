"use client";

import { CodePanel } from "@fe/console/components/kit/code-panel";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import type { ReactElement } from "react";
import { copyToClipboard, downloadEml } from "../../clipboard";
import type { EmailDetailData } from "../../types";

export function RawTab({
	email,
}: {
	email: EmailDetailData | undefined;
}): ReactElement {
	return (
		<TabMenu.Content value="raw">
			{email?.rawMessage ? (
				<CodePanel
					label="RFC822 MIME"
					actions={
						<>
							<Button.Root
								size="xsmall"
								variant="neutral"
								mode="stroke"
								onClick={() =>
									downloadEml(email.rawMessage || "", `${email.id}.eml`)
								}
							>
								<Icon name="file-download" className="h-3 w-3" />
								Download .eml
							</Button.Root>
							<Button.Root
								size="xsmall"
								variant="neutral"
								mode="stroke"
								onClick={() =>
									copyToClipboard(email.rawMessage || "", "Raw MIME")
								}
							>
								<Icon name="copy" className="h-3 w-3" />
								Copy
							</Button.Root>
						</>
					}
				>
					{email.rawMessage}
				</CodePanel>
			) : (
				<p className="p-6 text-paragraph-sm text-text-sub-600">
					Raw MIME payload is not stored for this message.
				</p>
			)}
		</TabMenu.Content>
	);
}
