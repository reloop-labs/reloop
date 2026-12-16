"use client";

import { RefreshButton } from "@fe/console/components/kit/toolbar";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { ActionKbd } from "@fe/console/components/shell/keyboard-shortcuts-reveal";
import { useSupportSocket } from "@fe/console/hooks/use-support-socket";
import {
	SUPPORT_UNREAD_KEY,
	useSupportUnread,
} from "@fe/console/hooks/use-support-unread";
import { adminGet, adminPatch, adminPost } from "@fe/console/lib/admin-api";
import type {
	SupportConversation,
	SupportMessage,
	SupportServerEvent,
} from "@fe/console/lib/support-types";
import { cn } from "@reloop/ui/cn";
import * as Drawer from "@reloop/ui/drawer";
import { Icon } from "@reloop/ui/icon";
import { useRouter } from "next/navigation";
import { parseAsString, parseAsStringLiteral, useQueryState } from "nuqs";
import {
	type ReactElement,
	useCallback,
	useEffect,
	useMemo,
	useRef,
	useState,
	useSyncExternalStore,
} from "react";
import { useHotkeys } from "react-hotkeys-hook";
import useSWR, { mutate as globalMutate } from "swr";
import { SupportContextPanel } from "./support-context-panel";
import {
	SUPPORT_FILTERS,
	type SupportFilter,
	SupportInboxList,
} from "./support-inbox-list";
import { SupportThread, SupportThreadEmpty } from "./support-thread";

type ConversationsResponse = { items: SupportConversation[]; total: number };
type ConversationDetail = {
	conversation: SupportConversation;
	messages: SupportMessage[];
};

/** Tracks a CSS media query; false on the server and before hydration. */
function useMediaQuery(query: string): boolean {
	const subscribe = useCallback(
		(onChange: () => void) => {
			const mql = window.matchMedia(query);
			mql.addEventListener("change", onChange);
			return () => mql.removeEventListener("change", onChange);
		},
		[query],
	);
	return useSyncExternalStore(
		subscribe,
		() => window.matchMedia(query).matches,
		() => false,
	);
}

function findFirstUnreadMessageId(
	messages: SupportMessage[],
	lastReadAt: string | null,
	fromRole: "user" | "admin",
): string | null {
	for (const m of messages) {
		if (m.senderRole !== fromRole) continue;
		if (!lastReadAt || new Date(m.createdAt) > new Date(lastReadAt)) {
			return m.id;
		}
	}
	return null;
}

