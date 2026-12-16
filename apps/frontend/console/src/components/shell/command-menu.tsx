"use client";

import { useDebouncedValue } from "@fe/console/components/kit/use-debounced-value";
import {
	ADMIN_NAV,
	NAV_SHORTCUT_ROUTES,
} from "@fe/console/constants/navigation";
import { CONSOLE_QUICK_ACTIONS } from "@fe/console/constants/quick-actions";
import { adminGet } from "@fe/console/lib/admin-api";
import {
	readQuickActionUsage,
	sortByUsage,
	trackQuickAction,
} from "@fe/console/lib/quick-action-usage";
import { cn } from "@reloop/ui/cn";
import * as CommandMenu from "@reloop/ui/command";
import { Icon } from "@reloop/ui/icon";
import { ArrowDown, ArrowUp, CornerDownLeft, Search, X } from "lucide-react";
import { useRouter } from "next/navigation";
import { useTheme } from "next-themes";
import * as React from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { toast } from "sonner";
import {
	type CommandAction,
	useCommandMenuActions,
} from "./command-menu-context";
import { ActionKbd } from "./keyboard-shortcuts-reveal";
import { OPEN_COMMAND_MENU_EVENT } from "./top-bar";

type SearchResponse = {
	users: Array<{
		id: string;
		name: string;
		email: string;
		role: string;
		banned: boolean;
	}>;
	organizations: Array<{
		id: string;
		name: string;
		slug: string;
		status: string;
	}>;
	domains: Array<{
		id: string;
		domain: string;
		status: string;
		organizationId: string;
		organizationName: string;
	}>;
};

const EMPTY_RESULTS: SearchResponse = {
	users: [],
	organizations: [],
	domains: [],
};

function isEditable(target: EventTarget | null): boolean {
	if (!(target instanceof HTMLElement)) return false;
	if (target.isContentEditable) return true;
	const tag = target.tagName;
	if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
	return Boolean(target.closest('[contenteditable="true"], [role="textbox"]'));
}

/** Two-key G navigation (e.g. G O → Organizations). Ignores typing in inputs. */
function useNavigationShortcuts(router: ReturnType<typeof useRouter>): void {
	React.useEffect(() => {
		let gTimeout: ReturnType<typeof setTimeout> | null = null;
		let gPressed = false;

		const clearG = (): void => {
			gPressed = false;
			if (gTimeout) {
				clearTimeout(gTimeout);
				gTimeout = null;
			}
		};

		const onKeyDown = (e: KeyboardEvent): void => {
			if (e.metaKey || e.ctrlKey || e.altKey) return;
			if (isEditable(e.target)) return;
			if (
				e.key === "Shift" ||
				e.key === "Meta" ||
				e.key === "Control" ||
				e.key === "Alt"
			) {
				return;
			}
			const key = e.key.length === 1 ? e.key.toLowerCase() : e.key;

			if (gPressed) {
				const path = NAV_SHORTCUT_ROUTES[key];
				clearG();
				if (path) {
					e.preventDefault();
					e.stopPropagation();
					router.push(path);
					return;
				}
			}

			if (key === "g" && !e.shiftKey) {
				gPressed = true;
				if (gTimeout) clearTimeout(gTimeout);
				gTimeout = setTimeout(clearG, 1000);
			}
		};

		window.addEventListener("keydown", onKeyDown, true);
		return () => {
			clearG();
			window.removeEventListener("keydown", onKeyDown, true);
		};
	}, [router]);
}

function KbdBadge({ label }: { label: string }): React.ReactElement {
	const parts = label.match(/([⌘⇧⌃⌥]|[^\s⌘⇧⌃⌥]+)/g) ?? [label];
	return (
		<span className="ml-auto flex shrink-0 items-center gap-1">
			{parts.map((part, i) => (
				<ActionKbd key={`${part}-${i}`} className="w-auto min-w-4 px-1">
					{part}
				</ActionKbd>
			))}
		</span>
	);
}

function EntityRow({
	title,
	subtitle,
}: {
	title: string;
	subtitle: string;
}): React.ReactElement {
	return (
		<div className="min-w-0 flex-1">
			<p className="truncate">{title}</p>
			<p className="truncate text-[12px] text-text-sub-600">{subtitle}</p>
		</div>
	);
}

