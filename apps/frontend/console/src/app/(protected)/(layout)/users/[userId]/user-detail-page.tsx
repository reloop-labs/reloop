"use client";

import { AnimatedBackButton } from "@fe/console/components/kit/animated-back-button";
import { DetailError } from "@fe/console/components/kit/detail-error";
import {
	DetailLayout,
	type DetailTab,
	useDetailTab,
} from "@fe/console/components/kit/detail-layout";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { SuspectionDrawer } from "@fe/console/components/suspection-drawer";
import { Skeleton } from "@reloop/ui/skeleton";
import { useParams, useRouter } from "next/navigation";
import { useCallback, useMemo, useState } from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { ConvertPlanPanel } from "./components/convert-plan-panel";
import { SuspectBanner } from "./components/suspect-banner";
import {
	BanUserPanel,
	ImpersonateUserPanel,
	PromoteUserPanel,
} from "./components/user-action-panels";
import {
	UserHeadingActions,
	UserHeadingIcon,
	UserHeadingMeta,
	useUserOverflowActions,
} from "./components/user-heading";
import { UserMetrics } from "./components/user-metrics";
import { useUserDetail } from "./hooks/use-user-detail";
import { ApiKeysTab } from "./tabs/api-keys-tab";
import { OrganizationsTab } from "./tabs/organizations-tab";
import { OverviewTab } from "./tabs/overview-tab";
import { SupportTab } from "./tabs/support-tab";
import { type ConvertMode, TABS } from "./types";

const TAB_ICONS: Record<string, string> = {
	overview: "layout-grid",
	organizations: "modules",
	"api-keys": "key",
	support: "headset",
};

function UserDetailSkeleton(): React.JSX.Element {
	return (
		<div className="mx-auto w-full max-w-[1280px] pb-8" aria-busy>
			<div className="-ml-0.5 mb-3">
				<AnimatedBackButton label="Users" fallbackHref="/users" />
			</div>
			<div className="flex items-start gap-3">
				<Skeleton className="size-10 rounded-full" />
				<div className="space-y-2">
					<Skeleton className="h-7 w-56 max-w-full" />
					<Skeleton className="h-4 w-80 max-w-full" />
				</div>
			</div>
			<Skeleton className="mt-6 h-9 w-96 max-w-full" />
			<Skeleton className="mt-5 h-28 w-full rounded-[18px]" />
			<div className="mt-4 grid gap-4 lg:grid-cols-2">
				<Skeleton className="h-72 rounded-[18px]" />
				<Skeleton className="h-72 rounded-[18px]" />
			</div>
		</div>
	);
}

