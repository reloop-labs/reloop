"use client";

import * as Button from "@reloop/ui/button";
import { type ReactElement, type ReactNode, useState } from "react";
import { KitDrawer } from "./drawer";

/**
 * Confirm / small-form drawer (replaces `InlineActionPanel`). `onConfirm`
 * may throw to keep the drawer open (validation, API errors); the confirm
 * button shows "Working…" while it runs and closing is blocked meanwhile.
 */
export function ActionDrawer({
	open,
	onClose,
	title,
	description,
	confirmLabel = "Confirm",
	cancelLabel = "Cancel",
	destructive = false,
	onConfirm,
	children,
}: {
	open: boolean;
	onClose: () => void;
	title: ReactNode;
	description?: ReactNode;
	confirmLabel?: string;
	cancelLabel?: string;
	destructive?: boolean;
	onConfirm: () => Promise<void> | void;
	children?: ReactNode;
}): ReactElement {
	const [loading, setLoading] = useState(false);

	const confirm = async (): Promise<void> => {
		try {
			setLoading(true);
			await onConfirm();
		} catch {
			// Caller already reported the error (toast); keep the drawer open.
		} finally {
			setLoading(false);
		}
	};

	return (
		<KitDrawer
			open={open}
			onOpenChange={(next) => {
				if (!next && !loading) onClose();
			}}
			title={title}
			description={description}
			footer={
				<>
					<Button.Root
						type="button"
						variant="neutral"
						mode="stroke"
						size="small"
						disabled={loading}
						onClick={onClose}
					>
						{cancelLabel}
					</Button.Root>
					<Button.Root
						type="button"
						variant={destructive ? "error" : "neutral"}
						mode="filled"
						size="small"
						disabled={loading}
						onClick={() => void confirm()}
					>
						{loading ? "Working…" : confirmLabel}
					</Button.Root>
				</>
			}
		>
			<form
				className="space-y-3"
				onSubmit={(e) => {
					e.preventDefault();
					if (!loading) void confirm();
				}}
			>
				{children}
				{/* Enter in a single-line input submits. */}
				<button type="submit" hidden aria-hidden tabIndex={-1} />
			</form>
		</KitDrawer>
	);
}
