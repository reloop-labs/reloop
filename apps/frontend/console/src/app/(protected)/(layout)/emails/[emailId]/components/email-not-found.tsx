"use client";

import { DetailError } from "@fe/console/components/kit/detail-error";
import type { ReactElement } from "react";

export function EmailNotFound(): ReactElement {
	return (
		<DetailError
			backHref="/emails"
			backLabel="Emails"
			title="Email not found"
			description="This email log may have been deleted or the ID is invalid."
		/>
	);
}
