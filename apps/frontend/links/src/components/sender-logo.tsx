"use client";

import type { PreferencesData } from "@reloop/links/lib/preferences-data";
import { Logo } from "@reloop/ui/logo";
import { type ReactElement, useCallback, useState } from "react";

/** The sender's own logo, or Reloop's when there is none or it fails to load. */
export function SenderLogo({
	organization,
}: {
	organization: PreferencesData["organization"];
}): ReactElement {
	const [failed, setFailed] = useState(false);

	// The server-rendered image can fail before React attaches onError.
	const checkLoaded = useCallback((image: HTMLImageElement | null) => {
		if (image?.complete && image.naturalWidth === 0) setFailed(true);
	}, []);

	if (!organization.logo || failed) {
		return (
			<a
				href="https://reloop.sh/home"
				aria-label="Reloop home"
				className="transition-opacity hover:opacity-80"
			>
				<Logo className="h-20" />
			</a>
		);
	}

	return (
		// Square and cropped like in the dashboard. White shows through
		// transparent logos, because dark ones would vanish on the dark page.
		// The page URL holds the recipient's token, so send no referrer.
		<img
			ref={checkLoaded}
			src={organization.logo}
			alt={organization.name}
			referrerPolicy="no-referrer"
			onError={() => setFailed(true)}
			className="size-20 rounded-2xl bg-white object-cover"
		/>
	);
}