/**
 * Global ⌘K menu (dashboard `CommandMenuGlobal` look) merged with the
 * console's /search-backed platform search and usage-ranked quick actions.
 * Also owns app-wide shortcuts: G navigation, T theme, ⌘⇧C copy URL.
 */
export function CommandMenuGlobal(): React.ReactElement {
	const [open, setOpen] = React.useState(false);
	const [search, setSearch] = React.useState("");
	const [loading, setLoading] = React.useState(false);
	const [results, setResults] = React.useState<SearchResponse | null>(null);
	const [usageTick, setUsageTick] = React.useState(0);
	const router = useRouter();
	const { setTheme, resolvedTheme } = useTheme();
	const inputRef = React.useRef<HTMLInputElement>(null);
	const debouncedQuery = useDebouncedValue(search.trim(), 200);
	const pageActionGroups = useCommandMenuActions();

	useNavigationShortcuts(router);

	useHotkeys(
		"mod+k",
		(e) => {
			e.preventDefault();
			setOpen((o) => !o);
		},
		{ enableOnFormTags: true },
	);

	React.useEffect(() => {
		const onOpen = (): void => setOpen(true);
		window.addEventListener(OPEN_COMMAND_MENU_EVENT, onOpen);
		return () => window.removeEventListener(OPEN_COMMAND_MENU_EVENT, onOpen);
	}, []);

	useHotkeys("t", (e) => {
		// Pages may bind T themselves and preventDefault; only toggle the theme
		// when nothing else claimed the key during this dispatch.
		const next = resolvedTheme === "light" ? "dark" : "light";
		setTimeout(() => {
			if (!e.defaultPrevented) setTheme(next);
		}, 0);
	});

	const handleCopyUrl = React.useCallback(() => {
		void navigator.clipboard.writeText(window.location.href);
		toast.success("URL copied to clipboard");
		setOpen(false);
	}, []);

	useHotkeys("mod+shift+c", (e) => {
		e.preventDefault();
		handleCopyUrl();
	});

	React.useEffect(() => {
		if (open) {
			setSearch("");
			setResults(null);
			setUsageTick((n) => n + 1);
			requestAnimationFrame(() => inputRef.current?.focus());
		}
	}, [open]);

	// Platform search (users, orgs, domains) for any non-empty query.
	React.useEffect(() => {
		if (!open) return;
		if (debouncedQuery.length < 1) {
			setResults(null);
			setLoading(false);
			return;
		}

		let cancelled = false;
		setLoading(true);
		adminGet<SearchResponse>("/search", { q: debouncedQuery, limit: 8 })
			.then((data) => {
				if (!cancelled) setResults(data);
			})
			.catch(() => {
				if (!cancelled) setResults(EMPTY_RESULTS);
			})
			.finally(() => {
				if (!cancelled) setLoading(false);
			});

		return () => {
			cancelled = true;
		};
	}, [debouncedQuery, open]);

	const navigateTo = React.useCallback(
		(href: string, actionId?: string) => {
			if (actionId) trackQuickAction(actionId);
			setOpen(false);
			if (href === "#" || href === "") return;
			router.push(href);
		},
		[router],
	);

	const quickActions = React.useMemo(() => {
		// usageTick forces a re-read of usage each time the menu opens.
		void usageTick;
		return sortByUsage(CONSOLE_QUICK_ACTIONS, readQuickActionUsage());
	}, [usageTick]);

	const handleThemeSelect = React.useCallback(
		(themeValue: string) => {
			if (themeValue === "toggle") {
				setTheme(resolvedTheme === "light" ? "dark" : "light");
			} else {
				setTheme(themeValue);
			}
			setOpen(false);
		},
		[setTheme, resolvedTheme],
	);

	const appearanceActions: CommandAction[] = React.useMemo(
		() => [
			{
				id: "toggle-theme",
				label: "Toggle Theme",
				icon: resolvedTheme === "dark" ? "sun" : "moon",
				shortcut: { label: "T", keys: ["t"] },
				onSelect: () => handleThemeSelect("toggle"),
			},
			{
				id: "light-theme",
				label: "Light Mode",
				icon: "sun",
				onSelect: () => handleThemeSelect("light"),
			},
			{
				id: "dark-theme",
				label: "Dark Mode",
				icon: "moon",
				onSelect: () => handleThemeSelect("dark"),
			},
			{
				id: "system-theme",
				label: "System Theme",
				icon: "monitor",
				onSelect: () => handleThemeSelect("system"),
			},
		],
		[resolvedTheme, handleThemeSelect],
	);

	const r = results ?? EMPTY_RESULTS;
	const showEntitySearch = debouncedQuery.length > 0;

	return (
		<CommandMenu.Dialog
			open={open}
			onOpenChange={setOpen}
			className="max-h-[min(460px,60vh)]"
			description="Search users, organizations, domains, pages and actions"
		>
			<div className="group/cmd-input flex h-13 w-full items-center gap-3 border-stroke-soft-200 border-b bg-bg-white-0 px-4 dark:border-white/10">
				<Search
					className={cn(
						"size-3.5 shrink-0 text-text-soft-400",
						"transition duration-150 ease-out",
						"group-focus-within/cmd-input:text-text-sub-600",
						loading && "animate-pulse",
					)}
				/>
				<CommandMenu.Input
					ref={inputRef}
					value={search}
					onValueChange={setSearch}
					placeholder="Search users, orgs, domains, or jump to a page…"
				/>
				{search ? (
					<button
						type="button"
						onClick={() => setSearch("")}
						aria-label="Clear search"
						className="flex size-5 shrink-0 items-center justify-center rounded text-text-soft-400 transition-colors hover:text-text-sub-600"
					>
						<X className="size-3.5" strokeWidth={2.25} />
					</button>
				) : null}
			</div>

			<CommandMenu.List>
				{showEntitySearch && loading ? null : (
					<CommandMenu.Empty>
						<div className="flex flex-col items-center gap-2 px-6">
							<Search className="size-8 text-text-disabled-300" />
							<p className="text-label-sm text-text-sub-600">
								No matches for “{debouncedQuery}”
							</p>
							<p className="text-paragraph-xs text-text-soft-400">
								Try a name, email, slug, domain or ID
							</p>
						</div>
					</CommandMenu.Empty>
				)}

				{showEntitySearch && loading && !results ? (
					<div className="px-5 py-4 text-paragraph-sm text-text-sub-600">
						Searching…
					</div>
				) : null}

				{r.organizations.length > 0 ? (
					<CommandMenu.Group heading="Organizations">
						{r.organizations.map((org) => (
							<CommandMenu.Item
								key={`org-${org.id}`}
								value={`org ${org.name} ${org.slug} ${org.id}`}
								keywords={[debouncedQuery]}
								onSelect={() => navigateTo(`/organizations/${org.id}`)}
							>
								<CommandMenu.ItemIcon
									as={Icon}
									name="modules"
									className="size-3.5"
								/>
								<EntityRow
									title={org.name}
									subtitle={`${org.slug} · ${org.status}`}
								/>
							</CommandMenu.Item>
						))}
					</CommandMenu.Group>
				) : null}

				{r.users.length > 0 ? (
					<CommandMenu.Group heading="Users">
						{r.users.map((u) => (
							<CommandMenu.Item
								key={`user-${u.id}`}
								value={`user ${u.name} ${u.email} ${u.id}`}
								keywords={[debouncedQuery]}
								onSelect={() => navigateTo(`/users/${u.id}`)}
							>
								<CommandMenu.ItemIcon
									as={Icon}
									name="users"
									className="size-3.5"
								/>
								<EntityRow
									title={u.name}
									subtitle={`${u.email}${u.banned ? " · banned" : ""}${u.role === "super-admin" ? " · platform admin" : ""}`}
								/>
							</CommandMenu.Item>
						))}
					</CommandMenu.Group>
				) : null}

				{r.domains.length > 0 ? (
					<CommandMenu.Group heading="Domains">
						{r.domains.map((d) => (
							<CommandMenu.Item
								key={`domain-${d.id}`}
								value={`domain ${d.domain} ${d.organizationName} ${d.id}`}
								keywords={[debouncedQuery]}
								onSelect={() =>
									navigateTo(`/domains?q=${encodeURIComponent(d.domain)}`)
								}
							>
								<CommandMenu.ItemIcon
									as={Icon}
									name="globe"
									className="size-3.5"
								/>
								<EntityRow
									title={d.domain}
									subtitle={`${d.organizationName} · ${d.status}`}
								/>
							</CommandMenu.Item>
						))}
					</CommandMenu.Group>
				) : null}

				{/* Page-specific actions, only while the owning page is mounted */}
				{pageActionGroups.map((group) => (
					<CommandMenu.Group key={group.heading} heading={group.heading}>
						{group.actions.map((action) => (
							<CommandMenu.Item
								key={action.id}
								value={`${group.heading} ${action.label}`}
								onSelect={() => {
									setOpen(false);
									action.onSelect();
								}}
								className={cn(action.variant === "danger" && "text-error-base")}
							>
								<CommandMenu.ItemIcon
									as={Icon}
									name={action.icon}
									className="size-3.5"
								/>
								<span className="flex-1 truncate">{action.label}</span>
								{action.shortcut ? (
									<KbdBadge label={action.shortcut.label} />
								) : null}
							</CommandMenu.Item>
						))}
					</CommandMenu.Group>
				))}

				<CommandMenu.Group heading="Quick actions">
					{quickActions.map((action) => (
						<CommandMenu.Item
							key={action.id}
							value={`action ${action.label} ${action.description ?? ""}`}
							onSelect={() => {
								if (action.isSearch) {
									trackQuickAction(action.id);
									setSearch("");
									requestAnimationFrame(() => inputRef.current?.focus());
									return;
								}
								navigateTo(action.href, action.id);
							}}
						>
							<CommandMenu.ItemIcon
								as={Icon}
								name={action.iconName}
								className="size-3.5"
							/>
							<span className="flex-1 truncate">{action.label}</span>
							{action.description ? (
								<span className="ml-auto truncate text-[12px] text-text-soft-400">
									{action.description}
								</span>
							) : null}
						</CommandMenu.Item>
					))}
				</CommandMenu.Group>

				<CommandMenu.Group heading="Pages">
					{ADMIN_NAV.map((item) => (
						<CommandMenu.Item
							key={item.href}
							value={`page ${item.label}`}
							onSelect={() => navigateTo(item.href)}
						>
							<CommandMenu.ItemIcon
								as={Icon}
								name={item.iconName}
								className="size-3.5"
							/>
							<span className="flex-1 truncate">{item.label}</span>
							{item.shortcut ? <KbdBadge label={item.shortcut.label} /> : null}
						</CommandMenu.Item>
					))}
				</CommandMenu.Group>

				<CommandMenu.Group heading="Appearance">
					{appearanceActions.map((action) => (
						<CommandMenu.Item
							key={action.id}
							value={`Appearance ${action.label}`}
							onSelect={action.onSelect}
						>
							<CommandMenu.ItemIcon
								as={Icon}
								name={action.icon}
								className="size-3.5"
							/>
							<span className="flex-1 truncate">{action.label}</span>
							{action.shortcut ? (
								<KbdBadge label={action.shortcut.label} />
							) : null}
						</CommandMenu.Item>
					))}
				</CommandMenu.Group>

				<CommandMenu.Group heading="Actions">
					<CommandMenu.Item
						value="Actions Copy Current URL"
						onSelect={handleCopyUrl}
					>
						<CommandMenu.ItemIcon as={Icon} name="link" className="size-3.5" />
						<span className="flex-1 truncate">Copy Current URL</span>
						<KbdBadge label="⌘⇧C" />
					</CommandMenu.Item>
				</CommandMenu.Group>
			</CommandMenu.List>

			<CommandMenu.Footer className="justify-between">
				<div className="flex items-center gap-4">
					<div className="flex items-center gap-1.5">
						<ActionKbd className="w-auto min-w-4 px-1">
							<ArrowUp className="size-3" />
						</ActionKbd>
						<ActionKbd className="w-auto min-w-4 px-1">
							<ArrowDown className="size-3" />
						</ActionKbd>
						<span className="text-[11px] text-text-soft-400">Navigate</span>
					</div>
					<div className="flex items-center gap-1.5">
						<ActionKbd className="w-auto min-w-4 px-1">
							<CornerDownLeft className="size-3" />
						</ActionKbd>
						<span className="text-[11px] text-text-soft-400">Open</span>
					</div>
				</div>
				<div className="flex items-center gap-1.5">
					<ActionKbd className="lowercase! w-auto min-w-0 px-1 font-sans text-[10px]">
						esc
					</ActionKbd>
					<span className="text-[11px] text-text-soft-400">Close</span>
				</div>
			</CommandMenu.Footer>
		</CommandMenu.Dialog>
	);
}
