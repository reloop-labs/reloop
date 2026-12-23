import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import * as FancyButton from "@reloop/ui/fancy-button";
import { Icon } from "@reloop/ui/icon";
import * as Input from "@reloop/ui/input";
import * as Label from "@reloop/ui/label";
import * as Popover from "@reloop/ui/popover";
import Spinner from "@reloop/ui/spinner";
import axios from "axios";
import {
	AnimatePresence,
	type AnimationPlaybackControls,
	animate,
	motion,
	useMotionValue,
	useReducedMotion,
} from "framer-motion";
import { useEffect, useRef, useState } from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { toast } from "sonner";
import { ActionKbd } from "#/features/dashboard/keyboard-shortcuts-reveal";
import {
	isForwardRecordsSequence,
	noteForwardFKey,
} from "./forward-records-shortcut";

interface ForwardDNSRecordsButtonProps {
	domainId: string;
	/** Show F R keycaps on the trigger (default true). */
	showShortcut?: boolean;
}

const EMAIL_REGEX = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

const layoutSpringConfig = {
	type: "spring" as const,
	duration: 0.3,
	bounce: 0,
};

export const ForwardDNSRecordsButton = ({
	domainId,
	showShortcut = true,
}: ForwardDNSRecordsButtonProps) => {
	const shouldReduceMotion = !!useReducedMotion();
	const [isOpen, setIsOpen] = useState(false);
	const [email, setEmail] = useState("");
	const [error, setError] = useState<string | null>(null);
	const [isSending, setIsSending] = useState(false);
	const [isSent, setIsSent] = useState(false);
	const [isHolding, setIsHolding] = useState(false);
	const openedBySequenceRef = useRef(false);

	const holdProgress = useMotionValue(0);
	const animationRef = useRef<AnimationPlaybackControls | null>(null);

	// F → R opens the forward-records popover (R alone still toggles receiving).
	useHotkeys(
		"f",
		() => {
			noteForwardFKey();
			openedBySequenceRef.current = false;
		},
		{ enableOnFormTags: false, enabled: !isOpen },
		[isOpen],
	);

	useHotkeys(
		"r",
		(e) => {
			if (!isForwardRecordsSequence() || openedBySequenceRef.current) return;
			e.preventDefault();
			openedBySequenceRef.current = true;
			setIsOpen(true);
		},
		{ enableOnFormTags: false, preventDefault: false, enabled: !isOpen },
		[isOpen],
	);

	const cancelHold = () => {
		if (!isHolding && holdProgress.get() === 0) return;
		setIsHolding(false);
		animationRef.current?.stop();
		animate(holdProgress, 0, {
			duration: 0.2,
			ease: "easeOut",
		});
	};

	useEffect(() => {
		if (!isOpen) {
			cancelHold();
			setEmail("");
			setError(null);
			setIsSending(false);
			setIsSent(false);
		}
	}, [isOpen, cancelHold]);

	const handleEmailChange = (val: string) => {
		setEmail(val);
		if (error) {
			setError(null);
		}
	};

	const executeForward = async (targetEmail: string) => {
		if (!domainId || isSending) return;

		setIsSending(true);
		setError(null);

		try {
			await axios.post(
				`/api/domain/v1/verify/${domainId}/forward-dns`,
				{ email: targetEmail },
				{ withCredentials: true },
			);
			setIsSending(false);
			setIsSent(true);
			setTimeout(() => {
				setIsOpen(false);
				setIsSent(false);
				setEmail("");
			}, 2000);
		} catch (err) {
			const errorMessage = axios.isAxiosError(err)
				? err.response?.data?.message || "Failed to forward DNS records"
				: "Failed to forward DNS records";
			setError(errorMessage);
			toast.error(errorMessage);
			setIsSending(false);
		}
	};

	const startHold = () => {
		if (isSending || isSent) return;
		const trimmedEmail = email.trim();

		if (!trimmedEmail) {
			setError("Email is required.");
			return;
		}

		if (!EMAIL_REGEX.test(trimmedEmail)) {
			setError("Please enter a valid email address.");
			return;
		}

		setIsHolding(true);
		holdProgress.set(0);
		animationRef.current = animate(holdProgress, 1, {
			duration: 1.2,
			ease: "linear",
			onComplete: () => {
				setIsHolding(false);
				holdProgress.set(0);
				void executeForward(trimmedEmail);
			},
		});
	};

	const handleFormSubmit = (e: React.FormEvent) => {
		e.preventDefault();
		if (isSending || isSent) return;
		const trimmedEmail = email.trim();
		if (!trimmedEmail) {
			setError("Email is required.");
			return;
		}
		if (!EMAIL_REGEX.test(trimmedEmail)) {
			setError("Please enter a valid email address.");
			return;
		}
		cancelHold();
		void executeForward(trimmedEmail);
	};

	return (
		<Popover.Root open={isOpen} onOpenChange={setIsOpen}>
			<Popover.Trigger asChild>
				<Button.Root
					variant="neutral"
					mode="stroke"
					size="small"
					aria-keyshortcuts="f r"
					className={cn(
						"max-w-full shrink gap-1.5 rounded-xl transition-transform duration-150 ease-out active:scale-[0.98]",
						isOpen && "bg-bg-weak-50",
					)}
				>
					<Icon name="mail-single" className="h-4 w-4 shrink-0" />
					<span className="truncate">Forward records</span>
					{showShortcut ? (
						<span className="inline-flex shrink-0 items-center gap-0.5">
							<ActionKbd className="w-auto min-w-0 px-1">F</ActionKbd>
							<ActionKbd className="w-auto min-w-0 px-1">R</ActionKbd>
						</span>
					) : null}
				</Button.Root>
			</Popover.Trigger>
			<Popover.Content
				align="end"
				side="top"
				sideOffset={8}
				showArrow={false}
				className="w-[300px] overflow-hidden p-0"
			>
				<motion.div
					animate={{ height: isSent ? 176 : error ? 253 : 233 }}
					transition={shouldReduceMotion ? { duration: 0 } : layoutSpringConfig}
					className="overflow-hidden"
				>
					<div className="p-4">
						<AnimatePresence mode="wait">
							{isSent ? (
								<motion.div
									key="success"
									initial={{ opacity: 0, scale: shouldReduceMotion ? 1 : 0.9 }}
									animate={{ opacity: 1, scale: 1 }}
									exit={{ opacity: 0, scale: shouldReduceMotion ? 1 : 0.9 }}
									transition={{ duration: 0.2 }}
									className="flex flex-col items-center justify-center py-6 text-center"
								>
									<div className="flex size-10 items-center justify-center rounded-full bg-success-weak-50 text-success-base">
										<svg
											className="size-5"
											fill="none"
											viewBox="0 0 24 24"
											stroke="currentColor"
											strokeWidth={3}
											strokeLinecap="round"
											strokeLinejoin="round"
										>
											<motion.path
												d="M5 13l4 4L19 7"
												initial={{
													pathLength: shouldReduceMotion ? 1 : 0,
													opacity: shouldReduceMotion ? 1 : 0,
												}}
												animate={{ pathLength: 1, opacity: 1 }}
												transition={{
													pathLength: {
														duration: shouldReduceMotion ? 0 : 0.35,
														ease: [0.65, 0, 0.35, 1],
														delay: shouldReduceMotion ? 0 : 0.1,
													},
													opacity: {
														duration: shouldReduceMotion ? 0 : 0.05,
														delay: shouldReduceMotion ? 0 : 0.1,
													},
												}}
											/>
										</svg>
									</div>
									<p className="mt-3 font-medium text-sm text-text-strong-950">
										Instructions sent!
									</p>
									<p className="mt-1 text-text-sub-600 text-xs">
										Sent to{" "}
										<span className="font-medium text-text-strong-950">
											{email}
										</span>
									</p>
								</motion.div>
							) : (
								<motion.div
									key="form"
									initial={{ opacity: 0 }}
									animate={{ opacity: 1 }}
									exit={{ opacity: 0 }}
									transition={{ duration: 0.2 }}
								>
									<div className="space-y-1 text-left">
										<p className="font-semibold text-sm text-text-strong-950">
											Forward DNS records
										</p>
										<p className="text-text-sub-600 text-xs leading-relaxed">
											Send these DNS instructions directly to a teammate or
											domain administrator. They'll get everything needed to
											complete setup.
										</p>
									</div>

									<form
										onSubmit={handleFormSubmit}
										className="mt-3 flex flex-col"
									>
										<div className="text-left">
											<Label.Root
												htmlFor="forward-email"
												className="mb-1.5 block font-medium text-text-strong-950 text-xs"
											>
												Email
												<Label.Asterisk />
											</Label.Root>

											<Input.Root
												size="small"
												hasError={!!error}
												className="w-full rounded-xl"
											>
												<Input.Wrapper>
													<Input.Input
														id="forward-email"
														type="email"
														placeholder="enter@example.com"
														value={email}
														onChange={(e) => handleEmailChange(e.target.value)}
														disabled={isSending}
														autoFocus
													/>
												</Input.Wrapper>
											</Input.Root>

											<AnimatePresence>
												{error && (
													<motion.p
														initial={{ opacity: 0, height: 0 }}
														animate={{ opacity: 1, height: "auto" }}
														exit={{ opacity: 0, height: 0 }}
														transition={{
															duration: 0.15,
															ease: [0.23, 1, 0.32, 1],
														}}
														className="mt-1 overflow-hidden font-medium text-error-base text-xs"
													>
														{error}
													</motion.p>
												)}
											</AnimatePresence>
										</div>

										<div className="mt-3 flex items-center justify-end gap-2">
											<Button.Root
												type="button"
												variant="neutral"
												mode="ghost"
												size="xsmall"
												onClick={() => setIsOpen(false)}
												disabled={isSending}
												className="rounded-lg"
											>
												Cancel
											</Button.Root>
											<FancyButton.Root
												type="button"
												variant="neutral"
												size="xsmall"
												disabled={isSending}
												onPointerDown={startHold}
												onPointerUp={cancelHold}
												onPointerLeave={cancelHold}
												onPointerCancel={cancelHold}
												className={cn(
													"relative min-w-[130px] select-none justify-center overflow-hidden rounded-lg transition-opacity duration-200 ease-out",
													isSending && "pointer-events-none opacity-90",
												)}
											>
												{/* Hold progress overlay fill */}
												<motion.div
													className="pointer-events-none absolute inset-0 origin-left bg-white/25"
													style={{ scaleX: holdProgress }}
												/>
												<AnimatePresence mode="popLayout" initial={false}>
													<motion.span
														key={isSending ? "sending" : "idle"}
														transition={{
															type: "spring",
															duration: 0.2,
															bounce: 0,
														}}
														initial={{
															opacity: 0,
															y: shouldReduceMotion ? 0 : -8,
														}}
														animate={{
															opacity: 1,
															y: 0,
														}}
														exit={{
															opacity: 0,
															y: shouldReduceMotion ? 0 : 8,
														}}
														className="flex items-center justify-center gap-1.5"
													>
														{isSending ? (
															<>
																<Spinner size={12} color="currentColor" />
																<span>Sending...</span>
															</>
														) : (
															"Hold to send"
														)}
													</motion.span>
												</AnimatePresence>
											</FancyButton.Root>
										</div>
									</form>
								</motion.div>
							)}
						</AnimatePresence>
					</div>
				</motion.div>
			</Popover.Content>
		</Popover.Root>
	);
};
