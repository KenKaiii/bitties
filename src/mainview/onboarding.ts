// First-run setup: Hi, then the permissions (macOS) or dictation (Windows), the shortcut fixes, and Try it.
// Rows turn green as the host reports each thing allowed. `?setup=1&step=N[&platform=win32]` previews it
// in a plain browser with made-up statuses.
import { isWindows, words } from "./platform";

type Send = (message: Record<string, unknown>) => boolean;

interface SetupState {
	done: boolean;
	step: number;
	platform: string;
}

export interface Perms {
	mic?: "allowed" | "denied" | "ask";
	accessibility?: boolean;
	input?: boolean;
	screen?: "allowed" | "checking" | "relaunch" | "off";
	screenshots?: "clash" | "free";
	globe?: "clash" | "free";
	speech?: "checking" | "missing" | "preparing" | "ready" | "failed";
}

export interface SetupHandlers {
	onSetup: (state: SetupState) => void;
	onPerms: (perms: Perms) => void;
	onModel: (done: number, total: number) => void;
}

const STEPS = isWindows ? ["hi", "dictation", "try"] : ["hi", "allow", "shortcuts", "try"];
const POLL_MS = 1500;
// Required steps never trap anyone: Continue unlocks after this anyway.
const UNLOCK_MS = 10000;
// A perms report this soon after Fix it may predate the fix.
const FIX_SETTLE_MS = 400;

const params = new URLSearchParams(location.search);
const preview = params.get("setup") === "1";

