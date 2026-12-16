"use client";

import * as Avatar from "@reloop/ui/avatar";
import { cn } from "@reloop/ui/cn";
import { type ReactElement, useEffect, useState } from "react";

type AvatarSize = React.ComponentProps<typeof Avatar.Root>["size"];

function initialsFor(name: string | null | undefined, email: string): string {
	const source = (name || email || "?").trim();
	const parts = source.split(/[\s@._-]+/).filter(Boolean);
	const letters =
		parts.length >= 2
			? `${parts[0]?.[0] ?? ""}${parts[1]?.[0] ?? ""}`
			: source.slice(0, 2);
	return letters.toUpperCase();
}

/**
 * Admin avatar: photo when it loads, initials underneath so a broken or slow
 * image never leaves an empty circle (same contract as the dashboard avatar).
 */
export function UserAvatar({
	name,
	email,
	image,
	size = "24",
	className,
}: {
	name?: string | null;
	email: string;
	image?: string | null;
	size?: AvatarSize;
	className?: string;
}): ReactElement {
	const [imageFailed, setImageFailed] = useState(false);
	const src = image && /^https?:\/\//.test(image) ? image : null;

	useEffect(() => {
		setImageFailed(false);
	}, [src]);

	const showImage = Boolean(src) && !imageFailed;

	return (
		<Avatar.Root
			size={size}
			color="gray"
			className={cn("overflow-hidden", className)}
		>
			<span
				aria-hidden={showImage}
				className={cn(
					"absolute inset-0 flex items-center justify-center font-semibold text-[10px] text-text-sub-600",
					showImage && "invisible",
				)}
			>
				{initialsFor(name, email)}
			</span>
			{showImage && src ? (
				<img
					src={src}
					alt={name || email}
					className="relative z-[1] size-full rounded-full object-cover"
					onError={() => setImageFailed(true)}
					referrerPolicy="no-referrer"
				/>
			) : null}
		</Avatar.Root>
	);
}
