"use client";

import { Callout } from "@fe/console/components/kit/callout";
import type { ReactElement } from "react";
import type { ErrorDiagnostic } from "../types";

export function ErrorCallout({
	errorMessage,
	errorDiagnostic,
}: {
	errorMessage: string;
	errorDiagnostic: ErrorDiagnostic | null;
}): ReactElement {
	return (
		<section>
			<Callout
				tone="error"
				icon="cross-circle"
				title={errorDiagnostic?.category || "Delivery Failed"}
			>
				<p className="font-medium">
					{errorDiagnostic?.summary || errorMessage}
				</p>
				<pre className="mt-2.5 overflow-x-auto whitespace-pre-wrap break-all rounded-lg border border-stroke-soft-100 bg-bg-white-0 p-3 font-mono text-error-base text-xs leading-relaxed dark:border-stroke-soft-100/40 dark:bg-black">
					{errorMessage}
				</pre>
			</Callout>
		</section>
	);
}