export function setupOnboarding(sendToHost: Send) {
	const root = document.documentElement;
	const section = document.getElementById("setup");
	const dots = document.getElementById("setup-dots");
	const steps = Array.from(document.querySelectorAll<HTMLElement>(".setup-step"));
	let at = -1;
	let pollTimer = 0;
	let unlockTimer = 0;
	let unlocked = false;
	let perms: Perms = {};
	let seenPerms = false;
	let modelPercent = -1;
	const fixedAt: Record<string, number> = {};
	const tried = { talk: false, shot: false };
	const send: Send = preview ? (message) => fakeHost(message) : sendToHost;

	// Each row's bitty is a copy of the dock's, so there's one drawing of each.
	for (const slot of document.querySelectorAll<HTMLElement>(".setup-bitty")) {
		const art = document.querySelector(`.tab .bitty-${slot.getAttribute("data-bitty")}`);
		if (art) slot.append(art.cloneNode(true));
	}

	const stepEl = (name: string) => steps.find((step) => step.getAttribute("data-step") === name);
	const current = () => stepEl(STEPS[at] ?? "");
	const rowEl = (name: string) => current()?.querySelector<HTMLElement>(`[data-row="${name}"]`);
	const status = (text: string, tone: "neutral" | "error" = "neutral") => {
		const line = current()?.querySelector<HTMLElement>("[data-status]");
		if (!line) return;
		line.textContent = text;
		line.setAttribute("data-tone", tone);
	};

	const cheer = (row: HTMLElement) => {
		const bitty = row.querySelector(".bitty");
		if (!bitty) return;
		bitty.classList.remove("r-jiggle");
		void bitty.getBoundingClientRect();
		bitty.classList.add("r-jiggle");
		window.setTimeout(() => bitty.classList.remove("r-jiggle"), 600);
	};

	// Green with a check, and a little cheer when it just happened (not for rows already done).
	const setOk = (row: HTMLElement | null | undefined, ok: boolean) => {
		if (!row) return;
		const was = row.getAttribute("data-state") === "ok";
		row.setAttribute("data-state", ok ? "ok" : "todo");
		const mark = row.querySelector<HTMLElement>(".ok-mark");
		if (mark) mark.hidden = !ok;
		if (ok && !was && seenPerms) cheer(row);
	};

	const setDesc = (row: HTMLElement | null | undefined, text: string) => {
		const desc = row?.querySelector<HTMLElement>("[data-desc]");
		if (desc && text) desc.textContent = text;
	};

	const button = (row: HTMLElement | null | undefined, label?: string, disabled = false) => {
		const main = row?.querySelector<HTMLButtonElement>('[data-act="main"]');
		if (!main) return;
		if (label) main.textContent = label;
		main.disabled = disabled;
	};

	const nextButton = () => current()?.querySelector<HTMLButtonElement>('[data-nav="next"]');

	const allOk = () =>
		Array.from(current()?.querySelectorAll<HTMLElement>("[data-row]") ?? []).every(
			(row) => row.getAttribute("data-state") === "ok",
		);

	// Required steps wait for their rows, or for UNLOCK_MS; optional ones are always open.
	const syncNext = () => {
		const next = nextButton();
		if (!next) return;
		const name = STEPS[at];
		const required = name === "allow" || name === "dictation";
		const ready =
			name === "dictation"
				? rowEl("mic")?.getAttribute("data-state") === "ok" || unlocked
				: allOk();
		next.disabled = required && !ready && !unlocked;
	};

	const renderAllow = () => {
		setOk(rowEl("accessibility"), perms.accessibility === true);
		setOk(rowEl("input"), perms.input === true);
		const screen = rowEl("screen");
		setOk(screen, perms.screen === "allowed");
		if (perms.screen === "relaunch") {
			button(screen, "Reopen");
			setDesc(screen, "Switched on. Reopen Bitties to finish.");
		} else if (perms.screen === "checking") {
			button(screen, "Checking…", true);
		} else {
			button(screen, "Allow");
		}
		const mic = rowEl("mic");
		setOk(mic, perms.mic === "allowed");
		button(mic, perms.mic === "denied" ? "Open Settings" : "Allow");
		if (perms.mic === "denied") setDesc(mic, "Switched off. Turn it on in Settings.");
		if (allOk()) status("All set.");
	};

	const renderShortcuts = () => {
		for (const id of ["screenshots", "globe"] as const) {
			const row = rowEl(id);
			const clash = perms[id] === "clash";
			setOk(row, perms[id] === "free");
			const since = fixedAt[id];
			const failed = clash && since !== undefined && Date.now() - since > FIX_SETTLE_MS;
			const fallback = row?.querySelector<HTMLElement>('[data-act="settings"]');
			if (fallback) fallback.hidden = !failed;
			button(row, "Fix it", false);
			if (failed) {
				setDesc(
					row,
					id === "screenshots"
						? "Didn't take. Turn them off in Keyboard Shortcuts › Screenshots."
						: "Didn't take. Set “Press globe key to” Do Nothing.",
				);
			}
		}
		const speech = rowEl("speech");
		setOk(speech, perms.speech === "ready");
		setDesc(
			speech,
			perms.speech === "preparing"
				? "Downloading, just once. Carry on meanwhile."
				: perms.speech === "failed"
					? "Download failed. Retries next launch."
					: perms.speech === "ready"
						? "On this Mac, ready to go"
						: "Checking…",
		);
	};

	const renderDictation = () => {
		const mic = rowEl("mic");
		setOk(mic, perms.mic === "allowed");
		setDesc(
			mic,
			perms.mic === "allowed"
				? `Used only while you hold ${words.hold}`
				: perms.mic === "denied"
					? "Off. Allow mic access for desktop apps."
					: "Checking…",
		);
		const model = rowEl("model");
		const bar = model?.querySelector<HTMLProgressElement>("progress");
		const downloading = perms.speech === "preparing";
		setOk(model, perms.speech === "ready");
		if (bar) bar.hidden = !downloading;
		const main = model?.querySelector<HTMLElement>('[data-act="main"]');
		if (main) main.hidden = downloading;
		if (downloading) {
			setDesc(
				model,
				modelPercent >= 0 ? `Downloading: ${modelPercent}%` : "Starting the download…",
			);
		} else if (perms.speech === "failed") {
			button(model, "Try again");
			setDesc(model, "Download stopped. Try again to resume.");
		} else if (perms.speech === "ready") {
			setDesc(model, "On this PC, ready to go");
		} else {
			button(model, "Download (670 MB)");
			setDesc(model, "670 MB, just once.");
		}
	};

	const render = () => {
		const name = STEPS[at];
		if (name === "allow") renderAllow();
		else if (name === "shortcuts") renderShortcuts();
		else if (name === "dictation") renderDictation();
		syncNext();
	};

	const stopPolling = () => {
		window.clearInterval(pollTimer);
		pollTimer = 0;
	};

	const poll = () => send({ action: "perms" });

	const renderDots = () => {
		if (!dots) return;
		dots.replaceChildren(
			...STEPS.map((_, index) => {
				const dot = document.createElement("span");
				dot.className = "setup-dot";
				dot.setAttribute("data-at", index < at ? "done" : index === at ? "now" : "next");
				return dot;
			}),
		);
		dots.setAttribute("aria-label", `Step ${at + 1} of ${STEPS.length}`);
		dots.setAttribute("role", "img");
	};

	const go = (index: number, save = true) => {
		const leaving = STEPS[at];
		if (leaving === "allow") send({ action: "guide-stop" });
		at = Math.max(0, Math.min(STEPS.length - 1, index));
		const name = STEPS[at];
		for (const step of steps) step.hidden = step.getAttribute("data-step") !== name;
		renderDots();
		if (save) send({ action: "setup-step", step: at });
		stopPolling();
		window.clearTimeout(unlockTimer);
		unlocked = false;
		if (name === "allow" || name === "shortcuts" || name === "dictation") {
			poll();
			pollTimer = window.setInterval(poll, POLL_MS);
			unlockTimer = window.setTimeout(() => {
				unlocked = true;
				syncNext();
			}, UNLOCK_MS);
		}
		render();
		current()?.querySelector<HTMLElement>("h1")?.focus();
	};

	const show = (step: number) => {
		if (!section || !dots) return;
		root.setAttribute("data-setup", "on");
		section.hidden = false;
		dots.hidden = false;
		go(step, false);
	};

	const finish = () => {
		stopPolling();
		window.clearTimeout(unlockTimer);
		send({ action: "guide-stop" });
		send({ action: "setup-done" });
		root.removeAttribute("data-setup");
		if (section) section.hidden = true;
		if (dots) dots.hidden = true;
		at = -1;
		document.querySelector<HTMLElement>('[role="tab"][aria-selected="true"]')?.focus();
	};

	const act = (row: string) => {
		const name = STEPS[at];
		if (name === "allow") {
			if (row === "screen" && perms.screen === "relaunch") {
				send({ action: "setup-step", step: at });
				send({ action: "relaunch" });
				// A bare dev binary can't reopen itself.
				window.setTimeout(() => {
					if (at >= 0) status("Quit Bitties with ⌘Q and open it again to finish.");
				}, 3000);
				return;
			}
			if (row === "mic" && perms.mic !== "denied") {
				send({ action: "perm-request", id: "mic" });
				return;
			}
			send({ action: "perm-open", id: row });
			status(
				row === "mic"
					? "Settings is open. Switch Bitties on under Microphone."
					: "Settings is open. Switch Bitties on.",
			);
		} else if (name === "shortcuts") {
			fixedAt[row] = Date.now();
			button(rowEl(row), "Fixing…", true);
			send({ action: "fix-shortcuts", id: row });
		} else if (name === "dictation") {
			if (row === "mic") send({ action: "perm-open", id: "mic" });
			else {
				modelPercent = -1;
				perms = { ...perms, speech: "preparing" };
				render();
				send({ action: "model-download" });
			}
		}
	};

	section?.addEventListener("click", (event) => {
		const target = (event.target as Element | null)?.closest<HTMLElement>("button");
		if (!target || target.closest(".setup-step")?.hasAttribute("hidden")) return;
		const nav = target.getAttribute("data-nav");
		if (nav === "back") go(at - 1);
		else if (nav === "next" || nav === "skip") go(at + 1);
		else if (nav === "done") finish();
		const row = target.closest<HTMLElement>("[data-row]")?.getAttribute("data-row");
		if (!row) return;
		if (target.getAttribute("data-act") === "main") act(row);
		else if (target.getAttribute("data-act") === "settings") send({ action: "perm-open", id: row });
	});

	// Settings changes happen elsewhere; coming back re-reads them at once.
	window.addEventListener("focus", () => {
		if (pollTimer) poll();
	});

	const handlers: SetupHandlers = {
		onSetup(state) {
			if (state.done) {
				root.removeAttribute("data-setup");
				return;
			}
			show(state.step);
		},
		onPerms(next) {
			perms = { ...perms, ...next };
			if (next.speech !== "preparing") modelPercent = -1;
			render();
			seenPerms = true;
		},
		onModel(done, total) {
			modelPercent = Math.floor((done * 100) / Math.max(total, 1));
			perms = { ...perms, speech: done >= total ? "ready" : "preparing" };
			const bar = rowEl("model")?.querySelector<HTMLProgressElement>("progress");
			if (bar) bar.value = done / Math.max(total, 1);
			render();
		},
	};

	// Try it: a real dictation and a real screenshot mark their rows.
	const wave = () => stepEl("try")?.querySelector(".setup-wave");
	const onDictation = (event: string, text: string) => {
		if (STEPS[at] !== "try") return;
		const row = rowEl("talk");
		wave()?.classList.toggle("on", event === "listening");
		row?.querySelector(".bitty")?.classList.toggle("r-listen", event === "listening");
		if (event === "done" && text.trim()) {
			tried.talk = true;
			const flat = text.replace(/\s+/g, " ").trim();
			setDesc(row, `Heard “${flat.length > 40 ? `${flat.slice(0, 39)}…` : flat}”`);
			seenPerms = true;
			setOk(row, true);
		} else if (event === "empty" || event === "error") {
			setDesc(row, text || `Didn't catch that. Hold ${words.hold} a little longer.`);
		}
	};
	const onScreenshot = (state: string) => {
		if (STEPS[at] !== "try") return;
		const row = rowEl("shot");
		if (state === "copied") {
			tried.shot = true;
			setDesc(row, "Copied. It's on your clipboard.");
			seenPerms = true;
			setOk(row, true);
		}
	};

	// Plain browser preview: made-up statuses that change when you press the buttons.
	function fakeHost(message: Record<string, unknown>): boolean {
		const reply = (next: Perms, ms = 600) => window.setTimeout(() => handlers.onPerms(next), ms);
		const { action, id } = message;
		if (action === "perms") reply({}, 0);
		else if (action === "perm-request" || action === "perm-open") {
			if (id === "accessibility") reply({ accessibility: true }, 1500);
			if (id === "input") reply({ input: true }, 1500);
			if (id === "screen") reply({ screen: "relaunch" }, 1500);
			if (id === "mic") reply({ mic: "allowed" }, 800);
		} else if (action === "relaunch") reply({ screen: "allowed" }, 900);
		else if (action === "fix-shortcuts" && (id === "screenshots" || id === "globe"))
			reply({ [id]: "free" });
		else if (action === "model-download") {
			let done = 0;
			const total = 670;
			const tick = window.setInterval(() => {
				done = Math.min(total, done + 67);
				handlers.onModel(done, total);
				if (done >= total) window.clearInterval(tick);
			}, 400);
		}
		return true;
	}

	if (preview) {
		handlers.onPerms(
			isWindows
				? { mic: "allowed", speech: "missing" }
				: {
						mic: "ask",
						accessibility: true,
						input: false,
						screen: "off",
						screenshots: "clash",
						globe: "free",
						speech: "preparing",
					},
		);
		seenPerms = false;
		window.bitties?.onLanguages({
			languages: [
				{ id: "en_AU", name: "English (Australia)" },
				{ id: "en_US", name: "English (United States)" },
				{ id: "fr_FR", name: "French (France)" },
				{ id: "zh_HK", name: "Chinese (Traditional, Hong Kong SAR China)" },
			],
			current: "en_AU",
			system: "en_AU",
		});
		window.bitties?.onPrefs({ "dictation-language": "" });
		const step = Number(params.get("step") ?? 0);
		show(Number.isFinite(step) ? step : 0);
	} else {
		// Hidden until the host answers, so the tabs don't flash up first; never stuck if it doesn't.
		root.setAttribute("data-setup", "pending");
		window.setTimeout(() => {
			if (root.getAttribute("data-setup") === "pending") root.removeAttribute("data-setup");
		}, 800);
		if (!sendToHost({ action: "setup-get" })) root.removeAttribute("data-setup");
	}

	return { handlers, onDictation, onScreenshot };
}
