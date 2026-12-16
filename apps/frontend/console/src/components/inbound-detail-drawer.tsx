"use client";

import { CodePanel } from "@fe/console/components/kit/code-panel";
import { CopyIconButton } from "@fe/console/components/kit/copy-icon-button";
import { KitDrawer } from "@fe/console/components/kit/drawer";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { adminGet } from "@fe/console/lib/admin-api";
import {
	formatBytes,
	formatDateTime,
	formatRecipients,
	formatRelativeTime,
} from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import * as Drawer from "@reloop/ui/drawer";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import * as TabMenu from "@reloop/ui/tab-menu-horizontal";
import Link from "next/link";
import { type ReactElement, type ReactNode, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type InboundAttachment = {
	id: string;
	filename: string;
	contentType: string;
	size: number;
	contentDisposition: string | null;
	contentId: string | null;
};

export type InboundDetailData = {
	id: string;
	mailboxId: string;
	mailboxEmail: string | null;
	mailboxDisplayName: string | null;
	organizationId: string;
	organizationName: string | null;
	fromEmail: string;
	fromName: string | null;
	toEmails: string[] | unknown;
	ccEmails?: string[] | unknown;
	replyTo: string | null;
	subject: string;
	textBody: string | null;
	htmlBody: string | null;
	rawMessage?: string | null;
	size: number;
	status: string;
	isSpam: boolean;
	spamScore: number | null;
	messageId: string | null;
	headers: Record<string, string> | null;
	date: string | Date | null;
	createdAt: string | Date;
	attachments: InboundAttachment[];
};

type TabId = "preview" | "plain" | "html" | "raw" | "headers" | "attachments";

function copyToClipboard(text: string, label: string): void {
	navigator.clipboard.writeText(text).then(
		() => toast.success(`${label} copied to clipboard`),
		() => toast.error("Failed to copy to clipboard"),
	);
}

function Field({
	label,
	children,
	wide,
}: {
	label: string;
	children: ReactNode;
	wide?: boolean;
}): ReactElement {
	return (
		<div
			className={
				wide
					? "flex items-start justify-between gap-3 sm:col-span-2"
					: "flex items-start justify-between gap-3"
			}
		>
			<span className="shrink-0 text-text-sub-600">{label}</span>
			<span className="min-w-0 truncate text-right font-medium text-text-strong-950">
				{children}
			</span>
		</div>
	);
}

function EmptyNote({ children }: { children: ReactNode }): ReactElement {
	return (
		<div className="rounded-xl border border-stroke-soft-100 border-dashed p-8 text-center text-[13px] text-text-sub-600 dark:border-stroke-soft-100/40">
			{children}
		</div>
	);
}

export function InboundDetailDrawer({
	emailId,
	open,
	onOpenChange,
}: {
	emailId: string | null;
	open: boolean;
	onOpenChange: (open: boolean) => void;
}): ReactElement {
	const [activeTab, setActiveTab] = useState<TabId>("preview");

	const { data: email, isLoading } = useSWR<InboundDetailData>(
		open && emailId ? `/inbound/${emailId}` : null,
		() => adminGet<InboundDetailData>(`/inbound/${emailId}`),
	);

	const tabs: { id: TabId; label: string; icon: string; count?: number }[] = [
		{ id: "preview", label: "Preview", icon: "mail-single" },
		{ id: "plain", label: "Plain Text", icon: "file-text" },
		{ id: "html", label: "HTML Source", icon: "code" },
		{ id: "raw", label: "Raw MIME", icon: "file-code" },
		{ id: "headers", label: "Headers", icon: "list" },
		{
			id: "attachments",
			label: "Files",
			icon: "paperclip",
			count: email?.attachments.length ?? 0,
		},
	];

	return (
		<KitDrawer
			open={open}
			onOpenChange={onOpenChange}
			className="w-full max-w-3xl"
			title={
				<span className="flex min-w-0 items-center gap-3">
					<span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-bg-weak-50 text-text-strong-950 dark:bg-white/[0.06]">
						<Icon name="mail-receive" className="h-5 w-5" />
					</span>
					<span className="min-w-0 truncate">
						{isLoading ? "Loading email..." : email?.subject || "(no subject)"}
					</span>
				</span>
			}
			description={
				email ? (
					<span className="flex flex-wrap items-center gap-1.5">
						<StatusPill status={email.status} />
						{email.isSpam ? <StatusPill status="spam" /> : null}
						<span className="truncate">
							{email.fromEmail} · {formatRelativeTime(email.createdAt)}
						</span>
					</span>
				) : (
					"Inbound message details"
				)
			}
			footer={
				<div className="flex w-full items-center justify-between gap-2">
					<Drawer.Close asChild>
						<Button.Root variant="neutral" mode="stroke" size="small">
							Close
						</Button.Root>
					</Drawer.Close>
					{email ? (
						<div className="flex items-center gap-2">
							<Button.Root
								variant="neutral"
								mode="stroke"
								size="small"
								onClick={() => copyToClipboard(email.id, "Email ID")}
							>
								<Icon name="copy" className="h-3.5 w-3.5" />
								Copy ID
							</Button.Root>
							<Button.Root asChild variant="neutral" mode="filled" size="small">
								<Link href={`/organizations/${email.organizationId}`}>
									Open org hub
								</Link>
							</Button.Root>
						</div>
					) : null}
				</div>
			}
		>
			{isLoading ? (
				<div className="space-y-4">
					<Skeleton className="h-28 w-full rounded-2xl" />
					<Skeleton className="h-9 w-80 max-w-full rounded-lg" />
					<Skeleton className="h-64 w-full rounded-2xl" />
				</div>
			) : !email ? (
				<EmptyNote>Inbound email could not be found or loaded.</EmptyNote>
			) : (
				<div className="space-y-6">
					<div className="rounded-2xl border border-stroke-soft-100 bg-bg-white-0 p-4 text-[13px] dark:border-stroke-soft-100/40 dark:bg-black">
						<div className="grid gap-x-6 gap-y-3 sm:grid-cols-2">
							<Field label="From">
								{email.fromName
									? `${email.fromName} <${email.fromEmail}>`
									: email.fromEmail}
							</Field>
							<Field label="To">{formatRecipients(email.toEmails)}</Field>
							<Field label="Mailbox">{email.mailboxEmail || "-"}</Field>
							<Field label="Organization">
								<Link
									href={`/organizations/${email.organizationId}`}
									className="underline decoration-dotted underline-offset-2 transition-colors hover:text-text-sub-600"
								>
									{email.organizationName || email.organizationId}
								</Link>
							</Field>
							<Field label="Spam score">
								{email.spamScore == null ? "-" : email.spamScore.toFixed(2)}
							</Field>
							<Field label="Size">{formatBytes(email.size || 0)}</Field>
							<Field label="Received">{formatDateTime(email.createdAt)}</Field>
							{email.replyTo ? (
								<Field label="Reply-To">{email.replyTo}</Field>
							) : null}
							<div className="flex items-center justify-between gap-3 sm:col-span-2">
								<span className="shrink-0 text-text-sub-600">Message ID</span>
								<span className="flex min-w-0 items-center gap-1 font-mono text-[11px] text-text-strong-950">
									<span className="truncate">{email.messageId || "-"}</span>
									{email.messageId ? (
										<CopyIconButton
											value={email.messageId}
											label="Message ID"
										/>
									) : null}
								</span>
							</div>
						</div>
					</div>

					<TabMenu.Root
						value={activeTab}
						onValueChange={(v) => setActiveTab(v as TabId)}
					>
						<div className="-mx-1 overflow-x-auto px-1">
							<TabMenu.List className="h-11 w-max gap-0 border-b! py-0 dark:border-stroke-soft-100/40">
								{tabs.map((tab) => (
									<TabMenu.Trigger
										key={tab.id}
										value={tab.id}
										className="flex cursor-pointer items-center gap-1.5 px-3 py-0! font-medium text-[13px]"
									>
										<Icon name={tab.icon} className="h-3.5 w-3.5" />
										{tab.label}
										{tab.count != null ? (
											<span className="rounded-full bg-bg-weak-50 px-1.5 text-[11px] text-text-sub-600 tabular-nums dark:bg-white/[0.06]">
												{tab.count}
											</span>
										) : null}
									</TabMenu.Trigger>
								))}
							</TabMenu.List>
						</div>

						<div className="mt-4">
							<TabMenu.Content value="preview">
								{email.htmlBody ? (
									<div className="overflow-hidden rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
										{/* The iframe is the message canvas, so it stays white in both themes. */}
										<iframe
											srcDoc={`<!DOCTYPE html><html><head><meta charset="utf-8"/><style>body{font-family:-apple-system,BlinkMacSystemFont,Segoe UI,Roboto,sans-serif;margin:0;padding:16px;word-break:break-word;}img{max-width:100%;height:auto;}</style></head><body>${email.htmlBody}</body></html>`}
											title="Inbound email preview"
											className="h-[480px] w-full border-0 bg-white"
											sandbox="allow-popups allow-popups-to-escape-sandbox"
										/>
									</div>
								) : email.textBody ? (
									<CodePanel wrap="words" preClassName="text-[12px]">
										{email.textBody}
									</CodePanel>
								) : (
									<EmptyNote>
										No HTML or text body available for preview.
									</EmptyNote>
								)}
							</TabMenu.Content>

							<TabMenu.Content value="plain">
								<CodePanel
									label="text/plain"
									wrap="words"
									preClassName="text-[12px]"
								>
									{email.textBody || "(no plain text body)"}
								</CodePanel>
							</TabMenu.Content>

							<TabMenu.Content value="html">
								<CodePanel label="text/html">
									{email.htmlBody || "(no HTML body)"}
								</CodePanel>
							</TabMenu.Content>

							<TabMenu.Content value="raw">
								<CodePanel label="RFC822 MIME">
									{email.rawMessage ||
										"Raw MIME payload is not stored for this message."}
								</CodePanel>
							</TabMenu.Content>

							<TabMenu.Content value="headers">
								{email.headers && Object.keys(email.headers).length > 0 ? (
									<div className="divide-y divide-stroke-soft-100 overflow-hidden rounded-2xl border border-stroke-soft-100 bg-bg-white-0 dark:divide-stroke-soft-100/40 dark:border-stroke-soft-100/40 dark:bg-black">
										{Object.entries(email.headers).map(([key, val]) => (
											<div
												key={key}
												className="flex items-start justify-between gap-4 p-3 text-[12px]"
											>
												<span className="shrink-0 font-medium font-mono text-text-sub-600">
													{key}
												</span>
												<span className="break-all font-mono text-text-strong-950">
													{val}
												</span>
											</div>
										))}
									</div>
								) : (
									<EmptyNote>
										No custom headers stored with this record.
									</EmptyNote>
								)}
							</TabMenu.Content>

							<TabMenu.Content value="attachments">
								{email.attachments.length > 0 ? (
									<ul className="divide-y divide-stroke-soft-100 overflow-hidden rounded-2xl border border-stroke-soft-100 bg-bg-white-0 dark:divide-stroke-soft-100/40 dark:border-stroke-soft-100/40 dark:bg-black">
										{email.attachments.map((att) => (
											<li
												key={att.id}
												className="flex items-center gap-3 px-4 py-3 text-[13px]"
											>
												<Icon
													name="paperclip"
													className="h-4 w-4 shrink-0 text-text-soft-400"
												/>
												<div className="min-w-0">
													<p className="truncate font-medium text-text-strong-950">
														{att.filename}
													</p>
													<p className="text-[12px] text-text-sub-600">
														{att.contentType} · {formatBytes(att.size)}
													</p>
												</div>
											</li>
										))}
									</ul>
								) : (
									<EmptyNote>No attachments on this message.</EmptyNote>
								)}
							</TabMenu.Content>
						</div>
					</TabMenu.Root>
				</div>
			)}
		</KitDrawer>
	);
}
