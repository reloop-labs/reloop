"use client";

import { MarkdownRenderer } from "@fe/console/components/kit/markdown-renderer";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { ActionKbd } from "@fe/console/components/shell/keyboard-shortcuts-reveal";
import { formatRelativeTime } from "@fe/console/lib/format";
import type {
	SupportConversation,
	SupportMessage,
} from "@fe/console/lib/support-types";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import { Fragment, type ReactElement, type RefObject } from "react";
import { SupportPersonAvatar } from "./support-avatar";
import { SupportComposer } from "./support-composer";

function formatMsgTime(value: string): string {
	try {
		const d = new Date(value);
		const now = new Date();
		const sameDay =
			d.getFullYear() === now.getFullYear() &&
			d.getMonth() === now.getMonth() &&
			d.getDate() === now.getDate();
		if (sameDay) {
			return d.toLocaleTimeString(undefined, {
				hour: "2-digit",
				minute: "2-digit",
			});
		}
		return d.toLocaleString(undefined, {
			month: "short",
			day: "numeric",
			hour: "2-digit",
			minute: "2-digit",
		});
	} catch {
		return value;
	}
}

function UnreadMessagesBanner(): ReactElement {
	return (
		<div className="flex items-center gap-3 py-2">
			<div className="h-px flex-1 bg-warning-base/50" />
			<span className="shrink-0 rounded-full bg-warning-lighter px-2.5 py-0.5 font-semibold text-[10px] text-warning-base uppercase tracking-wide">
				New from customer
			</span>
			<div className="h-px flex-1 bg-warning-base/50" />
		</div>
	);
}

/** Placeholder for the thread column when nothing is selected. */
export function SupportThreadEmpty({
	onBack,
}: {
	/** Shown below md, where the thread replaces the list. */
	onBack?: () => void;
}): ReactElement {
	return (
		<div className="relative flex flex-1 flex-col items-center justify-center gap-3 px-6 text-center">
			{onBack ? (
				<BackToInboxButton onBack={onBack} className="absolute top-3 left-4" />
			) : null}
			<div className="flex h-14 w-14 items-center justify-center rounded-2xl bg-bg-weak-50 ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
				<Icon name="comment-text" className="h-6 w-6 text-text-strong-950" />
			</div>
			<p className="font-semibold text-[15px] text-text-strong-950">
				Pick a conversation
			</p>
			<p className="max-w-sm text-[13px] text-text-sub-600 leading-relaxed">
				Threads that need a reply are highlighted. Customer context and top-ups
				stay on the right. Use <ActionKbd>J</ActionKbd> and{" "}
				<ActionKbd>K</ActionKbd> to move between threads.
			</p>
		</div>
	);
}

function BackToInboxButton({
	onBack,
	className,
}: {
	onBack: () => void;
	className?: string;
}): ReactElement {
	return (
		<Button.Root
			type="button"
			variant="neutral"
			mode="ghost"
			size="xsmall"
			onClick={onBack}
			aria-label="Back to conversations"
			className={cn("shrink-0 gap-1 rounded-lg px-1.5 md:hidden", className)}
		>
			<Icon name="arrow-left" className="h-4 w-4 text-text-sub-600" />
		</Button.Root>
	);
}

