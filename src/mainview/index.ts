import { type CleanHandlers, setupClean } from "./clean";
import { type KeysHandlers, setupKeys } from "./keys";
import { type SetupHandlers, setupOnboarding } from "./onboarding";
import { applyPlatform, isWindows, primaryKey, words } from "./platform";

type ScreenshotStatus =
	| "started"
	| "copied"
	| "cancelled"
	| "error"
	| "reading"
	| "text-copied"
	| "text-empty"
	| "agent-copied"
	| "record-selecting"
	| "recording"
	| "clip-done"
	| "colour-copied"
	| "style-reading"
	| "style-copied"
	| "pin-empty"
	| "shot-note"
	| "markdown-reading"
	| "markdown-copied";
type ClipboardEvent =
	| "link-cleaned"
	| "plain-pasted"
	| "plain-error"
	| "history-pasted"
	| "image-shrunk";
type ConvertStage = "picked" | "progress" | "done" | "error";
interface ConvertPick {
	name: string;
	kind: string;
	targets: { id: string; label: string }[];
}
interface MixerApp {
	app: string;
	name: string;
	level: number;
}
type Prefs = Record<string, boolean | string>;
// Apple's speech languages on this Mac, the one in use, and the one "Same as Mac" means.
interface Languages {
	languages: { id: string; name: string }[];
	current: string;
	system: string;
}
interface StyleKit {
	host: string;
	fonts: { family: string; weights: string[]; sizes: string[] }[];
	colors: { hex: string; role: string }[];
	css: string;
}
type DictationEvent =
	| "ready"
	| "preparing"
	| "listening"
	| "transcribing"
	| "done"
	| "empty"
	| "cancelled"
	| "error"
	| "shot-note";
type UtilityStates = Record<string, boolean | number | null>;
type Tone = "neutral" | "success" | "error";

interface BittiesHandlers extends CleanHandlers, KeysHandlers, SetupHandlers {
	onScreenshot: (status: ScreenshotStatus, message: string) => void;
	onUtilities: (states: UtilityStates) => void;
	onUtilityError: (id: string, message: string) => void;
	onDictation: (event: DictationEvent, text: string, pasted: boolean) => void;
	onKeysHeld: (keys: string) => void;
	onPrefs: (prefs: Prefs) => void;
	onLanguages: (info: Languages) => void;
	onStyleKit: (kit: StyleKit) => void;
	onTidyUnavailable: (reason: string) => void;
	onClipboard: (event: ClipboardEvent, text: string) => void;
	onConvert: (stage: ConvertStage, detail: unknown) => void;
	onMixer: (apps: MixerApp[]) => void;
}

declare global {
	interface Window {
		__electrobunSendToHost?: (message: unknown) => void;
		bitties?: BittiesHandlers;
	}
}

// Messages go to the Rust main process; false when the bridge is missing.
function sendToHost(message: Record<string, unknown>): boolean {
	if (!window.__electrobunSendToHost) return false;
	window.__electrobunSendToHost(message);
	return true;
}

function statusLine(element: HTMLElement) {
	return (text: string, tone: Tone = "neutral") => {
		element.textContent = text;
		element.setAttribute("data-tone", tone);
	};
}

// The dock bitties react to what their tool just did; the class is removed again after `ms`.
type React = (kind: string, className: string, ms: number) => void;

const react: React = (kind, className, ms) => {
	const bitty = document.querySelector<SVGElement>(`:is(.tab, .nav-row) .bitty-${kind}`);
	if (!bitty) return;
	bitty.classList.remove(className);
	// Restart the animation when the same reaction fires twice in a row.
	void bitty.getBoundingClientRect();
	bitty.classList.add(className);
	window.setTimeout(() => bitty.classList.remove(className), ms);
};

function flash() {
	const overlay = document.getElementById("flash");
	if (!overlay) return;
	overlay.classList.remove("on");
	void overlay.getBoundingClientRect();
	overlay.classList.add("on");
}

const NO_BRIDGE = "Can't reach the app. Try restarting Bitties.";

