import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import * as Dropdown from "@reloop/ui/dropdown";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import { useRouter } from "next/navigation";
import { useQueryState } from "nuqs";
import { type ReactNode, useRef, useState } from "react";
import { toast } from "sonner";
import { AnimatedHoverBackground } from "#/features/onboarding/animated-hover-background";
import type { Template } from "#/features/templates/hooks/use-templates-query";
import { templateHref } from "#/features/templates/lib/template-href";
import { DeleteTemplateModal } from "./delete-template-modal";

interface TemplateGridProps {
	templates: Template[];
	isLoading: boolean;
	loadingRows?: number;
	onMutate: () => void;
	onDeleteSuccess?: (deletedName: string) => void;
}

interface TemplateDropdownProps {
	templateId: string;
	templateName: string;
	onDuplicate: (id: string) => Promise<void>;
	onDelete: (id: string, name: string) => void;
	onOpenChange?: (open: boolean) => void;
}

const TemplateDropdown = ({
	templateId,
	templateName,
	onDuplicate,
	onDelete,
	onOpenChange,
}: TemplateDropdownProps) => {
	const [open, setOpen] = useState(false);
	const [hoverIdx, setHoverIdx] = useState<number | undefined>(undefined);
	const buttonRefs = useRef<HTMLButtonElement[]>([]);

	const menuItems = [
		{
			id: "duplicate",
			label: "Duplicate",
			icon: "copy" as const,
			isDanger: false,
		},
		{
			id: "delete",
			label: "Delete",
			icon: "trash" as const,
			isDanger: true,
		},
	];

	const currentTab = buttonRefs.current[hoverIdx ?? -1];
	const currentRect = currentTab?.getBoundingClientRect();
	const hoveredItem = menuItems[hoverIdx ?? -1];
	const isDanger = hoveredItem?.isDanger ?? false;

	const handleOpenChange = (next: boolean) => {
		setOpen(next);
		if (!next) setHoverIdx(undefined);
		onOpenChange?.(next);
	};

	const handleItemClick = async (itemId: string) => {
		handleOpenChange(false);
		if (itemId === "duplicate") {
			await onDuplicate(templateId);
		} else if (itemId === "delete") {
			onDelete(templateId, templateName);
		}
	};

	return (
		<Dropdown.Root open={open} onOpenChange={handleOpenChange}>
			<Dropdown.Trigger asChild>
				<Button.Root
					type="button"
					variant="neutral"
					mode="ghost"
					size="xxsmall"
					aria-label={`Actions for ${templateName}`}
					className={cn(
						"h-8 w-8 rounded-lg border border-stroke-soft-100 bg-bg-white-0 p-1.5 transition-all dark:border-stroke-soft-100/40",
						open ? "opacity-100" : "opacity-0 group-hover/card:opacity-100",
					)}
				>
					<Icon name="more-horizontal" className="h-4 w-4" />
				</Button.Root>
			</Dropdown.Trigger>
			<Dropdown.Content
				align="end"
				sideOffset={6}
				className="w-40 gap-0 rounded-xl p-1.5"
			>
				<div className="relative">
					{menuItems.map((item, idx) => (
						<button
							key={item.id}
							ref={(el) => {
								if (el) buttonRefs.current[idx] = el;
							}}
							type="button"
							onPointerEnter={() => setHoverIdx(idx)}
							onPointerLeave={() => setHoverIdx(undefined)}
							onClick={() => void handleItemClick(item.id)}
							className={cn(
								"flex w-full cursor-pointer items-center gap-2 rounded-lg px-2 py-1.5 font-medium text-xs transition-colors",
								item.isDanger ? "text-error-base" : "text-text-strong-950",
								!currentRect &&
									hoverIdx === idx &&
									(item.isDanger ? "bg-red-alpha-10" : "bg-neutral-alpha-10"),
							)}
						>
							<Icon
								name={item.icon}
								className={cn(
									"h-3.5 w-3.5",
									item.isDanger ? "" : "text-text-sub-600",
								)}
							/>
							<span>{item.label}</span>
						</button>
					))}
					<AnimatedHoverBackground
						rect={currentRect}
						tabElement={currentTab}
						isDanger={isDanger}
					/>
				</div>
			</Dropdown.Content>
		</Dropdown.Root>
	);
};

/** Soft inset so the email sits in a padded “stage” like the mockup. */
const PAPER_INSET = 16;

const previewPaperStyle = {
	paddingTop: `${PAPER_INSET}px`,
	paddingRight: `${PAPER_INSET}px`,
	paddingBottom: 0,
	paddingLeft: `${PAPER_INSET}px`,
} as const;

export const previewCardClassName =
	"relative aspect-[5/4] w-full overflow-hidden rounded-[28px] border border-stroke-soft-100 bg-bg-weak-50 dark:border-stroke-soft-100/40 dark:bg-white/[0.03]";

