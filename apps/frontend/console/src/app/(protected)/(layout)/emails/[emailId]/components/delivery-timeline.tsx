"use client";

import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import { Fragment, type ReactElement, useMemo } from "react";
import { formatTimelineDate } from "../format";
import type { EmailDetailData } from "../types";

export function DeliveryTimeline({
	email,
	isLoading,
}: {
	email: EmailDetailData | undefined;
	isLoading: boolean;
}): ReactElement {
	const events = email?.events ?? [];
	const isFailed = Boolean(
		(email?.errorMessage &&
			!email.errorMessage.startsWith("outcome_unknown:")) ||
			email?.failedAt ||
			events.some(
				(e) =>
					e.type === "bounced" || e.type === "failed" || e.type === "complaint",
			),
	);

	const stamped = useMemo(() => {
		const list = [...events];
		if (email?.sentAt && !list.find((e) => e.type === "sent")) {
			list.push({
				id: "synth-sent",
				type: "sent",
				createdAt: email.sentAt,
				metadata: {},
			});
		}
		if (
			!isFailed &&
			email?.deliveredAt &&
			!list.find((e) => e.type === "delivered")
		) {
			list.push({
				id: "synth-delivered",
				type: "delivered",
				createdAt: email.deliveredAt,
				metadata: {},
			});
		}
		if (isFailed && !list.find((e) => e.type === "failed")) {
			list.push({
				id: "synth-failed",
				type: "failed",
				createdAt: email?.failedAt || email?.sentAt || email?.createdAt || "",
				metadata: {},
			});
		}
		return list;
	}, [email, events, isFailed]);

	const steps = isFailed
		? [
				{ id: "sent", type: "sent", label: "Sent", icon: "send-1" },
				{ id: "failed", type: "failed", label: "Failed", icon: "cross-circle" },
			]
		: [
				{ id: "sent", type: "sent", label: "Sent", icon: "send-1" },
				{
					id: "delivered",
					type: "delivered",
					label: "Delivered",
					icon: "check-circle",
				},
				{ id: "opened", type: "opened", label: "Opened", icon: "mail-open" },
				{
					id: "clicked",
					type: "clicked",
					label: "Clicked",
					icon: "cursor-click",
				},
			];

	const iconStyles = (type: string, completed: boolean) => {
		if (!completed) {
			return "border-stroke-soft-200 bg-bg-weak-50 text-text-sub-600 dark:border-stroke-soft-100/40 dark:bg-white/[0.04]";
		}
		switch (type) {
			case "sent":
				return "border-information-base/20 bg-information-lighter/50 text-information-base";
			case "failed":
				return "border-error-light bg-error-lighter text-error-base";
			case "delivered":
				return "border-success-base/20 bg-success-lighter/50 text-success-base";
			case "opened":
				return "border-away-base/20 bg-away-lighter/50 text-away-base";
			case "clicked":
				return "border-feature-base/20 bg-feature-lighter/50 text-feature-base";
			default:
				return "border-information-base/20 bg-information-lighter/50 text-information-base";
		}
	};

	const badgeStyles = (type: string, completed: boolean) => {
		if (!completed) {
			return "bg-bg-weak-50 text-text-sub-600 dark:bg-white/[0.04]";
		}
		switch (type) {
			case "sent":
				return "bg-information-lighter text-information-base";
			case "failed":
				return "bg-error-lighter text-error-base";
			case "delivered":
				return "bg-success-lighter text-success-base";
			case "opened":
				return "bg-away-lighter text-away-base";
			case "clicked":
				return "bg-feature-lighter text-feature-base";
			default:
				return "bg-information-lighter text-information-base";
		}
	};

	return (
		<div
			className={cn(
				"relative flex h-[176px] w-full items-center justify-center rounded-3xl border border-stroke-soft-100 bg-bg-white-0 px-8 pt-6 pb-5 dark:border-stroke-soft-100/40 dark:bg-black",
			)}
		>
			<div
				className={cn(
					"mx-auto flex items-start",
					isFailed
						? "w-64 justify-between"
						: "w-full max-w-2xl justify-between",
				)}
			>
				{steps.map((step, index) => {
					const event = stamped.find((e) => e.type === step.type);
					const completed = Boolean(event);
					const time = formatTimelineDate(event?.createdAt ?? null);

					return (
						<Fragment key={step.id}>
							<div className="flex min-w-[90px] flex-col items-center gap-2">
								<div
									className={cn(
										"flex h-10 w-10 shrink-0 items-center justify-center rounded-[10px] border",
										iconStyles(step.type, completed),
									)}
								>
									<Icon name={step.icon} className="h-5 w-5" />
								</div>
								<span
									className={cn(
										"rounded-md px-2 py-1 font-semibold text-xs",
										badgeStyles(step.type, completed),
									)}
								>
									{step.label}
								</span>
								<div className="flex h-4 items-center justify-center">
									{isLoading ? (
										<Skeleton className="h-3 w-16 rounded-md" />
									) : completed && time ? (
										<span className="whitespace-nowrap font-medium text-text-soft-400 text-xs">
											{time}
										</span>
									) : (
										<span className="h-4 w-16 opacity-0" aria-hidden />
									)}
								</div>
							</div>
							{index < steps.length - 1 ? (
								<div className="mt-5 h-0 flex-1 border-stroke-soft-100 border-t-[1.5px] border-dashed dark:border-stroke-soft-100/40" />
							) : null}
						</Fragment>
					);
				})}
			</div>
		</div>
	);
}