// Tabs and Home's sub-pages share one switch: a sub-page keeps its parent's tab selected.
function setupPanels(onShow: (panelId: string) => void) {
	const tabs = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
	const panels = Array.from(document.querySelectorAll<HTMLElement>("main > .panel:not(.setup)"));
	const selectedTab = () => tabs.find((tab) => tab.getAttribute("aria-selected") === "true");

	const showPanel = (id: string) => {
		const target = document.getElementById(id);
		if (!target) return;
		const parent = target.getAttribute("data-parent") ?? id;
		for (const panel of panels) panel.hidden = panel !== target;
		for (const tab of tabs) {
			const selected = tab.getAttribute("aria-controls") === parent;
			tab.setAttribute("aria-selected", String(selected));
			tab.tabIndex = selected ? 0 : -1;
		}
		target.scrollTop = 0;
		onShow(id);
	};

	tabs.forEach((tab, index) => {
		tab.addEventListener("click", () => showPanel(tab.getAttribute("aria-controls") ?? ""));
		tab.addEventListener("keydown", (event) => {
			const target =
				event.key === "ArrowRight"
					? (index + 1) % tabs.length
					: event.key === "ArrowLeft"
						? (index - 1 + tabs.length) % tabs.length
						: event.key === "Home"
							? 0
							: event.key === "End"
								? tabs.length - 1
								: -1;
			if (target < 0) return;
			event.preventDefault();
			const next = tabs[target];
			if (next) {
				showPanel(next.getAttribute("aria-controls") ?? "");
				next.focus();
			}
		});
	});

	for (const opener of document.querySelectorAll<HTMLElement>("[data-show]")) {
		opener.addEventListener("click", () => {
			const id = opener.getAttribute("data-show") ?? "";
			showPanel(id);
			const back = document.getElementById(id)?.querySelector<HTMLElement>("[data-back]");
			(back ?? selectedTab())?.focus();
		});
	}

	for (const back of document.querySelectorAll<HTMLElement>("[data-back]")) {
		back.addEventListener("click", () => {
			const page = back.closest<HTMLElement>(".panel");
			const parent = page?.getAttribute("data-parent");
			if (!page || !parent) return;
			showPanel(parent);
			const opener = document
				.getElementById(parent)
				?.querySelector<HTMLElement>(`[data-show="${page.id}"]`);
			(opener ?? selectedTab())?.focus();
		});
	}

	const first = tabs[0]?.getAttribute("aria-controls");
	if (first) showPanel(first);
	return showPanel;
}

// ⇧⌘4 drags an area, ⇧⌘5 picks a window (Ctrl on Windows).
function screenshotShortcut(event: KeyboardEvent): "area" | "window" | null {
	if (!primaryKey(event) || !event.shiftKey || event.altKey) return null;
	return event.code === "Digit4" ? "area" : event.code === "Digit5" ? "window" : null;
}

// The other capture hotkeys; Bitties' own page sees them while it's in front.
function toolShortcut(event: KeyboardEvent): string | null {
	if (!primaryKey(event) || !event.shiftKey) return null;
	if (!event.altKey) return event.code === "Digit2" ? "text" : null;
	const tools: Record<string, string> = {
		Digit4: "agent",
		Digit5: "record",
		KeyC: "colour",
		KeyP: "pin",
		KeyH: "history",
		// The page style kit and Markdown copy are macOS-only.
		...(isWindows ? {} : { KeyF: "style", KeyM: "markdown" }),
	};
	return tools[event.code] ?? null;
}

function bytes(count: number): string {
	if (count >= 1_000_000) return `${(count / 1_000_000).toFixed(1)} MB`;
	if (count >= 1_000) return `${Math.round(count / 1_000)} KB`;
	return `${count} bytes`;
}

// Status lines stay within their two reserved lines.
function preview(text: string, max = 80): string {
	const flat = text.replace(/\s+/g, " ").trim();
	return flat.length > max ? `${flat.slice(0, max - 1)}…` : flat;
}

// Capture's "More" popover: opens from its button, closes on Escape or a click outside.
function setupCaptureMore() {
	const button = document.getElementById("capture-more-button");
	const pop = document.getElementById("capture-more");
	const panel = document.getElementById("panel-screenshot");
	if (!button || !pop || !panel) return;
	const setOpen = (open: boolean, returnFocus = false) => {
		pop.hidden = !open;
		button.setAttribute("aria-expanded", String(open));
		if (!open && returnFocus) button.focus();
	};
	button.addEventListener("click", () => setOpen(button.getAttribute("aria-expanded") !== "true"));
	document.addEventListener("pointerdown", (event) => {
		const target = event.target as Node | null;
		if (pop.hidden || !target) return;
		if (!pop.contains(target) && !button.contains(target)) setOpen(false);
	});
	panel.addEventListener("keydown", (event) => {
		if (event.key === "Escape" && !pop.hidden) {
			event.preventDefault();
			setOpen(false, true);
		}
	});
}

