"use client";

import { Callout } from "@fe/console/components/kit/callout";
import type { ReactElement } from "react";
import type { Deferral } from "../types";

/** Delivery delayed: the recipient server deferred it and KumoMTA is retrying. */
export function DeferralCallout({
	deferral,
}: {
	deferral: Deferral;
}): ReactElement {
	return (
		<section>
			<Callout tone="warning" icon="clock" title="Delivery delayed">
				<p className="font-medium">
					Recipient server deferred it; KumoMTA is retrying ({deferral.attempts}{" "}
					attempt
					{deferral.attempts === 1 ? "" : "s"}, last{" "}
					{deferral.at.toLocaleString()}).
				</p>
				{deferral.response ? (
					<pre className="mt-2.5 overflow-x-auto whitespace-pre-wrap break-all rounded-lg border border-stroke-soft-100 bg-bg-white-0 p-3 font-mono text-text-sub-600 text-xs leading-relaxed dark:border-stroke-soft-100/40 dark:bg-black">
						{deferral.response}
					</pre>
				) : null}
			</Callout>
		</section>
	);
}
