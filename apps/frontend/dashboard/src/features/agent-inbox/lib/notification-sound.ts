const ENABLED_KEY = "reloop:inbox:sound";
const LAST_PLAYED_KEY = "reloop:inbox:sound:last";
/** Collapse a burst of arrivals (bulk import, catch-up) into one chime. */
const MIN_GAP_MS = 1500;

let audioContext: AudioContext | null = null;
let lastPlayedAt = 0;

export function isInboxSoundEnabled(): boolean {
	try {
		return localStorage.getItem(ENABLED_KEY) !== "off";
	} catch {
		return true;
	}
}

export function setInboxSoundEnabled(enabled: boolean): void {
	try {
		localStorage.setItem(ENABLED_KEY, enabled ? "on" : "off");
	} catch {
		// Storage blocked: the preference just won't persist.
	}
}

/**
 * Every open tab receives the same socket event. The first tab to claim the
 * email id plays the chime; the others stay quiet.
 */
function claimEmail(emailId: string): boolean {
	try {
		if (localStorage.getItem(LAST_PLAYED_KEY) === emailId) return false;
		localStorage.setItem(LAST_PLAYED_KEY, emailId);
	} catch {
		// No storage: fall back to playing in every tab.
	}
	return true;
}

function getAudioContext(): AudioContext | null {
	if (typeof window === "undefined" || !("AudioContext" in window)) {
		return null;
	}
	audioContext ??= new AudioContext();
	return audioContext;
}

/** Two-note chime, synthesized so there is no audio asset to ship. */
export function playNewMailSound(emailId: string): void {
	if (!isInboxSoundEnabled()) return;

	const now = Date.now();
	if (now - lastPlayedAt < MIN_GAP_MS) return;
	if (!claimEmail(emailId)) return;

	const ctx = getAudioContext();
	if (!ctx) return;
	lastPlayedAt = now;

	// Browsers keep the context suspended until the user has interacted with
	// the page; resume() is a no-op until then.
	void ctx
		.resume()
		.then(() => {
			const start = ctx.currentTime;
			const notes: [frequency: number, offset: number][] = [
				[880, 0],
				[1318.5, 0.12],
			];
			for (const [frequency, offset] of notes) {
				const osc = ctx.createOscillator();
				const gain = ctx.createGain();
				osc.type = "sine";
				osc.frequency.value = frequency;
				gain.gain.setValueAtTime(0, start + offset);
				gain.gain.linearRampToValueAtTime(0.18, start + offset + 0.015);
				gain.gain.exponentialRampToValueAtTime(0.0001, start + offset + 0.4);
				osc.connect(gain).connect(ctx.destination);
				osc.start(start + offset);
				osc.stop(start + offset + 0.45);
			}
		})
		.catch(() => {
			// Autoplay blocked; the toast still shows.
		});
}