/** Email-shaped bars that stay visible on the dark card (bg-weak-50 is near-black). */
const EmailPaperSkeleton = () => (
	<div className="flex h-full flex-col gap-2.5 p-5" aria-hidden>
		<Skeleton className="h-3 w-1/3 rounded dark:bg-bg-soft-200" />
		<Skeleton className="h-2.5 w-full rounded dark:bg-bg-soft-200" />
		<Skeleton className="h-2.5 w-[88%] rounded dark:bg-bg-soft-200" />
		<Skeleton className="mt-1 h-28 w-full shrink-0 rounded-xl dark:bg-bg-soft-200" />
		<Skeleton className="h-2.5 w-2/3 rounded dark:bg-bg-soft-200" />
		<Skeleton className="h-2.5 w-1/2 rounded dark:bg-bg-soft-200" />
	</div>
);

export const TemplatePreviewPaper = ({ children }: { children: ReactNode }) => (
	<div
		className="pointer-events-none absolute inset-0 select-none overflow-hidden"
		style={previewPaperStyle}
	>
		<div className="relative h-full w-full overflow-hidden rounded-t-2xl border-stroke-soft-100 border-x border-t bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-black">
			{children}
		</div>
	</div>
);

function templateThumbnailSrc(template: Template): string {
	const bust = template.updatedAt
		? `?t=${encodeURIComponent(template.updatedAt)}`
		: "";
	if (template.thumbnailUrl) return `${template.thumbnailUrl}${bust}`;
	return `/api/template/v1/${template.id}/thumbnail${bust}`;
}

const TemplatePreviewThumbnail = ({ template }: { template: Template }) => {
	const [failed, setFailed] = useState(false);
	const [loaded, setLoaded] = useState(false);
	const src = templateThumbnailSrc(template);
	const showSkeleton = !loaded && !failed;

	return (
		<TemplatePreviewPaper>
			{showSkeleton ? (
				<div className="absolute inset-0">
					<EmailPaperSkeleton />
				</div>
			) : null}
			{failed ? null : (
				<img
					src={src}
					alt={`Preview of ${template.name}`}
					className={cn(
						"h-full w-full rounded-t-2xl object-cover object-top transition-opacity duration-300",
						loaded ? "opacity-100" : "opacity-0",
					)}
					loading="lazy"
					decoding="async"
					onLoad={(event) => {
						if (event.currentTarget.naturalWidth > 0) setLoaded(true);
					}}
					onError={() => {
						setFailed(true);
						setLoaded(false);
					}}
				/>
			)}
		</TemplatePreviewPaper>
	);
};

function TemplateStatusBadge({ status }: { status: Template["status"] }) {
	const label =
		status === "published"
			? "Published"
			: status === "draft"
				? "Draft"
				: "Archived";

	return (
		<span
			className={cn(
				"shrink-0 select-none rounded-full px-2.5 py-1 font-medium text-[11px] leading-none",
				status === "published" &&
					"bg-primary-alpha-10 text-primary-base ring-1 ring-primary-alpha-16 ring-inset dark:bg-primary-base/15 dark:text-primary-base dark:ring-primary-base/25",
				status === "draft" &&
					"bg-bg-weak-50 text-text-sub-600 ring-1 ring-stroke-soft-100 ring-inset dark:bg-bg-soft-200 dark:text-text-sub-600 dark:ring-stroke-soft-100/40",
				status === "archived" &&
					"bg-faded-lighter text-faded-base ring-1 ring-stroke-soft-100 ring-inset",
			)}
		>
			{label}
		</span>
	);
}

const TemplateSkeleton = () => (
	<div className="group relative flex flex-col gap-3.5" aria-busy="true">
		<div className={previewCardClassName}>
			<div
				aria-hidden
				className="pointer-events-none absolute inset-0 bg-[radial-gradient(ellipse_at_center,transparent_40%,rgba(0,0,0,0.03)_100%)] dark:bg-[radial-gradient(ellipse_at_center,transparent_35%,rgba(0,0,0,0.35)_100%)]"
			/>
			<TemplatePreviewPaper>
				<EmailPaperSkeleton />
			</TemplatePreviewPaper>
		</div>
		<div className="flex items-start justify-between gap-3 px-1">
			<div className="ml-2 flex flex-1 flex-col gap-1.5">
				<Skeleton className="h-4 w-3/4 rounded dark:bg-bg-soft-200" />
				<Skeleton className="h-3 w-1/2 rounded dark:bg-bg-soft-200" />
			</div>
			<Skeleton className="mr-4 h-6 w-14 rounded-full dark:bg-bg-soft-200" />
		</div>
	</div>
);