function setupScreenshot(): BittiesHandlers["onScreenshot"] {
	const button = document.getElementById("take-screenshot") as HTMLButtonElement | null;
	const status = document.getElementById("screenshot-status");
	const help = document.getElementById("screenshot-help") as HTMLDetailsElement | null;
	if (!button || !status) return () => {};
	const show = statusLine(status);

	const takeScreenshot = (mode: "area" | "window" = "area") => {
		if (!sendToHost({ action: "screenshot", mode })) {
			show(NO_BRIDGE, "error");
		}
	};
	button.addEventListener("click", () => takeScreenshot("area"));
	for (const shot of document.querySelectorAll<HTMLElement>("[data-shot]")) {
		shot.addEventListener("click", () => takeScreenshot("window"));
	}
	for (const tool of document.querySelectorAll<HTMLElement>("[data-tool]")) {
		tool.addEventListener("click", () => {
			const id = tool.getAttribute("data-tool");
			if (id && !sendToHost({ action: "tool", id })) show(NO_BRIDGE, "error");
		});
	}

	// The global shortcuts only see keys sent to other apps, so handle them here while Bitties is in front.
	document.addEventListener("keydown", (event) => {
		const mode = screenshotShortcut(event);
		if (mode) {
			event.preventDefault();
			if (!event.repeat) takeScreenshot(mode);
			return;
		}
		const tool = toolShortcut(event);
		if (tool) {
			event.preventDefault();
			if (!event.repeat) sendToHost({ action: "tool", id: tool });
		}
	});

	const copied = (text: string) => {
		show(text, "success");
		react("snap", "r-snap", 360);
		flash();
	};

	return (state, message) => {
		button.disabled = state === "started";
		if (state === "started") show("Waiting for your selection…");
		else if (state === "copied") copied(`Copied. Paste it anywhere with ${words.paste}.`);
		else if (state === "reading") show("Reading the text…");
		else if (state === "text-copied") copied(`Copied. Paste it anywhere with ${words.paste}.`);
		else if (state === "text-empty") show(message || "No text found in that area.");
		else if (state === "agent-copied") copied("Copied the image and its path.");
		else if (state === "record-selecting") show("Drag an area to record. Esc cancels.");
		else if (state === "recording")
			show(`Recording. Press ${words.record} or click Stop to finish.`);
		else if (state === "clip-done") copied("Copied the clip. Paste it into a chat or email.");
		else if (state === "colour-copied") copied(`Copied ${message}.`);
		else if (state === "style-reading") show("Reading the page's styles…");
		else if (state === "style-copied") copied(`Copied ${message || "the page"}'s styles as CSS.`);
		else if (state === "pin-empty") show(message || "Copy an image first.");
		else if (state === "markdown-reading") show("Reading the page…");
		else if (state === "markdown-copied") copied(`Copied ${message || "the page"} as Markdown.`);
		else if (state === "shot-note") copied("Copied the shot and your note.");
		else if (state === "cancelled") show("Cancelled.");
		else {
			show(message || "Something went wrong.", "error");
			if (help) help.open = true;
		}
	};
}