/** Middle column: thread header, message list and the reply composer. */
export function SupportThread({
	conversation,
	messages,
	unreadAnchorId,
	unreadBannerRef,
	bottomRef,
	draft,
	setDraft,
	onSend,
	sending,
	onToggleStatus,
	onBack,
	onOpenCustomer,
}: {
	conversation: SupportConversation;
	messages: SupportMessage[];
	unreadAnchorId: string | null;
	unreadBannerRef: RefObject<HTMLDivElement | null>;
	bottomRef: RefObject<HTMLDivElement | null>;
	draft: string;
	setDraft: (value: string) => void;
	onSend: () => Promise<void> | void;
	sending: boolean;
	onToggleStatus: () => void;
	/** Back to the list (below md, where the thread replaces it). */
	onBack: () => void;
	/** Opens the customer panel as a drawer (below xl). */
	onOpenCustomer: () => void;
}): ReactElement {
	const isOpen = conversation.status === "open";
	return (
		<>
			{/* Thread header */}
			<div className="flex flex-wrap items-center justify-between gap-3 border-stroke-soft-100 border-b px-4 py-3 dark:border-stroke-soft-100/40">
				<div className="flex min-w-0 items-center gap-3">
					<BackToInboxButton onBack={onBack} className="-ml-1.5" />
					<SupportPersonAvatar
						name={conversation.userName}
						email={conversation.userEmail}
						image={conversation.userImage}
						size="40"
					/>
					<div className="min-w-0">
						<div className="flex flex-wrap items-center gap-2">
							<p className="truncate font-semibold text-[15px] text-text-strong-950">
								{conversation.userName || conversation.userEmail}
							</p>
							<StatusPill status={conversation.status} />
							{(conversation.unreadCount ?? 0) > 0 ? (
								<span className="rounded-full bg-warning-lighter px-2 py-0.5 font-semibold text-[10px] text-warning-base">
									Customer waiting
								</span>
							) : null}
						</div>
						<p className="mt-0.5 truncate text-[12px] text-text-sub-600">
							{conversation.userEmail}
							{conversation.customerLastActiveAt ? (
								<span className="text-text-soft-400">
									{" "}
									· last active{" "}
									{formatRelativeTime(conversation.customerLastActiveAt)}
								</span>
							) : null}
						</p>
					</div>
				</div>
				<div className="flex flex-wrap items-center gap-1.5">
					<Button.Root
						type="button"
						variant="neutral"
						mode="stroke"
						size="xsmall"
						onClick={onOpenCustomer}
						className="gap-1.5 rounded-lg xl:hidden"
					>
						<Icon
							name="user-circle"
							className="h-3.5 w-3.5 text-text-sub-600"
						/>
						Customer
					</Button.Root>
					{conversation.userId ? (
						<Button.Root
							asChild
							variant="neutral"
							mode="stroke"
							size="xsmall"
							className="gap-1.5 rounded-lg"
						>
							<Link href={`/users/${conversation.userId}`}>
								<Icon name="user" className="h-3.5 w-3.5 text-text-sub-600" />
								User
							</Link>
						</Button.Root>
					) : null}
					{conversation.organizationId ? (
						<Button.Root
							asChild
							variant="neutral"
							mode="stroke"
							size="xsmall"
							className="gap-1.5 rounded-lg"
						>
							<Link href={`/organizations/${conversation.organizationId}`}>
								<Icon name="users" className="h-3.5 w-3.5 text-text-sub-600" />
								Org
							</Link>
						</Button.Root>
					) : null}
					<Button.Root
						variant="neutral"
						mode={isOpen ? "stroke" : "filled"}
						size="xsmall"
						onClick={onToggleStatus}
						className="gap-1.5 rounded-lg"
					>
						<Icon
							name={isOpen ? "check-circle" : "rotate-cw"}
							className="h-3.5 w-3.5"
						/>
						{isOpen ? "Close thread" : "Reopen"}
					</Button.Root>
				</div>
			</div>

			{/* Messages */}
			<div className="flex-1 space-y-1 overflow-y-auto px-4 py-4">
				{messages.length === 0 ? (
					<div className="flex h-full flex-col items-center justify-center py-12 text-center">
						<p className="font-medium text-[13px] text-text-strong-950">
							No messages yet
						</p>
						<p className="mt-1 text-[12px] text-text-sub-600">
							Send the first reply below.
						</p>
					</div>
				) : (
					messages.map((m, idx) => {
						const isAdmin = m.senderRole === "admin";
						const prev = messages[idx - 1];
						const showAvatar = !prev || prev.senderRole !== m.senderRole;
						return (
							<Fragment key={m.id}>
								{m.id === unreadAnchorId ? (
									<div ref={unreadBannerRef} className="py-2">
										<UnreadMessagesBanner />
									</div>
								) : null}
								<div
									className={cn(
										"flex flex-col",
										isAdmin ? "items-end" : "items-start",
										showAvatar ? "mt-4" : "mt-1",
									)}
								>
									<div
										className={cn(
											"flex max-w-[min(520px,88%)] items-end gap-2",
											isAdmin ? "flex-row-reverse" : "flex-row",
										)}
									>
										{showAvatar ? (
											<SupportPersonAvatar
												name={m.senderName}
												email={m.senderEmail}
												image={m.senderImage}
												size="24"
											/>
										) : (
											<span className="w-6 shrink-0" />
										)}
										<div
											className={cn(
												"min-w-0 rounded-2xl px-3.5 py-2.5 text-[13px] leading-relaxed",
												isAdmin
													? "rounded-br-md bg-bg-soft-200 dark:bg-white/[0.1]"
													: "rounded-bl-md border border-stroke-soft-100 bg-bg-weak-50 dark:border-stroke-soft-100/40 dark:bg-white/[0.04]",
											)}
										>
											<MarkdownRenderer content={m.body} variant="incoming" />
										</div>
									</div>
									{showAvatar ? (
										<p
											className={cn(
												"mt-1 text-[10px] text-text-soft-400",
												isAdmin ? "mr-8" : "ml-8",
											)}
										>
											{isAdmin
												? m.senderName || "You"
												: m.senderName || "Customer"}{" "}
											· {formatMsgTime(m.createdAt)}
										</p>
									) : null}
								</div>
							</Fragment>
						);
					})
				)}
				<div ref={bottomRef} />
			</div>

			{/* Composer */}
			<div className="border-stroke-soft-100 border-t bg-bg-white-0 px-4 py-3 dark:border-stroke-soft-100/40 dark:bg-black">
				{!isOpen ? (
					<div className="mb-2 flex flex-wrap items-center justify-between gap-2 rounded-xl bg-bg-weak-50 px-3 py-2 text-[12px] text-text-sub-600 dark:bg-white/[0.04]">
						<span>This thread is closed. Reopen to reply.</span>
						<button
							type="button"
							onClick={onToggleStatus}
							className="font-medium text-text-strong-950 underline-offset-2 hover:underline"
						>
							Reopen thread
						</button>
					</div>
				) : null}
				<SupportComposer
					draft={draft}
					setDraft={setDraft}
					onSend={onSend}
					disabled={!isOpen}
					sending={sending}
					placeholder={
						isOpen
							? "Write a reply… (Enter to send, Shift+Enter for line)"
							: "Thread is closed"
					}
				/>
			</div>
		</>
	);
}
