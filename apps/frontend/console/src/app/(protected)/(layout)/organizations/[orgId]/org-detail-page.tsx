"use client";

import {
	AbuseActionDrawer,
	type AbuseActionKind,
	useAbuseActionDrawer,
} from "@fe/console/components/abuse/abuse-action-drawer";
import { DetailError } from "@fe/console/components/kit/detail-error";
import {
	DetailLayout,
	type DetailTab,
	useDetailTab,
} from "@fe/console/components/kit/detail-layout";
import { SuspectionDrawer } from "@fe/console/components/suspection-drawer";
import { useOrgAbuseSummary } from "@fe/console/lib/abuse";
import { Skeleton } from "@reloop/ui/skeleton";
import { useParams } from "next/navigation";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import {
	ConvertPlanPanel,
	DomainBlockPanel,
	DomainCapPanel,
	DowngradePanel,
	SuspendPanel,
	TopupPanel,
	UnblockSendingPanel,
} from "./components/org-action-panels";
import {
	RestrictionBanner,
	SendingBlockBanner,
	SuspectBanner,
} from "./components/org-banners";
import {
	OrgAvatar,
	type OrgHeaderHandlers,
	OrgHeaderMeta,
	OrgPrimaryActions,
	useOrgOverflowActions,
} from "./components/org-header";
import { useOrgDetail, useOrgTabs } from "./hooks/use-org-detail";
import { OrgSendingIps } from "./org-sending-ips";
import { AbuseTab } from "./tabs/abuse";
import { ApiKeysTab } from "./tabs/api-keys";
import { AuditTab } from "./tabs/audit";
import { DomainsTab } from "./tabs/domains";
import { EmailsTab } from "./tabs/emails";
import { MembersTab } from "./tabs/members";
import { OverviewTab } from "./tabs/overview";
import { SupportTab } from "./tabs/support";
import { TemplatesTab } from "./tabs/templates";
import { WebhooksTab } from "./tabs/webhooks";
import type { BlockTarget, CapTarget, TabId } from "./types";

function OrgDetailSkeleton(): ReactElement {
	return (
		<div className="mx-auto w-full max-w-[1280px] pb-8" aria-busy>
			<Skeleton className="mb-4 h-4 w-16" />
			<div className="flex items-start gap-3">
				<Skeleton className="h-10 w-10 rounded-xl" />
				<div className="space-y-2">
					<Skeleton className="h-7 w-56 max-w-full" />
					<Skeleton className="h-4 w-80 max-w-full" />
				</div>
			</div>
			<div className="mt-6 flex gap-5">
				{Array.from({ length: 6 }).map((_, i) => (
					<Skeleton key={`tab-${i}`} className="h-4 w-16" />
				))}
			</div>
			<Skeleton className="mt-6 h-40 w-full rounded-[18px]" />
			<div className="mt-4 grid gap-4 lg:grid-cols-2">
				<Skeleton className="h-72 w-full rounded-[18px]" />
				<Skeleton className="h-72 w-full rounded-[18px]" />
			</div>
		</div>
	);
}