function setupUtilities() {
	const statuses = ["utilities-status", "switches-status"]
		.map((id) => document.getElementById(id))
		.filter((element): element is HTMLElement => element !== null)
		.map(statusLine);
	const sleepButton = document.getElementById("sleep-display") as HTMLButtonElement | null;
	const switches = Array.from(document.querySelectorAll<HTMLInputElement>("input[data-utility]"));
	// Home's quick-switch tiles: toggle buttons for the same utilities.
	const tiles = Array.from(document.querySelectorAll<HTMLButtonElement>("button[data-utility]"));
	const awakeMode = document.getElementById("keep-awake-mode") as HTMLSelectElement | null;
	const awakeDesc = document.getElementById("keep-awake-desc");
	const show = (text: string, tone: Tone = "neutral") => {
		for (const line of statuses) line(text, tone);
	};
	let awakeUntil: number | null = null;
	// Share-safe holds Keep awake's length until it ends.
	let shareSafeOn = false;
	// A tile waiting for the host's answer ignores more clicks but keeps keyboard focus.
	const pending = new Set<HTMLButtonElement>();
	const time = (ms: number) =>
		new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
	const tileOn = (tile: HTMLButtonElement) => tile.getAttribute("aria-pressed") === "true";
	// A tile says its state in words: "Off", "Until 14:30", "While agents work".
	const paintTile = (tile: HTMLButtonElement) => {
		const state = tile.querySelector<HTMLElement>(".tile-state");
		if (!state) return;
		const on = tileOn(tile);
		const text = !on
			? "Off"
			: tile.getAttribute("data-utility") === "keep-awake"
				? awakeUntil !== null
					? `Until ${time(awakeUntil)}`
					: awakeMode?.value === "agents"
						? "While agents work"
						: "On"
				: (state.getAttribute("data-on") ?? "On");
		state.textContent = text;
		state.title = text;
	};
	const setTile = (tile: HTMLButtonElement, on: boolean) => {
		tile.setAttribute("aria-pressed", String(on));
		paintTile(tile);
	};
	// "Until 14:30" while a timed Keep awake runs; otherwise what the chosen length means.
	const describeAwake = () => {
		if (awakeDesc) {
			awakeDesc.textContent =
				awakeUntil !== null
					? `Until ${time(awakeUntil)}`
					: awakeMode?.value === "agents"
						? "While an agent is busy"
						: awakeMode?.value === "always"
							? "While Bitties is open"
							: "Turns itself off";
		}
		for (const tile of tiles)
			if (tile.getAttribute("data-utility") === "keep-awake") paintTile(tile);
	};
	awakeMode?.addEventListener("change", () => {
		show("");
		describeAwake();
		if (!sendToHost({ action: "keep-awake-mode", id: awakeMode.value })) {
			show(NO_BRIDGE, "error");
		}
	});
	// Flip's knob slides over while any switch is on.
	const syncFlip = () => {
		const on = switches.some((input) => input.checked) || tiles.some(tileOn);
		document.querySelector(".tab .bitty-flip")?.classList.toggle("k-on", on);
	};

	const refresh = () => {
		if (!sendToHost({ action: "utilities-refresh" })) {
			show(NO_BRIDGE, "error");
		}
	};

	for (const input of switches) {
		input.addEventListener("change", () => {
			const id = input.getAttribute("data-utility");
			if (!id) return;
			syncFlip();
			input.disabled = true;
			show("");
			if (!sendToHost({ action: "utility-set", id, on: input.checked })) {
				input.checked = !input.checked;
				input.disabled = false;
				syncFlip();
				show(NO_BRIDGE, "error");
			}
		});
	}

	for (const tile of tiles) {
		tile.addEventListener("click", () => {
			const id = tile.getAttribute("data-utility");
			if (!id || pending.has(tile)) return;
			const on = !tileOn(tile);
			setTile(tile, on);
			syncFlip();
			pending.add(tile);
			tile.setAttribute("aria-disabled", "true");
			show("");
			if (!sendToHost({ action: "utility-set", id, on })) {
				pending.delete(tile);
				tile.removeAttribute("aria-disabled");
				setTile(tile, !on);
				syncFlip();
				show(NO_BRIDGE, "error");
			}
		});
	}

	sleepButton?.addEventListener("click", () => {
		show("");
		sendToHost({ action: "sleep-display" });
	});

	// Settings can change outside Bitties, so re-read them whenever the user comes back.
	window.addEventListener("focus", () => {
		const open = ["panel-home", "panel-switches"].some(
			(id) => document.getElementById(id)?.hidden === false,
		);
		if (open) refresh();
	});

	// The saved length comes with the prefs.
	const onPrefs = (prefs: Prefs) => {
		const mode = prefs["keep-awake-mode"];
		if (!awakeMode || typeof mode !== "string") return;
		awakeMode.value = mode;
		awakeMode.disabled = shareSafeOn;
		describeAwake();
	};

	const handlers: Pick<BittiesHandlers, "onUtilities" | "onUtilityError"> = {
		onUtilities(states) {
			// Share-safe owns the other switches while it's on, so it can put them back as they were.
			const shareSafe = states["share-safe"] === true;
			if (shareSafe && !shareSafeOn) keys.shareLock();
			shareSafeOn = shareSafe;
			for (const input of switches) {
				const id = input.getAttribute("data-utility") ?? "";
				const value = states[id];
				input.disabled = typeof value !== "boolean" || (shareSafe && id !== "share-safe");
				if (typeof value === "boolean") input.checked = value;
			}
			const until = states["keep-awake-until"];
			awakeUntil = typeof until === "number" ? until : null;
			for (const tile of tiles) {
				const id = tile.getAttribute("data-utility") ?? "";
				const value = states[id];
				pending.delete(tile);
				tile.removeAttribute("aria-disabled");
				tile.disabled = typeof value !== "boolean" || (shareSafe && id !== "share-safe");
				if (typeof value === "boolean") setTile(tile, value);
			}
			if (awakeMode) awakeMode.disabled = shareSafe;
			const note = document.getElementById("share-safe-note");
			if (note) note.hidden = !shareSafe;
			describeAwake();
			syncFlip();
		},
		onUtilityError(id, message) {
			// A tile that failed goes back to what it was; the host's next report confirms it.
			for (const tile of tiles) {
				if (tile.getAttribute("data-utility") !== id || !pending.delete(tile)) continue;
				tile.removeAttribute("aria-disabled");
				setTile(tile, !tileOn(tile));
			}
			syncFlip();
			show(message || words.utilityError, "error");
		},
	};
	return { refresh, handlers, onPrefs };
}

