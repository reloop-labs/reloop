import * as Avatar from "@reloop/ui/avatar";
import { cn } from "@reloop/ui/cn";
import type { ReactElement } from "react";

/** One letter from the name, else the email, else "?". */
export function avatarInitial(
	name: string | null,
	email: string | null,
): string {
	if (name?.trim()) return name.trim().charAt(0).toUpperCase();
	if (email?.trim()) return email.trim().charAt(0).toUpperCase();
	return "?";
}

/** Up to two letters: first + last word of the name, else the email local part. */
export function avatarInitials(
	name: string | null,
	email: string | null,
): string {
	const parts = (name || "").trim().split(/\s+/).filter(Boolean);
	const first = parts[0];
	const second = parts[1];
	if (first && second) return `${first[0]}${second[0]}`.toUpperCase();
	if (first && first.length >= 2) return first.slice(0, 2).toUpperCase();
	const local = (email || "").split("@")[0] || "?";
	return local.slice(0, 2).toUpperCase();
}

const TEXT_SIZE = {
	"24": "text-[10px]",
	"32": "text-[11px]",
	"40": "text-[13px]",
};

/** Photo when present, else neutral initials (dashboard support chat style). */
export function SupportPersonAvatar({
	name,
	email,
	image,
	size = "32",
	initials,
}: {
	name: string | null;
	email: string | null;
	image: string | null;
	size?: "24" | "32" | "40";
	/** Override the default single-letter fallback. */
	initials?: string;
}): ReactElement {
	const label = name || email || "User";
	return (
		<Avatar.Root size={size} color="gray" className="shrink-0">
			{image ? (
				<Avatar.Image src={image} alt={label} />
			) : (
				<Avatar.Image asChild>
					<div
						className={cn(
							"flex h-full w-full items-center justify-center rounded-full bg-bg-soft-200 font-semibold text-text-strong-950 uppercase dark:bg-white/[0.1]",
							TEXT_SIZE[size],
						)}
					>
						{initials ?? avatarInitial(name, email)}
					</div>
				</Avatar.Image>
			)}
		</Avatar.Root>
	);
}