export const TemplateGrid = ({
	templates,
	isLoading,
	loadingRows = 6,
	onMutate,
	onDeleteSuccess,
}: TemplateGridProps) => {
	const router = useRouter();
	const [activeDropdownId, setActiveDropdownId] = useState<string | null>(null);
	const [modal, setModal] = useQueryState("modal", { history: "replace" });
	const [modalId, setModalId] = useQueryState("id", { history: "replace" });

	// Derive the target from loaded data; cache it so the close animation stays
	// clean after the template disappears from the list post-delete.
	const templateToDeleteRef = useRef<{ id: string; name: string } | null>(null);
	const currentTemplateToDelete =
		modal === "delete-template" && modalId
			? templates.find((template) => template.id === modalId)
			: undefined;
	if (currentTemplateToDelete) {
		templateToDeleteRef.current = {
			id: currentTemplateToDelete.id,
			name: currentTemplateToDelete.name,
		};
	}
	const templateToDelete = templateToDeleteRef.current;
	const isDeleteModalOpen =
		modal === "delete-template" &&
		!!modalId &&
		templateToDelete?.id === modalId;

	const handleDuplicate = async (id: string) => {
		try {
			const res = await fetch(`/api/template/v1/${id}/duplicate`, {
				method: "POST",
				credentials: "include",
			});
			if (!res.ok) throw new Error("duplicate failed");
			onMutate();
			toast.success("Template duplicated");
		} catch {
			toast.error("Failed to duplicate template");
		}
	};

	const handleDeleteConfirm = async () => {
		if (!templateToDelete) return;
		const name = templateToDelete.name;
		try {
			const res = await fetch(`/api/template/v1/${templateToDelete.id}`, {
				method: "DELETE",
				credentials: "include",
			});
			if (!res.ok) throw new Error("delete failed");
			onMutate();
			onDeleteSuccess?.(name);
		} catch {
			toast.error("Failed to delete template");
			throw new Error("delete failed");
		}
	};

	const handleDeleteClick = (id: string, name: string) => {
		templateToDeleteRef.current = { id, name };
		void setModal("delete-template");
		void setModalId(id);
	};

	const openEditor = (template: { id: string; slug?: string }) => {
		router.push(templateHref(template));
	};

	return (
		<div className="w-full">
			<div className="grid grid-cols-1 gap-8 sm:grid-cols-2 lg:grid-cols-3 lg:gap-x-8 lg:gap-y-10">
				{isLoading
					? Array.from({ length: loadingRows }).map((_, i) => (
							<TemplateSkeleton key={`skeleton-${i}`} />
						))
					: templates.map((template) => {
							const _isCardActive = activeDropdownId === template.id;
							const slug = template.slug;

							return (
								<div
									key={template.id}
									className="group/card relative flex cursor-pointer flex-col gap-3.5"
								>
									{/* Preview stage: clean rounded card without shadows */}
									<div
										className={cn(
											previewCardClassName,
											"transition-colors duration-200",
											"hover:border-stroke-sub-300 dark:hover:border-stroke-soft-100/70",
										)}
									>
										<TemplatePreviewThumbnail
											key={`${template.id}-${template.updatedAt}`}
											template={template}
										/>

										<div
											className="absolute top-3 right-3 z-10"
											onClick={(e) => {
												e.preventDefault();
												e.stopPropagation();
											}}
											onKeyDown={(e) => e.stopPropagation()}
										>
											<TemplateDropdown
												templateId={template.id}
												templateName={template.name}
												onDuplicate={handleDuplicate}
												onDelete={handleDeleteClick}
												onOpenChange={(next) =>
													setActiveDropdownId(next ? template.id : null)
												}
											/>
										</div>

										<button
											type="button"
											className="absolute inset-0 z-0"
											aria-label={`Edit ${template.name}`}
											onClick={() => openEditor(template)}
										/>
									</div>

									{/* Meta: title + slug, optional status (mockup) */}
									<div className="flex items-start justify-between gap-3 px-1">
										<div className="mr-2 flex min-w-0 flex-1 flex-col gap-0.5">
											<span
												className="truncate font-semibold text-label-sm text-text-strong-950"
												title={template.name}
											>
												{template.name}
											</span>
											{slug ? (
												<span
													className="truncate text-paragraph-xs text-text-sub-600"
													title={slug}
												>
													{slug}
												</span>
											) : null}
										</div>

										<TemplateStatusBadge status={template.status} />
									</div>
								</div>
							);
						})}
			</div>

			<DeleteTemplateModal
				isOpen={isDeleteModalOpen}
				onClose={() => {
					void setModal(null);
					void setModalId(null);
				}}
				onConfirm={handleDeleteConfirm}
				templateName={templateToDelete?.name || "Template"}
			/>
		</div>
	);
};