export default function UserDetailPage(): React.JSX.Element {
	const params = useParams<{ userId: string }>();
	const userId = params.userId;
	const router = useRouter();
	const [banOpen, setBanOpen] = useState(false);
	const [suspectOpen, setSuspectOpen] = useState(false);
	const [promoteOpen, setPromoteOpen] = useState(false);
	const [impersonateOpen, setImpersonateOpen] = useState(false);
	const [convertOrgId, setConvertOrgId] = useState<string | null>(null);
	const [convertMode, setConvertMode] = useState<ConvertMode>("comped");
	const [convertReason, setConvertReason] = useState("");

	const { data, isLoading, error, mutate } = useUserDetail(userId);

	const tabs = useMemo<DetailTab[]>(
		() =>
			TABS.map((t) => ({
				value: t.id,
				label: t.label,
				icon: TAB_ICONS[t.id],
				count: !data
					? undefined
					: t.id === "organizations"
						? data.organizations.length
						: t.id === "api-keys"
							? data.apiKeys.length
							: t.id === "support"
								? data.supportConversations.length
								: undefined,
			})),
		[data],
	);
	const [tab, setTab] = useDetailTab(tabs);

	const refresh = useCallback(() => {
		void mutate();
	}, [mutate]);
	const openBan = useCallback(() => setBanOpen(true), []);
	const openPromote = useCallback(() => setPromoteOpen(true), []);
	const openSuspect = useCallback(() => setSuspectOpen(true), []);
	const openImpersonate = useCallback(() => setImpersonateOpen(true), []);

	const overflowActions = useUserOverflowActions({
		user: data,
		onChanged: refresh,
		onBan: openBan,
		onPromote: openPromote,
		onSuspect: openSuspect,
	});

	const primaryOrg = data
		? (data.organizations.find((o) => o.id === data.activeOrganizationId) ??
			data.organizations[0] ??
			null)
		: null;

	useHotkeys(
		"i",
		(e) => {
			if (!data) return;
			e.preventDefault();
			openImpersonate();
		},
		{ enableOnFormTags: false },
		[data, openImpersonate],
	);

	const commandActions = useMemo<CommandAction[]>(() => {
		if (!data) return [];
		return [
			{
				id: "user-impersonate",
				label: `Impersonate ${data.email}`,
				icon: "user-circle",
				shortcut: { label: "I", keys: ["i"] },
				onSelect: openImpersonate,
			},
			...(primaryOrg
				? [
						{
							id: "user-primary-org",
							label: "Open primary org hub",
							icon: "modules",
							onSelect: () => router.push(`/organizations/${primaryOrg.id}`),
						},
					]
				: []),
			...overflowActions.map((a) => ({
				id: `user-${a.id}`,
				label: a.label,
				icon: a.icon,
				variant: a.isDanger ? ("danger" as const) : ("default" as const),
				onSelect: a.onSelect,
			})),
		];
	}, [data, openImpersonate, overflowActions, primaryOrg, router]);
	useRegisterCommandActions("user-detail", "User", commandActions);

	if (isLoading) return <UserDetailSkeleton />;

	if (error || !data) {
		return (
			<DetailError
				backHref="/users"
				backLabel="Users"
				title="Failed to load user"
				description="They may not exist, or the admin API is down."
				onRetry={refresh}
			/>
		);
	}

	return (
		<DetailLayout
			backHref="/users"
			backLabel="Users"
			title={data.name}
			icon={<UserHeadingIcon user={data} />}
			meta={<UserHeadingMeta user={data} />}
			actions={
				<UserHeadingActions
					primaryOrg={primaryOrg}
					onImpersonate={openImpersonate}
				/>
			}
			overflowActions={overflowActions}
			tabs={tabs}
			activeTab={tab}
			onTabChange={setTab}
			beforeTabs={
				data.isSuspect ? (
					<SuspectBanner user={data} onEdit={openSuspect} />
				) : null
			}
		>
			<div className="space-y-4">
				{banOpen ? (
					<BanUserPanel
						user={data}
						onClose={() => setBanOpen(false)}
						onChanged={refresh}
					/>
				) : null}

				{promoteOpen ? (
					<PromoteUserPanel
						user={data}
						onClose={() => setPromoteOpen(false)}
						onChanged={refresh}
					/>
				) : null}

				{impersonateOpen ? (
					<ImpersonateUserPanel
						user={data}
						onClose={() => setImpersonateOpen(false)}
					/>
				) : null}

				{convertOrgId ? (
					<ConvertPlanPanel
						user={data}
						convertOrgId={convertOrgId}
						convertMode={convertMode}
						onConvertModeChange={setConvertMode}
						convertReason={convertReason}
						onConvertReasonChange={setConvertReason}
						onClose={() => setConvertOrgId(null)}
						onConverted={() => {
							setConvertOrgId(null);
							setConvertReason("");
							void mutate();
						}}
					/>
				) : null}

				{tab === "overview" ? (
					<>
						<UserMetrics user={data} primaryOrg={primaryOrg} />
						<OverviewTab
							user={data}
							primaryOrg={primaryOrg}
							onViewOrganizations={() => setTab("organizations")}
							onConvert={setConvertOrgId}
						/>
					</>
				) : null}

				{tab === "organizations" ? (
					<OrganizationsTab user={data} onConvert={setConvertOrgId} />
				) : null}

				{tab === "api-keys" ? <ApiKeysTab user={data} /> : null}

				{tab === "support" ? <SupportTab user={data} /> : null}
			</div>

			<SuspectionDrawer
				open={suspectOpen}
				onOpenChange={setSuspectOpen}
				entityType="user"
				entityId={data.id}
				entityName={data.name}
				entityIdentifier={data.email}
				initialIsSuspect={data.isSuspect}
				initialReason={data.suspectReason}
				initialSeverity={data.suspectSeverity}
				initialCategory={data.suspectCategory}
				associatedCount={data.organizations.length}
				onSuccess={() => mutate()}
			/>
		</DetailLayout>
	);
}