// Home: one card when Clean has something worth freeing, and a count beside each sub-page row.
function setupHome(peek: () => Promise<{ total: number; text: string } | null>) {
	const nudge = document.getElementById("home-nudge");
	const nudgeTitle = document.getElementById("home-nudge-title");
	const later = document.getElementById("home-nudge-later");
	const allGood = document.getElementById("home-all-good");
	const clipMeta = document.getElementById("clip-meta");
	const soundMeta = document.getElementById("sound-meta");
	// Below this, freeing space isn't worth interrupting anyone for.
	const WORTH = 500 * 1024 * 1024;
	let total = 0;
	// "Not now" holds until there's another WORTH more to free.
	let dismissedAt: number | null = null;

	later?.addEventListener("click", () => {
		dismissedAt = total;
		if (nudge) nudge.hidden = true;
		if (allGood) {
			allGood.hidden = false;
			allGood.tabIndex = -1;
			allGood.focus();
		}
	});

	const refresh = () => {
		sendToHost({ action: "mixer-list" });
		peek().then((found) => {
			if (!nudge || !nudgeTitle || !allGood) return;
			if (!found) {
				nudge.hidden = true;
				allGood.hidden = true;
				return;
			}
			total = found.total;
			const worth = total >= WORTH && (dismissedAt === null || total >= dismissedAt + WORTH);
			nudgeTitle.textContent = `${found.text} can be freed`;
			nudgeTitle.title = nudgeTitle.textContent;
			nudge.hidden = !worth;
			allGood.hidden = worth;
		});
	};

	return {
		refresh,
		onPrefs(prefs: Prefs) {
			if (!clipMeta) return;
			const on = ["clean-links", "shrink-images", "clipboard-history"].filter(
				(id) => prefs[id] === true,
			).length;
			clipMeta.textContent = `${on} of 3 on`;
		},
		onMixer(apps: MixerApp[]) {
			if (soundMeta)
				soundMeta.textContent = apps.length ? `${apps.length} playing` : "Nothing playing";
		},
	};
}

function setupClipboard(): BittiesHandlers["onClipboard"] {
	const status = document.getElementById("clipboard-status");
	const show = status ? statusLine(status) : () => {};
	return (event, text) => {
		if (event === "link-cleaned") show(`Cleaned a copied link: ${preview(text, 60)}`, "success");
		else if (event === "plain-pasted") show("Pasted as plain text.", "success");
		else if (event === "history-pasted") show("Pasted from clipboard history.", "success");
		else if (event === "image-shrunk") {
			const [before, after] = text.split(" ").map(Number);
			show(
				before && after
					? `Shrank a copied image from ${bytes(before)} to ${bytes(after)}.`
					: "Shrank a copied image.",
				"success",
			);
		} else show(text || "Couldn't paste as plain text.", "error");
	};
}

function isConvertPick(detail: unknown): detail is ConvertPick {
	if (typeof detail !== "object" || detail === null) return false;
	const pick = detail as Partial<ConvertPick>;
	return typeof pick.name === "string" && Array.isArray(pick.targets);
}

// Clipboard › Files: pick a file in a native dialog, then the format; the copy lands next to it.
function setupConvert(): BittiesHandlers["onConvert"] {
	const pick = document.getElementById("convert-pick") as HTMLButtonElement | null;
	const choices = document.getElementById("convert-choices");
	const file = document.getElementById("convert-file");
	const formats = document.getElementById("convert-formats");
	const bar = document.getElementById("convert-bar") as HTMLProgressElement | null;
	const status = document.getElementById("convert-status");
	if (!pick || !choices || !file || !formats || !bar || !status) return () => {};
	const show = statusLine(status);
	let name = "";

	const setBusy = (busy: boolean) => {
		pick.disabled = busy;
		for (const button of formats.querySelectorAll("button")) button.disabled = busy;
		bar.hidden = !busy;
	};

	pick.addEventListener("click", () => {
		show("");
		if (!sendToHost({ action: "convert-pick" })) {
			show(NO_BRIDGE, "error");
		}
	});

	return (stage, detail) => {
		if (stage === "picked" && isConvertPick(detail)) {
			name = detail.name;
			file.textContent = `Make ${name} into:`;
			formats.replaceChildren(
				...detail.targets.map((target) => {
					const item = document.createElement("li");
					const button = document.createElement("button");
					button.type = "button";
					button.className = "secondary small";
					button.textContent = target.label;
					button.addEventListener("click", () => {
						setBusy(true);
						bar.removeAttribute("value");
						show(`Converting ${name}…`);
						if (!sendToHost({ action: "convert", id: target.id })) {
							setBusy(false);
							show(NO_BRIDGE, "error");
						}
					});
					item.append(button);
					return item;
				}),
			);
			choices.hidden = false;
			show("");
			formats.querySelector("button")?.focus();
		} else if (stage === "progress" && typeof detail === "number") {
			setBusy(true);
			// Images finish too fast to measure; the bar just shows it's working until then.
			if (detail > 0) bar.value = detail;
			else bar.removeAttribute("value");
		} else if (stage === "done") {
			setBusy(false);
			choices.hidden = true;
			pick.focus();
			show(`Saved ${String(detail)} next to the original.`, "success");
		} else if (stage === "error") {
			setBusy(false);
			show(String(detail || "Couldn't convert that file."), "error");
		}
	};
}

