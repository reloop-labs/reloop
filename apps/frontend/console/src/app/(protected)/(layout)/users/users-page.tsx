"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { DataTable } from "@fe/console/components/kit/data-table";
import { FilterChip } from "@fe/console/components/kit/filter-chip";
import {
	type OverflowAction,
	OverflowActionsMenu,
} from "@fe/console/components/kit/overflow-actions-menu";
import {
	CountChip,
	PageContainer,
	PageHeader,
} from "@fe/console/components/kit/page-header";
import { EmptyState, ErrorState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { TableFooter } from "@fe/console/components/kit/table-footer";
import {
	RefreshButton,
	Toolbar,
	ToolbarSearch,
} from "@fe/console/components/kit/toolbar";
import { useClampPage } from "@fe/console/components/kit/use-clamp-page";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { SuspectionDrawer } from "@fe/console/components/suspection-drawer";
import { adminErrorMessage, adminGet } from "@fe/console/lib/admin-api";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import { authClient } from "@reloop/auth/client";
import { DEFAULT_USER_ROLE, PLATFORM_ADMIN_ROLE } from "@reloop/auth/roles";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type AdminUser = {
	id: string;
	name: string;
	email: string;
	role?: string | null;
	banned?: boolean | null;
	banReason?: string | null;
	createdAt?: string | Date;
	isSuspect?: boolean;
	suspectReason?: string | null;
	suspectSeverity?: "low" | "medium" | "high" | "critical" | null;
	suspectCategory?: "spam" | "phishing" | "fraud" | "abuse" | "other" | null;
	suspectUpdatedAt?: string | Date | null;
	organizationCount?: number;
};

type UsersResponse = { items: AdminUser[]; total: number };

const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [20, 50, 100];

const SORT_OPTIONS = [
	{ label: "Newest first", value: "newest" },
	{ label: "Oldest first", value: "oldest" },
	{ label: "Email (A → Z)", value: "email_asc" },
	{ label: "Email (Z → A)", value: "email_desc" },
	{ label: "Name (A → Z)", value: "name_asc" },
	{ label: "Name (Z → A)", value: "name_desc" },
];

const STATUS_OPTIONS = [
	{ label: "Active", value: "active" },
	{ label: "Banned", value: "banned" },
	{ label: "Suspects only", value: "suspect" },
];

const ROLE_OPTIONS = [
	{ label: "Super-admin", value: PLATFORM_ADMIN_ROLE },
	{ label: "User", value: DEFAULT_USER_ROLE },
];

const SEARCH_FIELD_OPTIONS = [
	{ label: "Email", value: "email" },
	{ label: "Name", value: "name" },
];

function getSortParams(sortKey: string): {
	sortBy: "createdAt" | "email" | "name";
	sortDirection: "asc" | "desc";
} {
	switch (sortKey) {
		case "oldest":
			return { sortBy: "createdAt", sortDirection: "asc" };
		case "email_asc":
			return { sortBy: "email", sortDirection: "asc" };
		case "email_desc":
			return { sortBy: "email", sortDirection: "desc" };
		case "name_asc":
			return { sortBy: "name", sortDirection: "asc" };
		case "name_desc":
			return { sortBy: "name", sortDirection: "desc" };
		default:
			return { sortBy: "createdAt", sortDirection: "desc" };
	}
}

const columns: ColumnDef<AdminUser, unknown>[] = [
	{
		id: "user",
		header: "User",
		meta: { width: "minmax(260px,1.8fr)", skeleton: "h-4 w-44" },
		cell: ({ row }) => {
			const user = row.original;
			return (
				<div className="min-w-0">
					<Link
						href={`/users/${user.id}`}
						className="block truncate font-medium text-text-strong-950 hover:underline"
					>
						{user.name || "Unnamed"}
					</Link>
					<p className="truncate text-[12px] text-text-sub-600">{user.email}</p>
					{user.banned && user.banReason ? (
						<p className="mt-0.5 truncate text-[11px] text-error-base">
							Ban reason: {user.banReason}
						</p>
					) : null}
				</div>
			);
		},
	},
	{
		id: "role",
		header: "Role",
		meta: { width: "120px", skeleton: "h-5 w-16 rounded-full" },
		cell: ({ row }) => (
			<StatusPill status={row.original.role || DEFAULT_USER_ROLE} />
		),
	},
	{
		id: "status",
		header: "Status",
		meta: { width: "160px", skeleton: "h-5 w-16 rounded-full" },
		cell: ({ row }) => {
			const user = row.original;
			return (
				<div className="flex flex-col items-start gap-1">
					<StatusPill status={user.banned ? "banned" : "active"} />
					{user.isSuspect ? (
						<StatusPill
							status={
								user.suspectCategory
									? `suspect (${user.suspectCategory})`
									: "suspect"
							}
							tone="red"
						/>
					) : null}
				</div>
			);
		},
	},
	{
		id: "orgs",
		header: "Orgs",
		meta: { width: "70px", skeleton: "h-4 w-6" },
		cell: ({ row }) => (
			<span className="text-text-strong-950 tabular-nums">
				{row.original.organizationCount ?? "-"}
			</span>
		),
	},
	{
		id: "createdAt",
		header: "Joined",
		meta: { width: "110px", skeleton: "h-4 w-16" },
		cell: ({ row }) => (
			<span
				className="text-[12px] text-text-sub-600 tabular-nums"
				title={formatDateTime(row.original.createdAt)}
			>
				{formatRelativeTime(row.original.createdAt)}
			</span>
		),
	},
];

export default function UsersPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [searchField, setSearchField] = useQueryState(
		"searchField",
		parseAsString.withDefault("email"),
	);
	const [status, setStatus] = useQueryState(
		"status",
		parseAsString.withDefault("all"),
	);
	const [role, setRole] = useQueryState(
		"role",
		parseAsString.withDefault("all"),
	);
	const [sort, setSort] = useQueryState(
		"sort",
		parseAsString.withDefault("newest"),
	);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);

	const [suspectTarget, setSuspectTarget] = useState<AdminUser | null>(null);
	const [banTarget, setBanTarget] = useState<AdminUser | null>(null);
	const [promoteTarget, setPromoteTarget] = useState<AdminUser | null>(null);
	const [impersonateTarget, setImpersonateTarget] = useState<AdminUser | null>(
		null,
	);

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * safeLimit);

	const { data, error, isLoading, isValidating, mutate } =
		useSWR<UsersResponse>(
			["/users", q, searchField, status, role, sort, page, safeLimit],
			() => {
				const sortParams = getSortParams(sort);
				return adminGet<UsersResponse>("/users", {
					limit: safeLimit,
					offset,
					sortBy: sortParams.sortBy,
					sortDirection: sortParams.sortDirection,
					q: q.trim() || undefined,
					searchField: searchField === "name" ? "name" : "email",
					role: role !== "all" ? role : undefined,
					status: status !== "all" ? status : undefined,
				});
			},
			{
				keepPreviousData: true,
				onError: (err) =>
					toast.error(adminErrorMessage(err), { id: "users-load-error" }),
			},
		);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	const reload = useCallback(() => {
		void mutate();
	}, [mutate]);

	const isFiltered =
		Boolean(q) ||
		status !== "all" ||
		role !== "all" ||
		sort !== "newest" ||
		searchField !== "email";

	const clearFilters = useCallback(() => {
		void setQ(null);
		void setSearchField(null);
		void setStatus(null);
		void setRole(null);
		void setSort(null);
		void setPage(null);
	}, [setPage, setQ, setRole, setSearchField, setSort, setStatus]);

	/** Single-select chip → nuqs param; clearing (or picking the default) drops it from the URL. */
	const bindChip = useCallback(
		(
			setter: (v: string | null) => Promise<URLSearchParams>,
			fallback: string,
		) =>
			(values: string[]) => {
				const next = values[0];
				void setter(next && next !== fallback ? next : null);
				void setPage(null);
			},
		[setPage],
	);

	/** Quick views (were the segmented tabs): one status/role combo at a time. */
	const applyView = useCallback(
		(nextStatus: string | null, nextRole: string | null) => {
			void setStatus(nextStatus);
			void setRole(nextRole);
			void setPage(null);
		},
		[setPage, setRole, setStatus],
	);

	const unban = useCallback(
		async (user: AdminUser) => {
			const { error: err } = await authClient.admin.unbanUser({
				userId: user.id,
			});
			if (err) {
				toast.error(err.message || "Failed to unban");
				return;
			}
			toast.success("User unbanned");
			reload();
		},
		[reload],
	);

	const demote = useCallback(
		async (user: AdminUser) => {
			const { error: err } = await authClient.admin.setRole({
				userId: user.id,
				role: DEFAULT_USER_ROLE,
			});
			if (err) {
				toast.error(err.message || "Failed to demote");
				return;
			}
			toast.success("Removed super-admin role");
			reload();
		},
		[reload],
	);

	const rowActions = useCallback(
		(user: AdminUser): OverflowAction[] => [
			{
				id: "open",
				label: "Open hub",
				icon: "arrow-right",
				onSelect: () => router.push(`/users/${user.id}`),
			},
			{
				id: "suspect",
				label: user.isSuspect ? "Edit suspect status" : "Mark as suspect",
				icon: "shield",
				onSelect: () => setSuspectTarget(user),
			},
			user.role !== PLATFORM_ADMIN_ROLE
				? {
						id: "promote",
						label: "Make super-admin",
						icon: "shield-check",
						onSelect: () => setPromoteTarget(user),
					}
				: {
						id: "demote",
						label: "Remove super-admin",
						icon: "user-minus",
						onSelect: () => void demote(user),
					},
			{
				id: "impersonate",
				label: "Impersonate",
				icon: "user-circle",
				onSelect: () => setImpersonateTarget(user),
			},
			user.banned
				? {
						id: "unban",
						label: "Unban",
						icon: "rotate-cw",
						onSelect: () => void unban(user),
					}
				: {
						id: "ban",
						label: "Ban",
						icon: "slash",
						isDanger: true,
						onSelect: () => setBanTarget(user),
					},
		],
		[demote, router, unban],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "users-suspects",
				label: "Show suspect users",
				icon: "shield",
				onSelect: () => applyView("suspect", null),
			},
			{
				id: "users-banned",
				label: "Show banned users",
				icon: "slash",
				onSelect: () => applyView("banned", null),
			},
			{
				id: "users-super-admins",
				label: "Show super-admins",
				icon: "shield-check",
				onSelect: () => applyView(null, PLATFORM_ADMIN_ROLE),
			},
			{
				id: "users-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[applyView, clearFilters],
	);
	useRegisterCommandActions("users", "Users", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Users"
				meta={
					data ? (
						<CountChip>
							{total.toLocaleString()} {isFiltered ? "matching" : "total"}
						</CountChip>
					) : null
				}
				description="Every person on the platform. Open a hub for memberships, API keys, support, ban, and impersonation."
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload users from the server."
					/>
				}
			>
				<ToolbarSearch
					placeholder={`Search by ${searchField === "name" ? "name" : "email"}…`}
					ariaLabel="Search users"
				/>
				<FilterChip
					title="Search in"
					multiple={false}
					options={SEARCH_FIELD_OPTIONS}
					selectedValues={searchField !== "email" ? [searchField] : []}
					onSelectedValuesChange={bindChip(setSearchField, "email")}
				/>
				<FilterChip
					title="Status"
					multiple={false}
					options={STATUS_OPTIONS}
					selectedValues={status !== "all" ? [status] : []}
					onSelectedValuesChange={bindChip(setStatus, "all")}
				/>
				<FilterChip
					title="Role"
					multiple={false}
					options={ROLE_OPTIONS}
					selectedValues={role !== "all" ? [role] : []}
					onSelectedValuesChange={bindChip(setRole, "all")}
				/>
				<FilterChip
					title="Sort"
					multiple={false}
					options={SORT_OPTIONS}
					selectedValues={sort !== "newest" ? [sort] : []}
					onSelectedValuesChange={bindChip(setSort, "newest")}
				/>
			</Toolbar>

			{banTarget ? (
				<ActionDrawer
					open
					title={`Ban ${banTarget.email}?`}
					description="They will be unable to sign in until unbanned."
					confirmLabel="Ban user"
					destructive
					onClose={() => setBanTarget(null)}
					onConfirm={async () => {
						const { error: err } = await authClient.admin.banUser({
							userId: banTarget.id,
							banReason: "Banned by platform admin",
						});
						if (err) {
							toast.error(err.message || "Failed to ban user");
							return;
						}
						toast.success("User banned");
						setBanTarget(null);
						reload();
					}}
				/>
			) : null}

			{promoteTarget ? (
				<ActionDrawer
					open
					title={`Promote ${promoteTarget.email}?`}
					description="Grants platform super-admin access across all organizations."
					confirmLabel="Make super-admin"
					onClose={() => setPromoteTarget(null)}
					onConfirm={async () => {
						const { error: err } = await authClient.admin.setRole({
							userId: promoteTarget.id,
							role: PLATFORM_ADMIN_ROLE,
						});
						if (err) {
							toast.error(err.message || "Failed to promote user");
							return;
						}
						toast.success("User promoted to super-admin");
						setPromoteTarget(null);
						reload();
					}}
				/>
			) : null}

			{impersonateTarget ? (
				<ActionDrawer
					open
					title={`Impersonate ${impersonateTarget.email}?`}
					description="You will leave the console for the customer dashboard. A banner stays visible until you stop."
					confirmLabel="Start impersonation"
					destructive
					onClose={() => setImpersonateTarget(null)}
					onConfirm={async () => {
						const { error: err } = await authClient.admin.impersonateUser({
							userId: impersonateTarget.id,
						});
						if (err) {
							toast.error(err.message || "Failed to impersonate");
							return;
						}
						toast.success("Impersonation started");
						window.location.href = "/dashboard";
					}}
				/>
			) : null}

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load users"
						description="The admin API did not respond. Check your session and try again."
						onRetry={reload}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(user) => user.id}
					isLoading={isLoading}
					loadingRows={8}
					getRowHref={(user) => `/users/${user.id}`}
					isRowActive={(user) =>
						user.id === banTarget?.id ||
						user.id === promoteTarget?.id ||
						user.id === impersonateTarget?.id ||
						user.id === suspectTarget?.id
					}
					renderRowActions={(user) => (
						<OverflowActionsMenu
							actions={rowActions(user)}
							label={`Actions for ${user.email}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "users"}
							title={isFiltered ? "No users found" : "No users yet"}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Users appear here as people sign up."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						<TableFooter
							total={total}
							isLoading={isLoading || isValidating}
							itemName="users"
							defaultLimit={DEFAULT_LIMIT}
							pageSizeOptions={PAGE_SIZES}
						/>
					}
				/>
			)}

			{suspectTarget ? (
				<SuspectionDrawer
					open={Boolean(suspectTarget)}
					onOpenChange={(open) => !open && setSuspectTarget(null)}
					entityType="user"
					entityId={suspectTarget.id}
					entityName={suspectTarget.name}
					entityIdentifier={suspectTarget.email}
					initialIsSuspect={suspectTarget.isSuspect}
					initialReason={suspectTarget.suspectReason}
					initialSeverity={suspectTarget.suspectSeverity}
					initialCategory={suspectTarget.suspectCategory}
					associatedCount={suspectTarget.organizationCount}
					onSuccess={reload}
				/>
			) : null}
		</PageContainer>
	);
}