export default function SupportPage(): ReactElement {
	const router = useRouter();
	const [filter, setFilterParam] = useQueryState(
		"status",
		parseAsStringLiteral(SUPPORT_FILTERS).withDefault("open"),
	);
	const [listSearch, setListSearch] = useQueryState(
		"q",
		parseAsString.withDefault(""),
	);
	const [selectedId, setSelectedId] = useQueryState(
		"c",
		parseAsString.withDefault(""),
	);
	const [selectedDetail, setSelectedDetail] =
		useState<SupportConversation | null>(null);
	const [messages, setMessages] = useState<SupportMessage[]>([]);
	const [draft, setDraft] = useState("");
	const [sending, setSending] = useState(false);
	const [unreadAnchorId, setUnreadAnchorId] = useState<string | null>(null);
	const bottomRef = useRef<HTMLDivElement>(null);
	const unreadBannerRef = useRef<HTMLDivElement>(null);
	const didScrollToUnreadRef = useRef(false);

	const setFilter = useCallback(
		(next: SupportFilter) => {
			void setFilterParam(next === "open" ? null : next);
		},
		[setFilterParam],
	);

	const activeId = selectedId || null;
	const activeIdRef = useRef(activeId);
	activeIdRef.current = activeId;
	const { mutateUnread, unreadCount } = useSupportUnread();

	const statusParam =
		filter === "all" ? undefined : filter === "open" ? "open" : "closed";

	const listKey = ["/support/conversations", filter] as const;
	const { data, error, isLoading, mutate } = useSWR<ConversationsResponse>(
		listKey,
		() =>
			adminGet<ConversationsResponse>("/support/conversations", {
				status: statusParam,
				limit: 100,
			}),
	);

	const conversations = useMemo(() => {
		const items = [...(data?.items ?? [])];
		const needle = listSearch.trim().toLowerCase();
		const filtered = needle
			? items.filter((c) => {
					const hay = [c.userName, c.userEmail, c.lastMessagePreview, c.userId]
						.filter(Boolean)
						.join(" ")
						.toLowerCase();
					return hay.includes(needle);
				})
			: items;
		// Unread first, then recency
		filtered.sort((a, b) => {
			const ua = (a.unreadCount ?? 0) > 0 ? 1 : 0;
			const ub = (b.unreadCount ?? 0) > 0 ? 1 : 0;
			if (ua !== ub) return ub - ua;
			return (
				new Date(b.lastMessageAt).getTime() -
				new Date(a.lastMessageAt).getTime()
			);
		});
		return filtered;
	}, [data?.items, listSearch]);

	const waitingCount = useMemo(
		() =>
			(data?.items ?? []).filter(
				(c) => c.status === "open" && (c.unreadCount ?? 0) > 0,
			).length,
		[data?.items],
	);

	const selected = useMemo(() => {
		if (!activeId) return null;
		return (
			conversations.find((c) => c.id === activeId) ??
			(data?.items ?? []).find((c) => c.id === activeId) ??
			selectedDetail ??
			null
		);
	}, [conversations, data?.items, activeId, selectedDetail]);

	const selectConversation = useCallback(
		(id: string | null) => {
			void setSelectedId(id || null);
		},
		[setSelectedId],
	);

	// Below md the list and the thread share one pane, so only auto-pick a
	// thread when both columns are visible; on phones the list stays put.
	const isTwoPane = useMediaQuery("(min-width: 768px)");
	const [customerOpen, setCustomerOpen] = useState(false);

	// Auto-pick first waiting / first open thread when nothing selected
	useEffect(() => {
		if (!isTwoPane || activeId || isLoading || conversations.length === 0)
			return;
		const first =
			conversations.find((c) => (c.unreadCount ?? 0) > 0) ?? conversations[0];
		if (first) selectConversation(first.id);
	}, [isTwoPane, activeId, isLoading, conversations, selectConversation]);

	const markRead = useCallback(
		async (id: string) => {
			if (id !== activeIdRef.current) return;
			try {
				const res = await adminPost<{ conversation: SupportConversation }>(
					`/support/conversations/${id}/read`,
				);
				if (id !== activeIdRef.current) return;
				setSelectedDetail(res.conversation);
				void mutate(
					(current) => {
						if (!current) return current;
						return {
							...current,
							items: current.items.map((c) =>
								c.id === id ? { ...c, unreadCount: 0 } : c,
							),
						};
					},
					{ revalidate: false },
				);
				void globalMutate(SUPPORT_UNREAD_KEY);
				void mutateUnread();
			} catch {
				// non-fatal
			}
		},
		[mutate, mutateUnread],
	);

	const loadConversation = useCallback(
		async (id: string) => {
			didScrollToUnreadRef.current = false;
			const detail = await adminGet<ConversationDetail>(
				`/support/conversations/${id}`,
			);
			const anchor = findFirstUnreadMessageId(
				detail.messages,
				detail.conversation.adminLastReadAt,
				"user",
			);
			setUnreadAnchorId(anchor);
			setSelectedDetail(detail.conversation);
			setMessages(detail.messages);
			await markRead(id);
			return detail;
		},
		[markRead],
	);

	useEffect(() => {
		if (!activeId) {
			setMessages([]);
			setSelectedDetail(null);
			setUnreadAnchorId(null);
			return;
		}
		void loadConversation(activeId);
	}, [activeId, loadConversation]);

	// biome-ignore lint/correctness/useExhaustiveDependencies: re-run to scroll when a message arrives
	useEffect(() => {
		if (
			unreadAnchorId &&
			!didScrollToUnreadRef.current &&
			unreadBannerRef.current
		) {
			didScrollToUnreadRef.current = true;
			unreadBannerRef.current.scrollIntoView({
				behavior: "smooth",
				block: "center",
			});
			return;
		}
		if (unreadAnchorId && !didScrollToUnreadRef.current) return;
		bottomRef.current?.scrollIntoView({ behavior: "smooth" });
	}, [messages.length, unreadAnchorId]);

	const onEvent = useCallback(
		(event: SupportServerEvent) => {
			if (event.type === "conversation_updated") {
				const conv = event.conversationAdmin ?? event.conversation;
				if (conv.id === activeId) {
					setSelectedDetail(conv);
				}
				void mutate(
					(current) => {
						if (!current) return current;
						const idx = current.items.findIndex((c) => c.id === conv.id);
						const items = [...current.items];
						if (idx >= 0) {
							items[idx] = conv;
						} else if (!statusParam || conv.status === statusParam) {
							items.unshift(conv);
						}
						items.sort(
							(a, b) =>
								new Date(b.lastMessageAt).getTime() -
								new Date(a.lastMessageAt).getTime(),
						);
						const filtered = statusParam
							? items.filter((c) => c.status === statusParam)
							: items;
						return { items: filtered, total: filtered.length };
					},
					{ revalidate: false },
				);
				void mutateUnread();
			}

			if (event.type === "message_created") {
				if (event.message.conversationId === activeId) {
					setMessages((prev) => {
						if (prev.some((m) => m.id === event.message.id)) return prev;
						return [...prev, event.message];
					});
					if (event.message.senderRole === "user" && activeId) {
						void markRead(activeId);
					}
				} else if (event.message.senderRole === "user") {
					void mutate(
						(current) => {
							if (!current) return current;
							return {
								...current,
								items: current.items.map((c) =>
									c.id === event.message.conversationId
										? { ...c, unreadCount: (c.unreadCount ?? 0) + 1 }
										: c,
								),
							};
						},
						{ revalidate: false },
					);
				}
				void mutateUnread();
			}
		},
		[mutate, activeId, statusParam, mutateUnread, markRead],
	);

	const { ready, join, leave } = useSupportSocket({
		enabled: true,
		onEvent,
	});

	useEffect(() => {
		if (!ready || !activeId) return;
		join(activeId);
		return () => {
			leave(activeId);
		};
	}, [ready, activeId, join, leave]);

	const handleSend = async () => {
		const body = draft.trim();
		if (!body || !activeId || sending) return;
		setSending(true);
		try {
			const res = await adminPost<{
				message: SupportMessage;
				conversation: SupportConversation;
			}>(`/support/conversations/${activeId}/messages`, {
				body,
			});
			setMessages((prev) => {
				if (prev.some((m) => m.id === res.message.id)) return prev;
				return [...prev, res.message];
			});
			setSelectedDetail(res.conversation);
			setDraft("");
		} catch (e) {
			console.error("Failed to send support message", e);
		} finally {
			setSending(false);
		}
	};

	const toggleStatus = useCallback(async () => {
		if (!selected) return;
		const next = selected.status === "open" ? "closed" : "open";
		const res = await adminPatch<{ conversation: SupportConversation }>(
			`/support/conversations/${selected.id}`,
			{ status: next },
		);
		setSelectedDetail(res.conversation);
		await mutate();
		if (filter !== "all" && next !== filter) {
			setFilter(next);
		}
	}, [filter, mutate, selected, setFilter]);

	const refresh = useCallback(async () => {
		await Promise.all([
			mutate(),
			mutateUnread(),
			activeId ? loadConversation(activeId) : Promise.resolve(),
		]);
	}, [activeId, loadConversation, mutate, mutateUnread]);

	// J / K step through the visible conversation list (inbox convention).
	const step = useCallback(
		(delta: 1 | -1) => {
			if (conversations.length === 0) return;
			const idx = conversations.findIndex((c) => c.id === activeId);
			const nextIdx =
				idx < 0
					? 0
					: Math.min(conversations.length - 1, Math.max(0, idx + delta));
			const next = conversations[nextIdx];
			if (next && next.id !== activeId) selectConversation(next.id);
		},
		[activeId, conversations, selectConversation],
	);
	useHotkeys("j", () => step(1), { enableOnFormTags: false });
	useHotkeys("k", () => step(-1), { enableOnFormTags: false });

	const commandActions = useMemo<CommandAction[]>(() => {
		const actions: CommandAction[] = [
			{
				id: "support-next",
				label: "Next conversation",
				icon: "chevron-down",
				shortcut: { label: "J", keys: ["j"] },
				onSelect: () => step(1),
			},
			{
				id: "support-prev",
				label: "Previous conversation",
				icon: "chevron-up",
				shortcut: { label: "K", keys: ["k"] },
				onSelect: () => step(-1),
			},
			{
				id: "support-open",
				label: "Show open conversations",
				icon: "inbox",
				onSelect: () => setFilter("open"),
			},
			{
				id: "support-closed",
				label: "Show closed conversations",
				icon: "archive",
				onSelect: () => setFilter("closed"),
			},
			{
				id: "support-all",
				label: "Show all conversations",
				icon: "list",
				onSelect: () => setFilter("all"),
			},
		];
		if (selected) {
			actions.push({
				id: "support-toggle-status",
				label: selected.status === "open" ? "Close thread" : "Reopen thread",
				icon: selected.status === "open" ? "check-circle" : "rotate-cw",
				onSelect: () => void toggleStatus(),
			});
			if (selected.userId) {
				const userId = selected.userId;
				actions.push({
					id: "support-open-user",
					label: "Open customer's user hub",
					icon: "user",
					onSelect: () => router.push(`/users/${userId}`),
				});
			}
			if (selected.organizationId) {
				const orgId = selected.organizationId;
				actions.push({
					id: "support-open-org",
					label: "Open customer's organization",
					icon: "users",
					onSelect: () => router.push(`/organizations/${orgId}`),
				});
			}
		}
		return actions;
	}, [router, selected, setFilter, step, toggleStatus]);
	useRegisterCommandActions("support", "Support", commandActions);

	// Full-bleed inbox: a compact header bar instead of the kit PageHeader, so
	// the three panes get the vertical space (deliberate, like the dashboard
	// agent inbox).
	return (
		<div className="flex min-h-0 flex-1 flex-col bg-bg-white-0 dark:bg-black">
			{/* Top bar */}
			<header className="flex flex-wrap items-center justify-between gap-3 border-stroke-soft-100 border-b px-4 py-3 md:px-5 dark:border-stroke-soft-100/40">
				<div className="flex min-w-0 flex-wrap items-center gap-3">
					<div className="flex h-9 w-9 items-center justify-center rounded-xl bg-bg-weak-50 ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
						<Icon name="headset" className="h-4 w-4 text-text-strong-950" />
					</div>
					<div className="min-w-0">
						<div className="flex flex-wrap items-center gap-2">
							<h1 className="font-semibold text-[18px] text-text-strong-950 tracking-tight">
								Support desk
							</h1>
							<span
								className={cn(
									"inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 font-medium text-[10px]",
									ready
										? "bg-success-lighter text-success-base"
										: "bg-bg-weak-50 text-text-sub-600 dark:bg-white/[0.06]",
								)}
							>
								<span
									className={cn(
										"h-1.5 w-1.5 rounded-full",
										ready
											? "bg-success-base"
											: "animate-pulse bg-text-soft-400",
									)}
								/>
								{ready ? "Live" : "Connecting…"}
							</span>
							{waitingCount > 0 ? (
								<span className="rounded-full bg-warning-base px-2 py-0.5 font-semibold text-[10px] text-static-white tabular-nums">
									{waitingCount} waiting
								</span>
							) : null}
						</div>
						<p className="text-[12px] text-text-sub-600">
							<span className="hidden sm:inline">
								Reply in the middle · customer tools on the right ·{" "}
								<ActionKbd>J</ActionKbd> <ActionKbd>K</ActionKbd> to move
								between threads
							</span>
							<span className="sm:hidden">Customer conversations</span>
							{unreadCount > 0 ? ` · ${unreadCount} unread` : ""}
						</p>
					</div>
				</div>
				<RefreshButton
					onRefresh={refresh}
					description="Reload conversations and the open thread."
				/>
			</header>

			<div className="flex min-h-0 flex-1">
				<SupportInboxList
					filter={filter}
					onFilterChange={setFilter}
					search={listSearch}
					onClearSearch={() => void setListSearch(null)}
					conversations={conversations}
					isLoading={isLoading}
					error={error}
					onRetry={() => void mutate()}
					activeId={activeId}
					onSelect={selectConversation}
					className={activeId ? "hidden md:flex" : "flex"}
				/>

				{/* Thread column (replaces the list below md when a thread is open) */}
				<section
					className={cn(
						"min-w-0 flex-1 flex-col bg-bg-white-0 dark:bg-black",
						activeId ? "flex" : "hidden md:flex",
					)}
				>
					{selected ? (
						<SupportThread
							conversation={selected}
							messages={messages}
							unreadAnchorId={unreadAnchorId}
							unreadBannerRef={unreadBannerRef}
							bottomRef={bottomRef}
							draft={draft}
							setDraft={setDraft}
							onSend={handleSend}
							sending={sending}
							onToggleStatus={() => void toggleStatus()}
							onBack={() => selectConversation(null)}
							onOpenCustomer={() => setCustomerOpen(true)}
						/>
					) : (
						<SupportThreadEmpty
							onBack={activeId ? () => selectConversation(null) : undefined}
						/>
					)}
				</section>

				{selected ? (
					<SupportContextPanel
						conversation={selected}
						className="hidden w-[300px] shrink-0 border-l xl:flex xl:w-[320px]"
					/>
				) : null}
			</div>

			{/* Below xl the customer panel opens as a drawer from the thread header */}
			<Drawer.Root
				open={customerOpen && selected !== null}
				onOpenChange={setCustomerOpen}
			>
				<Drawer.Content className="max-w-[360px] border-stroke-soft-100 dark:border-stroke-soft-100/40 dark:bg-black">
					<Drawer.Header className="border-stroke-soft-100 border-b px-4 py-3 dark:border-stroke-soft-100/40">
						<Drawer.Title className="text-[15px]">Customer</Drawer.Title>
					</Drawer.Header>
					{selected ? (
						<SupportContextPanel
							conversation={selected}
							className="flex w-full flex-1"
						/>
					) : null}
				</Drawer.Content>
			</Drawer.Root>
		</div>
	);
}
