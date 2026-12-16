"use client";

import { cn } from "@reloop/ui/cn";
import * as Drawer from "@reloop/ui/drawer";
import type { ReactElement, ReactNode } from "react";

/**
 * Side panel for quick views and edits (dashboard drawer pattern on
 * `@reloop/ui/drawer`): title + description header, scrolling body, sticky
 * footer for actions.
 */
export function KitDrawer({
	open,
	onOpenChange,
	title,
	description,
	children,
	footer,
	className,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	title: ReactNode;
	description?: ReactNode;
	children: ReactNode;
	footer?: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<Drawer.Root open={open} onOpenChange={onOpenChange}>
			<Drawer.Content
				className={cn(
					"max-w-[480px] border-stroke-soft-100 dark:border-stroke-soft-100/40 dark:bg-black",
					className,
				)}
			>
				<Drawer.Header className="items-start border-stroke-soft-100 border-b dark:border-stroke-soft-100/40">
					<div className="min-w-0 flex-1">
						<Drawer.Title className="text-[15px]">{title}</Drawer.Title>
						{description ? (
							<p className="mt-1 text-[12px] text-text-sub-600">
								{description}
							</p>
						) : null}
					</div>
				</Drawer.Header>
				<Drawer.Body className="p-5">{children}</Drawer.Body>
				{footer ? (
					<Drawer.Footer className="sticky bottom-0 justify-end border-stroke-soft-100 border-t bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-black">
						{footer}
					</Drawer.Footer>
				) : null}
			</Drawer.Content>
		</Drawer.Root>
	);
}