interface MixerRow {
	item: HTMLLIElement;
	name: HTMLLabelElement;
	input: HTMLInputElement;
	value: HTMLOutputElement;
}

// Sound: one slider per app playing sound, polled while the tab is open.
function setupMixer() {
	const list = document.getElementById("mixer-rows");
	const empty = document.getElementById("mixer-empty");
	const note = document.getElementById("mixer-note");
	const noteText = document.getElementById("mixer-note-text");
	const settings = document.getElementById("mixer-settings");
	const rows = new Map<string, MixerRow>();
	// The app whose slider is in the user's hand; polling never moves it.
	let held: string | null = null;
	let timer: number | undefined;
	let next = 0;

	settings?.addEventListener("click", () => sendToHost({ action: "perm-open", id: "screen" }));

	const paint = (row: MixerRow, percent: number) => {
		row.input.value = String(percent);
		row.input.style.setProperty("--fill", `${percent}%`);
		row.input.setAttribute("aria-valuetext", `${percent}%`);
		row.value.textContent = `${percent}%`;
	};

	const create = (app: string): MixerRow => {
		const id = `mixer-${next++}`;
		const item = document.createElement("li");
		item.className = "row";
		const name = document.createElement("label");
		name.className = "row-label mixer-name";
		name.htmlFor = id;
		const end = document.createElement("span");
		end.className = "row-end";
		const input = document.createElement("input");
		input.type = "range";
		input.className = "slider";
		input.id = id;
		input.min = "0";
		input.max = "100";
		input.step = "5";
		const value = document.createElement("output");
		value.className = "mixer-value";
		value.htmlFor.add(id);
		end.append(input, value);
		item.append(name, end);
		const row = { item, name, input, value };
		input.addEventListener("input", () => {
			held = app;
			if (note) note.hidden = true;
			paint(row, Number(input.value));
			sendToHost({ action: "mixer-set", id: app, level: Number(input.value) / 100 });
		});
		input.addEventListener("change", () => {
			held = null;
		});
		input.addEventListener("blur", () => {
			if (held === app) held = null;
		});
		rows.set(app, row);
		return row;
	};

	const render = (apps: MixerApp[]) => {
		if (!list) return;
		const playing = new Set(apps.map((app) => app.app));
		for (const [app, row] of rows) {
			if (playing.has(app) || app === held) continue;
			row.item.remove();
			rows.delete(app);
		}
		apps.forEach((app, index) => {
			const row = rows.get(app.app) ?? create(app.app);
			row.name.textContent = app.name;
			row.input.setAttribute("aria-label", `${app.name} volume`);
			if (app.app !== held) paint(row, Math.round(app.level * 100));
			if (list.children[index] !== row.item)
				list.insertBefore(row.item, list.children[index] ?? null);
		});
		if (empty) empty.hidden = rows.size > 0;
	};

	const poll = () => {
		if (!document.hidden) sendToHost({ action: "mixer-list" });
	};

	const setVisible = (visible: boolean) => {
		window.clearInterval(timer);
		timer = undefined;
		if (!visible) return;
		poll();
		timer = window.setInterval(poll, 2000);
	};

	const onError = (message: string) => {
		if (!note || !noteText) return;
		noteText.textContent = message;
		note.hidden = false;
	};

	return { render, setVisible, onError };
}

function setupDictation(): BittiesHandlers["onDictation"] {
	const status = document.getElementById("dictation-status");
	const wave = document.getElementById("dictation-wave");
	const help = document.getElementById("dictation-help") as HTMLDetailsElement | null;
	const hum = document.querySelector(".tab .bitty-hum");
	if (!status) return () => {};
	const show = statusLine(status);
	const ready = `Ready. Hold ${words.hold} to dictate.`;

	const setStage = (event: DictationEvent) => {
		const listening = event === "listening";
		hum?.classList.toggle("r-listen", listening);
		wave?.classList.toggle("on", listening);
	};

	return (event, text, pasted) => {
		setStage(event);
		if (event === "ready" || event === "cancelled") show(ready);
		else if (event === "preparing") show(text || words.model);
		else if (event === "listening")
			show(
				text === "hands-free"
					? `Hands-free: tap ${words.hold} to finish, Esc to cancel.`
					: `Listening… let go of ${words.hold} to paste.`,
			);
		else if (event === "transcribing") show("Turning speech into text…");
		else if (event === "empty")
			show(text || `Didn't catch anything. Hold ${words.hold} and try again.`);
		else if (event === "error") {
			show(text || "Dictation isn't working.", "error");
			if (help) help.open = true;
		} else if (event === "shot-note") {
			show(`Shot + note copied. Paste both with ${words.paste}.`, "success");
		} else if (event === "done") {
			show(
				pasted ? "Pasted and copied to your clipboard." : words.notPasted,
				pasted ? "success" : "neutral",
			);
		}
	};
}

