"use client";

import type { AbuseActionKind } from "@fe/console/components/abuse/abuse-action-drawer";
import { useRevalidateAbuse } from "@fe/console/components/abuse/abuse-action-drawer";
import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { CodePanel } from "@fe/console/components/kit/code-panel";
import { CopyIconButton } from "@fe/console/components/kit/copy-icon-button";
import { EmptyState, ErrorState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	type AbuseEvent,
	type AbuseEventsResponse,
	type AbuseQueueItem,
	describeEvidence,
} from "@fe/console/lib/abuse";
import {
	adminErrorMessage,
	adminGet,
	adminPost,
} from "@fe/console/lib/admin-api";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as Input from "@reloop/ui/input";
import * as SegmentedControl from "@reloop/ui/segmented-control";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import { type ReactElement, type ReactNode, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";
import { TabSection } from "../components/tab-section";
import type { OrgDetail } from "../types";

const PAGE_SIZE = 25;

const STATUS_FILTERS = [
	{ value: "open", label: "Open" },
	{ value: "all", label: "All" },
	{ value: "actioned", label: "Actioned" },
	{ value: "dismissed", label: "Dismissed" },
] as const;
type StatusFilter = (typeof STATUS_FILTERS)[number]["value"];

const SOURCE_LABEL: Record<string, string> = {
	api: "API",
	smtp: "SMTP",
	reputation: "Reputation",
};

function eventStatusTone(status: string): "orange" | "gray" | "red" {
	if (status === "open") return "orange";
	if (status === "actioned") return "red";
	return "gray";
}

function SubLabel({ children }: { children: ReactNode }): ReactElement {
	return (
		<p className="mb-1.5 font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
			{children}
		</p>
	);
}

function EvidenceList({ codes }: { codes: string[] }): ReactElement {
	return (
		<ul className="space-y-1">
			{codes.map((code, i) => {
				const e = describeEvidence(code);
				return (
					<li
						key={`${i}-${code}`}
						className="flex min-w-0 items-start gap-2 text-[12px]"
						title={code}
					>
						<Icon
							name={e.strong ? "alert-octagon" : "alert-triangle"}
							className={cn(
								"mt-0.5 size-3.5 shrink-0",
								e.strong ? "text-error-base" : "text-warning-base",
							)}
						/>
						<span className="min-w-0 text-text-strong-950">
							{e.label}
							{e.detail ? (
								<>
									{": "}
									<span className="break-all font-mono text-[11px] text-text-sub-600">
										{e.detail}
									</span>
								</>
							) : null}
						</span>
					</li>
				);
			})}
		</ul>
	);
}

/** Link targets as plain text with copy buttons: never clickable from the console. */
function UrlList({ urls }: { urls: string[] }): ReactElement {
	return (
		<ul className="divide-y divide-stroke-soft-100 overflow-hidden rounded-xl border border-stroke-soft-100 dark:divide-stroke-soft-100/40 dark:border-stroke-soft-100/40">
			{urls.map((url, i) => (
				<li
					key={`${i}-${url}`}
					className="flex items-start justify-between gap-2 px-3 py-1.5"
				>
					<span className="min-w-0 select-all break-all font-mono text-[11px] text-text-strong-950">
						{url}
					</span>
					<CopyIconButton value={url} label="URL" />
				</li>
			))}
		</ul>
	);
}

function EventRow({
	event,
	expanded,
	onToggle,
	onDismiss,
}: {
	event: AbuseEvent;
	expanded: boolean;
	onToggle: () => void;
	onDismiss: () => void;
}): ReactElement {
	const panelId = `abuse-event-${event.id}`;
	return (
		<div className={cn(expanded && "bg-bg-weak-50/40 dark:bg-white/[0.02]")}>
			<div className="flex items-start gap-2 px-4 py-2.5">
				<button
					type="button"
					onClick={onToggle}
					aria-expanded={expanded}
					aria-controls={panelId}
					className="flex min-w-0 flex-1 items-start gap-3 text-left"
				>
					<Icon
						name="chevron-right"
						className={cn(
							"mt-1 size-3.5 shrink-0 text-text-soft-400 transition-transform duration-200",
							expanded && "rotate-90",
						)}
					/>
					<div className="min-w-0 flex-1">
						<div className="flex min-w-0 flex-wrap items-center gap-1.5">
							<span className="truncate font-medium text-[13px] text-text-strong-950">
								{event.subject || "(No subject)"}
							</span>
							{event.strongEvidence ? (
								<span className="inline-flex shrink-0 items-center gap-1 rounded bg-error-base/10 px-1.5 py-px font-medium text-[10px] text-error-base">
									<Icon name="alert-octagon" className="size-3" />
									Strong evidence
								</span>
							) : null}
						</div>
						<p className="mt-0.5 truncate text-[11px] text-text-sub-600">
							<span className="font-mono">{event.fromEmail || "unknown"}</span>
							{" · "}
							{SOURCE_LABEL[event.source] ?? event.source}
							{event.recipientCount != null
								? ` · ${event.recipientCount.toLocaleString()} recipient${event.recipientCount === 1 ? "" : "s"}`
								: ""}
							{event.reasons.length > 0 ? ` · ${event.reasons[0]}` : ""}
						</p>
					</div>
				</button>
				<div className="flex shrink-0 items-center gap-1.5">
					<StatusPill
						status={event.severity}
						tone={event.severity === "high" ? "red" : "orange"}
					/>
					<StatusPill
						status={event.action}
						tone={event.action === "blocked" ? "red" : "gray"}
					/>
					<StatusPill
						status={event.status}
						tone={eventStatusTone(event.status)}
					/>
					<span
						className="w-16 text-right text-[11px] text-text-sub-600 tabular-nums"
						title={formatDateTime(event.createdAt)}
					>
						{formatRelativeTime(event.createdAt)}
					</span>
				</div>
			</div>

			{expanded ? (
				<div id={panelId} className="space-y-4 px-4 pt-1 pb-4 pl-10">
					<div className="grid gap-4 md:grid-cols-2">
						<div>
							<SubLabel>Reasons</SubLabel>
							{event.reasons.length > 0 ? (
								<ul className="list-disc space-y-0.5 pl-4 text-[12px] text-text-strong-950">
									{event.reasons.map((r, i) => (
										<li key={`${i}-${r}`}>{r}</li>
									))}
								</ul>
							) : (
								<p className="text-[12px] text-text-soft-400">None recorded</p>
							)}
						</div>
						<div>
							<SubLabel>Evidence</SubLabel>
							{event.evidence.length > 0 ? (
								<EvidenceList codes={event.evidence} />
							) : (
								<p className="text-[12px] text-text-soft-400">
									No machine evidence
								</p>
							)}
						</div>
					</div>

					{event.urls.length > 0 ? (
						<div>
							<SubLabel>Links in the message ({event.urls.length})</SubLabel>
							<UrlList urls={event.urls} />
						</div>
					) : null}

					{event.bodyExcerpt ? (
						<div>
							<SubLabel>Body excerpt</SubLabel>
							{/* Text only: rendered inside <pre>, never as HTML. */}
							<CodePanel
								label="text/plain excerpt"
								wrap="words"
								actions={
									<CopyIconButton
										value={event.bodyExcerpt}
										label="Body excerpt"
									/>
								}
								preClassName="max-h-[280px]"
							>
								{event.bodyExcerpt}
							</CodePanel>
						</div>
					) : null}

					<div className="flex flex-wrap items-center justify-between gap-3">
						<div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-text-sub-600">
							<span className="inline-flex items-center gap-1 font-mono">
								{event.id}
								<CopyIconButton value={event.id} label="Event ID" />
							</span>
							{event.emailLogId ? (
								<Link
									href={`/emails/${event.emailLogId}`}
									className="inline-flex items-center gap-1 hover:text-text-strong-950 hover:underline"
								>
									<Icon name="mail" className="size-3" />
									Open email log
								</Link>
							) : null}
							{event.reviewedAt ? (
								<span>
									Reviewed {formatRelativeTime(event.reviewedAt)}
									{event.reviewedBy === "auto"
										? " automatically"
										: event.reviewedBy
											? ` by ${event.reviewedBy}`
											: ""}
									{event.reviewNote ? `: ${event.reviewNote}` : ""}
								</span>
							) : null}
						</div>
						{event.status === "open" ? (
							<Button.Root
								type="button"
								variant="neutral"
								mode="stroke"
								size="xsmall"
								onClick={onDismiss}
							>
								<Icon name="check" className="size-3.5" />
								Dismiss
							</Button.Root>
						) : null}
					</div>
				</div>
			) : null}
		</div>
	);
}

export function AbuseTab({
	data,
	summary,
	onAction,
}: {
	data: OrgDetail;
	/** Queue row for this org (restriction state); `null` when it has none. */
	summary: AbuseQueueItem | null | undefined;
	onAction: (kind: AbuseActionKind) => void;
}): ReactElement {
	const [status, setStatus] = useState<StatusFilter>("open");
	const [page, setPage] = useState(0);
	const [expanded, setExpanded] = useState<Set<string>>(() => new Set());
	const [dismissTarget, setDismissTarget] = useState<AbuseEvent | null>(null);
	const [dismissOpen, setDismissOpen] = useState(false);
	const [note, setNote] = useState("");
	const revalidate = useRevalidateAbuse();

	const {
		data: events,
		error,
		isLoading,
		mutate,
	} = useSWR<AbuseEventsResponse>(
		["/abuse/events", data.id, status, page],
		() =>
			adminGet<AbuseEventsResponse>("/abuse/events", {
				organizationId: data.id,
				status: status === "all" ? undefined : status,
				limit: PAGE_SIZE,
				offset: page * PAGE_SIZE,
			}),
		{ keepPreviousData: true },
	);

	const total = events?.total ?? 0;
	const pages = Math.max(1, Math.ceil(total / PAGE_SIZE));
	const restricted = Boolean(summary?.restricted);

	const toggle = (id: string): void => {
		setExpanded((prev) => {
			const next = new Set(prev);
			if (next.has(id)) next.delete(id);
			else next.add(id);
			return next;
		});
	};

	return (
		<TabSection
			title="Abuse events"
			description="Phishing and scam detections for this organization. Links are shown as text only; copy them into a sandbox to inspect."
			actions={
				<>
					{restricted ? (
						<Button.Root
							type="button"
							variant="neutral"
							mode="stroke"
							size="xsmall"
							onClick={() => onAction("lift")}
						>
							Lift restriction
						</Button.Root>
					) : (
						<Button.Root
							type="button"
							variant="error"
							mode="stroke"
							size="xsmall"
							onClick={() => onAction("restrict")}
						>
							Restrict sending
						</Button.Root>
					)}
					<Button.Root
						type="button"
						variant="error"
						mode="ghost"
						size="xsmall"
						onClick={() => onAction("ban")}
					>
						Ban
					</Button.Root>
				</>
			}
		>
			<div className="flex flex-wrap items-center justify-between gap-2">
				<SegmentedControl.Root
					value={status}
					onValueChange={(v) => {
						const next = STATUS_FILTERS.find((f) => f.value === v);
						if (!next) return;
						setStatus(next.value);
						setPage(0);
					}}
				>
					<SegmentedControl.List
						aria-label="Event status"
						className="h-8 rounded-xl dark:bg-white/[0.06]"
					>
						{STATUS_FILTERS.map((f) => (
							<SegmentedControl.Trigger
								key={f.value}
								value={f.value}
								className="cursor-pointer px-2.5 text-xs"
							>
								{f.label}
							</SegmentedControl.Trigger>
						))}
					</SegmentedControl.List>
				</SegmentedControl.Root>
				{events ? (
					<span className="text-[12px] text-text-sub-600 tabular-nums">
						{total.toLocaleString()} event{total === 1 ? "" : "s"}
					</span>
				) : null}
			</div>

			<div className="overflow-hidden rounded-xl border border-stroke-soft-100 bg-bg-white-0 dark:border-stroke-soft-100/70 dark:bg-black">
				{isLoading && !events ? (
					<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
						{["a", "b", "c", "d"].map((k) => (
							<div key={k} className="space-y-2 px-4 py-3">
								<Skeleton className="h-3.5 w-56" />
								<Skeleton className="h-3 w-80 max-w-full" />
							</div>
						))}
					</div>
				) : error && !events ? (
					<ErrorState
						title="Couldn’t load abuse events"
						description={adminErrorMessage(error)}
						onRetry={() => void mutate()}
					/>
				) : !events || events.items.length === 0 ? (
					<EmptyState
						icon="shield-check"
						title={status === "open" ? "No open events" : "No events"}
						description={
							status === "open"
								? "Nothing from this organization is waiting for review."
								: "No phishing or scam detections match this filter."
						}
					/>
				) : (
					<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
						{events.items.map((event) => (
							<EventRow
								key={event.id}
								event={event}
								expanded={expanded.has(event.id)}
								onToggle={() => toggle(event.id)}
								onDismiss={() => {
									setNote("");
									setDismissTarget(event);
									setDismissOpen(true);
								}}
							/>
						))}
					</div>
				)}
				{pages > 1 ? (
					<div className="flex items-center justify-between gap-2 border-stroke-soft-100 border-t px-4 py-2 text-[12px] text-text-sub-600 dark:border-stroke-soft-100/40">
						<span className="tabular-nums">
							Page {page + 1} of {pages}
						</span>
						<div className="flex gap-1.5">
							<Button.Root
								type="button"
								variant="neutral"
								mode="stroke"
								size="xxsmall"
								disabled={page === 0}
								onClick={() => setPage((p) => Math.max(0, p - 1))}
							>
								Previous
							</Button.Root>
							<Button.Root
								type="button"
								variant="neutral"
								mode="stroke"
								size="xxsmall"
								disabled={page + 1 >= pages}
								onClick={() => setPage((p) => p + 1)}
							>
								Next
							</Button.Root>
						</div>
					</div>
				) : null}
			</div>

			<ActionDrawer
				open={dismissOpen}
				onClose={() => setDismissOpen(false)}
				title="Dismiss this event?"
				description="Marks it as reviewed and not abuse. It stops counting toward this organization’s open events. Audit-logged."
				confirmLabel="Dismiss event"
				onConfirm={async () => {
					if (!dismissTarget) return;
					const trimmed = note.trim();
					try {
						await adminPost(
							`/abuse/events/${encodeURIComponent(dismissTarget.id)}/dismiss`,
							trimmed ? { note: trimmed.slice(0, 500) } : {},
						);
					} catch (e) {
						toast.error(adminErrorMessage(e));
						throw e;
					}
					toast.success("Event dismissed");
					setDismissOpen(false);
					revalidate(data.id);
				}}
			>
				{dismissTarget ? (
					<p className="truncate text-[12px] text-text-sub-600">
						{dismissTarget.subject || "(No subject)"} ·{" "}
						{formatDateTime(dismissTarget.createdAt)}
					</p>
				) : null}
				<Input.Root>
					<Input.Wrapper>
						<Input.Input
							value={note}
							aria-label="Note"
							maxLength={500}
							onChange={(e) => setNote(e.target.value)}
							placeholder="Note (optional), e.g. customer’s own login domain"
						/>
					</Input.Wrapper>
				</Input.Root>
			</ActionDrawer>
		</TabSection>
	);
}