export default function OrganizationDetailPage(): ReactElement {
	const params = useParams<{ orgId: string }>();
	const orgId = params.orgId;
	const [suspendOpen, setSuspendOpen] = useState(false);
	const [suspectOpen, setSuspectOpen] = useState(false);
	const [unblockOpen, setUnblockOpen] = useState(false);
	const [topupOpen, setTopupOpen] = useState(false);
	const [convertOpen, setConvertOpen] = useState(false);
	const [downgradeOpen, setDowngradeOpen] = useState(false);
	// Shared by the Overview warm-up card and the Domains tab.
	const [capTarget, setCapTarget] = useState<CapTarget | null>(null);
	const [blockTarget, setBlockTarget] = useState<BlockTarget | null>(null);
	const [blockMessage, setBlockMessage] = useState("");

	const { data, isLoading, error, mutate } = useOrgDetail(orgId);
	const { data: abuseSummary } = useOrgAbuseSummary(data);
	const abuseDrawer = useAbuseActionDrawer();
	const showAbuseDrawer = abuseDrawer.show;
	const openAbuseAction = useCallback(
		(kind: AbuseActionKind) => {
			if (!data) return;
			showAbuseDrawer({
				kind,
				organizationId: data.id,
				name: data.name,
				slug: data.slug,
			});
		},
		[data, showAbuseDrawer],
	);
	const orgTabs = useOrgTabs(data, abuseSummary?.openEvents);
	const tabs = useMemo<DetailTab[]>(
		() => orgTabs.map((t) => ({ value: t.id, label: t.label, count: t.count })),
		[orgTabs],
	);
	const [activeTab, setActiveTab] = useDetailTab(tabs);
	const tab = activeTab as TabId;

	const handlers = useMemo<OrgHeaderHandlers>(
		() => ({
			onConvert: () => setConvertOpen(true),
			onDowngrade: () => setDowngradeOpen(true),
			onTopup: () => setTopupOpen(true),
			onSuspend: () => setSuspendOpen(true),
			onUnblock: () => setUnblockOpen(true),
			onSuspect: () => setSuspectOpen(true),
		}),
		[],
	);
	const overflowActions = useOrgOverflowActions(data, mutate, handlers);

	if (isLoading) return <OrgDetailSkeleton />;

	if (error || !data) {
		return (
			<DetailError
				backHref="/organizations"
				backLabel="Organizations"
				title="Couldn’t load this organization"
				description="The admin API did not respond, or the organization does not exist."
				onRetry={() => void mutate()}
			/>
		);
	}

	return (
		<DetailLayout
			backHref="/organizations"
			backLabel="Organizations"
			icon={<OrgAvatar data={data} />}
			title={data.name}
			meta={<OrgHeaderMeta data={data} />}
			actions={
				<OrgPrimaryActions
					data={data}
					onConvert={handlers.onConvert}
					onDowngrade={handlers.onDowngrade}
					onTopup={handlers.onTopup}
				/>
			}
			overflowActions={overflowActions}
			tabs={tabs}
			activeTab={activeTab}
			onTabChange={setActiveTab}
			beforeTabs={
				data.isSuspect || data.sendingBlock || abuseSummary?.restricted ? (
					<>
						<RestrictionBanner
							restriction={abuseSummary?.restricted}
							onLift={() => openAbuseAction("lift")}
							onReview={
								tab === "abuse" ? undefined : () => setActiveTab("abuse")
							}
						/>
						<SuspectBanner data={data} onEdit={() => setSuspectOpen(true)} />
						<SendingBlockBanner
							data={data}
							onUnblock={() => setUnblockOpen(true)}
						/>
					</>
				) : null
			}
		>
			<div className="space-y-5">
				{tab === "overview" ? (
					<OverviewTab
						data={data}
						onRequestCap={setCapTarget}
						onTopup={() => setTopupOpen(true)}
						onNavigate={setActiveTab}
					/>
				) : null}
				{tab === "members" ? <MembersTab data={data} /> : null}
				{tab === "domains" ? (
					<DomainsTab
						data={data}
						mutate={mutate}
						onRequestCap={setCapTarget}
						onRequestBlock={(target) => {
							setBlockMessage("");
							setBlockTarget(target);
						}}
					/>
				) : null}
				{tab === "dedicated-ips" ? (
					<OrgSendingIps
						organizationId={data.id}
						organizationName={data.name}
					/>
				) : null}
				{tab === "api-keys" ? <ApiKeysTab data={data} /> : null}
				{tab === "templates" ? <TemplatesTab data={data} /> : null}
				{tab === "emails" ? <EmailsTab data={data} /> : null}
				{tab === "webhooks" ? <WebhooksTab data={data} /> : null}
				{tab === "support" ? <SupportTab data={data} /> : null}
				{tab === "abuse" ? (
					<AbuseTab
						data={data}
						summary={abuseSummary}
						onAction={openAbuseAction}
					/>
				) : null}
				{tab === "audit" ? <AuditTab data={data} /> : null}
			</div>

			<UnblockSendingPanel
				data={data}
				open={unblockOpen}
				onClose={() => setUnblockOpen(false)}
				mutate={mutate}
			/>
			<SuspendPanel
				data={data}
				open={suspendOpen}
				onClose={() => setSuspendOpen(false)}
				mutate={mutate}
			/>
			<TopupPanel
				data={data}
				open={topupOpen}
				onClose={() => setTopupOpen(false)}
				mutate={mutate}
			/>
			<ConvertPlanPanel
				data={data}
				open={convertOpen}
				onClose={() => setConvertOpen(false)}
				mutate={mutate}
			/>
			<DowngradePanel
				data={data}
				open={downgradeOpen}
				onClose={() => setDowngradeOpen(false)}
				mutate={mutate}
			/>
			<DomainCapPanel
				target={capTarget}
				onChange={setCapTarget}
				mutate={mutate}
			/>
			<DomainBlockPanel
				target={blockTarget}
				message={blockMessage}
				onMessageChange={setBlockMessage}
				onClose={() => setBlockTarget(null)}
				mutate={mutate}
			/>

			<AbuseActionDrawer
				target={abuseDrawer.target}
				open={abuseDrawer.open}
				onClose={abuseDrawer.close}
			/>

			<SuspectionDrawer
				open={suspectOpen}
				onOpenChange={setSuspectOpen}
				entityType="organization"
				entityId={data.id}
				entityName={data.name}
				entityIdentifier={data.slug}
				initialIsSuspect={data.isSuspect}
				initialReason={data.suspectReason}
				initialSeverity={data.suspectSeverity}
				initialCategory={data.suspectCategory}
				associatedCount={data.counts.members}
				onSuccess={() => mutate()}
			/>
		</DetailLayout>
	);
}