// Keycaps press down with the real keys. The helper sees them in any app; the page's own
// key events cover the time Bitties is in front without Input Monitoring.
function setupKeycaps(): BittiesHandlers["onKeysHeld"] {
	const caps = Array.from(document.querySelectorAll<HTMLElement>("kbd[data-key]"));
	let fromHelper = new Set<string>();
	const fromPage = new Set<string>();
	const render = () => {
		for (const cap of caps) {
			const key = cap.getAttribute("data-key") ?? "";
			cap.classList.toggle("down", fromHelper.has(key) || fromPage.has(key));
		}
	};
	const pageKey = (event: KeyboardEvent) =>
		event.key === "Shift"
			? "shift"
			: event.key === (isWindows ? "Control" : "Meta")
				? "cmd"
				: event.key === "Alt"
					? "alt"
					: event.code === "Digit2"
						? "2"
						: event.code === "Digit4"
							? "4"
							: event.code === "Digit5"
								? "5"
								: null;
	document.addEventListener("keydown", (event) => {
		const key = pageKey(event);
		if (key) fromPage.add(key);
		render();
	});
	document.addEventListener("keyup", (event) => {
		const key = pageKey(event);
		if (key) fromPage.delete(key);
		render();
	});
	window.addEventListener("blur", () => {
		fromPage.clear();
		render();
	});
	return (keys) => {
		fromHelper = new Set(keys.split(" ").filter(Boolean));
		render();
	};
}

// Bitties' own switches (prefs.json), shown in whichever tab they belong to.
function setupPrefs(): BittiesHandlers["onPrefs"] {
	const switches = Array.from(document.querySelectorAll<HTMLInputElement>("[data-pref]"));
	for (const input of switches) {
		input.addEventListener("change", () => {
			const id = input.getAttribute("data-pref");
			if (!id) return;
			input.disabled = true;
			if (!sendToHost({ action: "pref-set", id, on: input.checked })) {
				input.checked = !input.checked;
				input.disabled = false;
			}
		});
	}
	return (prefs) => {
		for (const input of switches) {
			const value = prefs[input.getAttribute("data-pref") ?? ""];
			input.disabled = typeof value !== "boolean";
			if (typeof value === "boolean") input.checked = value;
		}
		const tidy = document.querySelector<HTMLInputElement>('[data-pref="tidy-dictation"]');
		const note = document.getElementById("tidy-note");
		if (note && tidy && !tidy.checked) note.hidden = true;
	};
}

// Every dictation language picker (Dictation tab and setup), kept in step with the saved choice.
function setupLanguages() {
	const pickers = Array.from(document.querySelectorAll<HTMLSelectElement>("select[data-language]"));
	const descs = Array.from(document.querySelectorAll<HTMLElement>("[data-language-desc]"));
	const plainDesc = new Map(descs.map((desc) => [desc, desc.textContent ?? ""]));
	let saved: string | null = null;
	let offered = "";
	let info: Languages | null = null;

	const render = () => {
		if (info) {
			const list = info;
			const key = JSON.stringify([list.languages, list.system]);
			if (key !== offered) {
				offered = key;
				for (const picker of pickers) {
					picker.replaceChildren(
						new Option("Same as Mac", ""),
						...list.languages.map((language) => new Option(language.name, language.id)),
					);
				}
			}
		}
		for (const picker of pickers) {
			picker.value = saved ?? "";
			// A saved language this Mac no longer offers reads as the Mac's own.
			if (picker.selectedIndex < 0) picker.value = "";
			picker.disabled = saved === null || info === null;
		}
		// "Same as Mac" names the Mac's language underneath, so the picker itself stays short.
		const system = info?.languages.find((language) => language.id === info?.system)?.name;
		for (const desc of descs) {
			// Setup's row is narrower, so it names just the language.
			const nameOnly = desc.getAttribute("data-language-desc") === "name";
			if (!saved && system) desc.textContent = nameOnly ? system : `${system}, from your Mac`;
			else desc.textContent = plainDesc.get(desc) ?? "";
		}
	};

	for (const picker of pickers) {
		picker.addEventListener("change", () => {
			const id = picker.value;
			// The host echoes the saved prefs back; until then every picker shows the new pick.
			if (sendToHost({ action: "dictation-language", id })) saved = id;
			render();
		});
	}

	return {
		onPrefs(prefs: Prefs) {
			const id = prefs["dictation-language"];
			if (typeof id !== "string") return;
			saved = id;
			render();
		},
		onLanguages(next: Languages) {
			info = next;
			render();
		},
	};
}

