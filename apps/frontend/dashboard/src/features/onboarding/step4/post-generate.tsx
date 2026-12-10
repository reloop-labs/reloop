import { cn } from "@reloop/ui/cn";
import { EnterIcon } from "@reloop/ui/enter-icon";
import * as FancyButton from "@reloop/ui/fancy-button";
import { Icon } from "@reloop/ui/icon";
import Spinner from "@reloop/ui/spinner";
import { AnimatePresence, motion } from "framer-motion";
import { useHotkeys } from "react-hotkeys-hook";
import {
	ActionKbd,
	actionKbdOnSolidClassName,
} from "#/features/dashboard/keyboard-shortcuts-reveal";
import { CopyCodeBlock } from "./copy-code-block";
import { DeveloperPlayground } from "./developer-playground";
import type { LanguageCode } from "./types";

/** Light keycap so it reads on the blue FancyButton fill. */
const actionKbdOnButtonClassName = actionKbdOnSolidClassName;

export function PostGenerate({
	apiKey,
	choice,
	onChoiceChange,
	onContinue,
	finishing = false,
}: {
	apiKey: string;
	choice: LanguageCode;
	onChoiceChange: (choice: LanguageCode) => void;
	onContinue: () => void;
	/** True while preparing session/orgs and navigating. */
	finishing?: boolean;
}) {
	// Enter: go to the dashboard.
	useHotkeys(
		"enter",
		(e) => {
			e.preventDefault();
			if (!finishing) onContinue();
		},
		{ enableOnFormTags: true, preventDefault: true },
		[onContinue, finishing],
	);

	return (
		<div className="w-full min-w-0 max-w-2xl space-y-7">
			{/* Header */}
			<div className="space-y-2">
				<div>
					<h1 className="font-semibold text-[26px] text-text-strong-950 tracking-tight">
						API Key
					</h1>
					<p className="text-paragraph-md text-text-sub-600 leading-relaxed">
						Your API key. Copy it now; you won&apos;t see it again.
					</p>
				</div>

				<CopyCodeBlock
					code={apiKey}
					lang="bash"
					copyValue={apiKey}
					label="secret key"
					minHeight="auto"
				/>
			</div>

			<DeveloperPlayground
				apiKey={apiKey}
				choice={choice}
				onChoiceChange={onChoiceChange}
			/>

			<div className="flex w-full min-w-0 items-center pb-4">
				<FancyButton.Root
					variant="neutral"
					size="medium"
					className={cn(
						"h-10 w-full justify-center overflow-visible whitespace-nowrap rounded-xl font-medium text-sm transition-all duration-200 sm:ml-auto sm:w-auto sm:min-w-[170px]",
						finishing && "pointer-events-none opacity-90",
					)}
					onClick={onContinue}
					disabled={finishing}
					aria-busy={finishing}
				>
					<AnimatePresence mode="popLayout" initial={false}>
						<motion.span
							key={finishing ? "finishing" : "done"}
							transition={{
								type: "spring",
								duration: 0.25,
								bounce: 0,
							}}
							initial={{ opacity: 0, y: -14 }}
							animate={{ opacity: 1, y: 0 }}
							exit={{ opacity: 0, y: 14 }}
							className="flex items-center justify-center gap-1.5"
						>
							{finishing ? (
								<>
									<Spinner size={14} color="currentColor" />
									<span>Opening dashboard...</span>
								</>
							) : (
								<>
									<Icon name="check-circle" className="h-3.5 w-3.5 shrink-0" />
									<span>Go to Dashboard</span>
									<ActionKbd className={actionKbdOnButtonClassName}>
										<EnterIcon />
									</ActionKbd>
								</>
							)}
						</motion.span>
					</AnimatePresence>
				</FancyButton.Root>
			</div>
		</div>
	);
}