function setupTidyNote(): BittiesHandlers["onTidyUnavailable"] {
	const note = document.getElementById("tidy-note");
	const tidy = document.querySelector<HTMLInputElement>('[data-pref="tidy-dictation"]');
	return (reason) => {
		if (!note || !tidy?.checked) return;
		note.textContent = `${reason} Pasting as heard for now.`;
		note.hidden = false;
	};
}

function setupStyleKit(): BittiesHandlers["onStyleKit"] {
	const host = document.getElementById("style-host");
	const colours = document.getElementById("style-colours");
	const fonts = document.getElementById("style-fonts");
	return (kit) => {
		if (!colours || !fonts) return;
		if (host) host.textContent = `From ${kit.host || "the page"}. Click to copy.`;
		colours.replaceChildren(
			...kit.colors.map((colour) => {
				const item = document.createElement("li");
				const button = document.createElement("button");
				button.type = "button";
				button.className = "quiet small swatch";
				button.title = `Copy ${colour.hex} (${colour.role})`;
				button.setAttribute("aria-label", `Copy ${colour.role} colour ${colour.hex}`);
				const chip = document.createElement("span");
				chip.className = "swatch-chip";
				chip.setAttribute("aria-hidden", "true");
				// The page's own colour: data, not a theme value.
				chip.style.background = colour.hex;
				button.append(chip, colour.hex);
				button.addEventListener("click", () =>
					sendToHost({ action: "copy-swatch", id: colour.hex }),
				);
				item.append(button);
				return item;
			}),
		);
		fonts.replaceChildren(
			...kit.fonts.map((font) => {
				const item = document.createElement("li");
				item.className = "style-font";
				const name = document.createElement("span");
				name.textContent = font.family;
				const meta = document.createElement("span");
				meta.className = "style-font-meta";
				meta.textContent = [font.weights.join(", "), font.sizes.join(", ")]
					.filter(Boolean)
					.join(" · ");
				item.append(name, meta);
				return item;
			}),
		);
		colours.hidden = kit.colors.length === 0;
		fonts.hidden = kit.fonts.length === 0;
	};
}

applyPlatform();
setupCaptureMore();
const utilities = setupUtilities();
const clean = setupClean(sendToHost, react);
const keys = setupKeys(sendToHost, react);
const onScreenshot = setupScreenshot();
const onDictation = setupDictation();
const onPrefSwitches = setupPrefs();
const languages = setupLanguages();
const onClipboard = setupClipboard();
const onConvert = setupConvert();
const mixer = setupMixer();
const home = setupHome(clean.peek);
// Setup's Try it step watches the same dictation and screenshot events as the tabs.
let onboarding: ReturnType<typeof setupOnboarding> | null = null;
window.bitties = {
	onScreenshot(status, message) {
		onScreenshot(status, message);
		onboarding?.onScreenshot(status);
	},
	onDictation(event, text, pasted) {
		onDictation(event, text, pasted);
		onboarding?.onDictation(event, text);
	},
	onSetup: () => {},
	onPerms: () => {},
	onModel: () => {},
	onKeysHeld: setupKeycaps(),
	onPrefs(prefs) {
		onPrefSwitches(prefs);
		utilities.onPrefs(prefs);
		languages.onPrefs(prefs);
		home.onPrefs(prefs);
	},
	onLanguages: languages.onLanguages,
	onStyleKit: setupStyleKit(),
	onTidyUnavailable: setupTidyNote(),
	...utilities.handlers,
	...clean.handlers,
	...keys.handlers,
	onClipboard,
	onConvert,
	onMixer(apps) {
		mixer.render(apps);
		home.onMixer(apps);
	},
	// Mixer problems belong under its sliders, not at the top of the tab.
	onUtilityError(id, message) {
		if (id === "mixer") mixer.onError(message);
		else utilities.handlers.onUtilityError(id, message);
	},
};
// The helper may have reported its status before this page finished loading.
sendToHost({ action: "dictation-status" });
sendToHost({ action: "prefs-get" });
setupPanels((panelId) => {
	mixer.setVisible(panelId === "panel-sound");
	clean.setVisible(panelId === "panel-clean");
	keys.setVisible(panelId === "panel-keys");
	if (panelId === "panel-home" || panelId === "panel-switches") utilities.refresh();
	if (panelId === "panel-home") home.refresh();
});
onboarding = setupOnboarding(sendToHost);
Object.assign(window.bitties, onboarding.handlers);
