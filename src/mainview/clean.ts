// Clean tab: the page side of Butters' engine (src/clean). Rows are only ever acted on by the
// opaque id the latest scan gave them; the Rust side re-checks everything before closing.

type Level = "smooth" | "busy" | "strained";
type Tone = "neutral" | "success" | "error";

interface Stats {
	memUsed: number;
	memTotal: number;
	swapUsed: number;
	cpu: number;
	cores: number;
	pressure: "normal" | "warn" | "critical" | "unknown";
	thermal: "nominal" | "fair" | "serious" | "critical" | "unknown";
}

interface Suggestion {
	id: string;
	key: string;
	kind: string;
	title: string;
	detail: string | null;
	reason: string;
	note: string | null;
	memory: number;
	cpu: number;
	ports: number[];
	recommended: boolean;
	polite: boolean;
	verb: string;
	disk: number;
}

type DeepCategory = "caches" | "projects" | "mobile" | "models";

interface DeepRow extends Suggestion {
	category: DeepCategory;
	upTo: boolean;
	removal: "delete" | "trash";
}

interface DeepStatus {
	supported: boolean;
	scanning: boolean;
	scannedAt: number | null;
	progress: { step: string; done: number; total: number; found: number; fraction: number } | null;
	rows: DeepRow[];
	cleaning: { keys: string[]; done: number; current: string | null } | null;
	lastClean: { cleared: number; trashed: number; count: number; finishedAt: number } | null;
	outcomes: Record<string, Outcome>;
}

interface Protected {
	key: string;
	title: string;
	memory: number;
	cpu: number;
	reason: string;
}

interface ScanResult {
	stats: Stats;
	level: Level;
	suggestions: Suggestion[];
	protected: Protected[];
}

interface ServicesResult {
	suggestions: Suggestion[];
}

type Outcome =
	| { status: "closed"; message: string; freed: number; disk: number }
	| { status: "still_running" | "needs_force" | "refused" | "failed"; message: string };

interface Settings {
	alerts: boolean;
	deep_clean_days: number;
}

interface FanResult {
	culprits: { label: string; avg: number; peak: number }[];
	minutes: number;
}

export interface CleanHandlers {
	onClean: (req: number, ok: boolean, result: unknown) => void;
	onCleanProgress: (status: DeepStatus) => void;
}

type Send = (message: Record<string, unknown>) => boolean;
type React = (kind: string, className: string, ms: number) => void;

const MB = 1024 * 1024;
const GB = 1024 * MB;
const NO_BRIDGE = "Can't reach the app. Try restarting Bitties.";

const CATEGORY_TITLES: Record<DeepCategory, string> = {
	caches: "Package caches",
	projects: "Old project builds",
	mobile: "Xcode and simulators",
	models: "Models and emulators",
};

function bytes(n: number): string {
	if (!(n > 0)) return "0 MB";
	if (n >= GB) return `${(n / GB).toFixed(1)} GB`;
	return `${Math.max(1, Math.round(n / MB))} MB`;
}

function el<K extends keyof HTMLElementTagNameMap>(
	tag: K,
	className: string,
	text?: string,
): HTMLElementTagNameMap[K] {
	const node = document.createElement(tag);
	if (className) node.className = className;
	if (text !== undefined) node.textContent = text;
	return node;
}

function byId<T extends HTMLElement>(id: string): T {
	const node = document.getElementById(id);
	if (!node) throw new Error(`#${id} missing`);
	return node as T;
}

function setMeter(bar: HTMLMeterElement | HTMLProgressElement, fraction: number) {
	bar.value = Math.min(1, Math.max(0, fraction));
}

function errorText(err: unknown): string {
	return err instanceof Error ? err.message : "Something went wrong.";
}

function isOutcome(value: unknown): value is Outcome {
	return typeof value === "object" && value !== null && "status" in value && "message" in value;
}

export function setupClean(send: Send, react: React = () => {}) {
	// Bridge: each request gets a number; Rust answers with window.bitties.onClean(req, ok, result).
	let nextReq = 1;
	const pending = new Map<
		number,
		{ resolve: (value: unknown) => void; reject: (err: Error) => void; timer: number }
	>();

	function request<T>(op: string, args: Record<string, unknown> = {}): Promise<T> {
		return new Promise<T>((resolve, reject) => {
			const req = nextReq++;
			const timer = window.setTimeout(() => {
				pending.delete(req);
				reject(new Error("Bitties didn't answer. Try again."));
			}, 120_000);
			pending.set(req, { resolve: (value) => resolve(value as T), reject, timer });
			if (!send({ action: "clean", op, req, args })) {
				window.clearTimeout(timer);
				pending.delete(req);
				reject(new Error(NO_BRIDGE));
			}
		});
	}

	const levelText = byId("clean-level");
	const memValue = byId("meter-mem-value");
	const memBar = byId<HTMLMeterElement>("meter-mem");
	const cpuValue = byId("meter-cpu-value");
	const cpuBar = byId<HTMLMeterElement>("meter-cpu");
	const segments = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-clean-view]"));
	const runningView = byId("clean-running");
	const diskView = byId("clean-disk");
	const runningEmpty = byId("running-empty");
	const runningList = byId<HTMLUListElement>("running-list");
	const sweepButton = byId<HTMLButtonElement>("clean-sweep");
	const protectedCount = byId("protected-count");
	const protectedList = byId<HTMLUListElement>("protected-list");
	const fanBox = byId<HTMLDetailsElement>("fan-box");
	const moreButton = byId<HTMLButtonElement>("clean-more-button");
	const morePop = byId("clean-more");
	const fanNote = byId("fan-note");
	const fanList = byId<HTMLUListElement>("fan-list");
	const deepProgress = byId("deep-progress");
	const deepStep = byId("deep-step");
	const deepBar = byId<HTMLProgressElement>("deep-bar");
	const deepEmpty = byId("deep-empty");
	const deepList = byId("deep-list");
	const deepRescan = byId<HTMLButtonElement>("deep-rescan");
	const alertsSwitch = byId<HTMLInputElement>("clean-alerts");
	const daysSelect = byId<HTMLSelectElement>("clean-days");
	const status = byId("clean-status");
	const cancelButton = byId<HTMLButtonElement>("clean-cancel");
	const goButton = byId<HTMLButtonElement>("clean-go");

	let visible = false;
	let view: "running" | "disk" = "running";
	let confirming = false;
	let closing = false;
	let scan: ScanResult | null = null;
	let services: ServicesResult | null = null;
	let deep: DeepStatus | null = null;
	let sweep: string[] = [];
	let settingsLoaded = false;
	let inFlight: Promise<unknown> = Promise.resolve();
	// Only what the user changed; everything else follows the engine's pre-tick.
	const runningChoice = new Map<string, boolean>();
	const deepChoice = new Map<string, boolean>();
	// Why a row is still there after a close (by key).
	const runningOutcomes = new Map<string, Outcome>();
	const forceArmed = new Set<string>();
	const timers: number[] = [];

	const show = (text: string, tone: Tone = "neutral") => {
		status.textContent = text;
		status.setAttribute("data-tone", tone);
	};

	const runningRows = (): Suggestion[] => {
		const rows = [...(scan?.suggestions ?? []), ...(services?.suggestions ?? [])];
		return rows.sort((a, b) => Number(b.recommended) - Number(a.recommended));
	};
	const runningTicked = (s: Suggestion) => runningChoice.get(s.key) ?? s.recommended;
	const deepTicked = (r: DeepRow) => deepChoice.get(r.key) ?? r.recommended;
	const deepBusy = () => Boolean(deep && (deep.scanning || deep.cleaning));
	const busy = () => closing || (view === "disk" && deepBusy());

	function checkRow(
		row: Suggestion,
		ticked: boolean,
		size: string,
		onToggle: (on: boolean) => void,
	): { item: HTMLLIElement; text: HTMLSpanElement; actions: HTMLDivElement } {
		const item = el("li", "clean-row");
		const label = el("label", "clean-check");
		const box = el("input", "check");
		box.type = "checkbox";
		box.checked = ticked;
		box.disabled = busy();
		box.addEventListener("change", () => onToggle(box.checked));
		const text = el("span", "row-text");
		text.append(el("span", "row-label", row.title));
		const desc = [row.reason, row.detail].filter(Boolean).join(" · ");
		if (desc) text.append(el("span", "row-desc", desc));
		if (row.note) text.append(el("span", "row-note", row.note));
		label.append(box, text, el("span", "row-size", size));
		const actions = el("div", "row-actions");
		item.append(label, actions);
		return { item, text, actions };
	}

	function renderRunning() {
		const rows = runningRows();
		const keys = new Set(rows.map((r) => r.key));
		for (const key of runningOutcomes.keys()) if (!keys.has(key)) runningOutcomes.delete(key);
		runningList.replaceChildren();
		for (const row of rows) {
			const size = row.disk > 0 ? bytes(row.disk) : bytes(row.memory);
			const { item, actions } = checkRow(row, runningTicked(row), size, (on) => {
				runningChoice.set(row.key, on);
				resetConfirm();
				updateFooter();
			});
			const outcome = runningOutcomes.get(row.key);
			if (outcome) {
				const tone = outcome.status === "still_running" ? "neutral" : "error";
				const message = el("span", "row-outcome", outcome.message);
				message.setAttribute("data-tone", tone);
				actions.append(message);
			}
			const canForce =
				!row.polite || outcome?.status === "needs_force" || outcome?.status === "still_running";
			if (canForce && outcome) {
				const armed = forceArmed.has(row.key);
				const force = el(
					"button",
					"secondary small",
					armed ? "Confirm force close" : "Force close",
				);
				force.type = "button";
				force.disabled = closing;
				if (armed) force.setAttribute("data-tone", "error");
				force.addEventListener("click", () => forceClose(row, force));
				force.addEventListener("blur", () => {
					if (forceArmed.delete(row.key)) {
						force.textContent = "Force close";
						force.removeAttribute("data-tone");
					}
				});
				actions.append(force);
			}
			const ignore = el("button", "link small row-ignore", "Ignore");
			ignore.type = "button";
			ignore.disabled = closing;
			ignore.setAttribute("aria-label", `Ignore ${row.title} from now on`);
			ignore.addEventListener("click", () => ignoreRow(row, "running"));
			item.append(ignore);
			runningList.append(item);
		}
		runningEmpty.hidden = rows.length > 0;
		runningEmpty.textContent = scan
			? "Nothing left over. Everything running looks in use."
			: "Checking what's running…";
		const ids = new Set(rows.map((r) => r.id));
		const sweepRows = rows.filter((r) => sweep.includes(r.id) && ids.has(r.id));
		sweepButton.hidden =
			sweepRows.length === 0 || rows.every((r) => runningTicked(r) === sweepRows.includes(r));
		sweepButton.disabled = closing;

		const guarded = scan?.protected ?? [];
		protectedCount.textContent = scan ? `(${guarded.length})` : "";
		protectedList.replaceChildren();
		for (const p of guarded) {
			const item = el("li", "clean-row");
			const line = el("div", "clean-check");
			const text = el("span", "row-text");
			text.append(el("span", "row-label", p.title), el("span", "row-desc", p.reason));
			line.append(text, el("span", "row-size", bytes(p.memory)));
			item.append(line);
			protectedList.append(item);
		}
		updateFooter();
	}

	function renderDeep() {
		const d = deep;
		const run = d?.cleaning;
		deepProgress.hidden = !(d?.scanning || run);
		if (d?.scanning && d.progress) {
			const p = d.progress;
			const counted = p.total > 0 ? ` ${p.done} of ${p.total}` : "";
			deepStep.textContent = `${p.step}${counted}… found ${bytes(p.found)}`;
			setMeter(deepBar, p.fraction);
		} else if (run) {
			const at = Math.min(run.done + 1, run.keys.length);
			deepStep.textContent = `Cleaning ${at} of ${run.keys.length}…`;
			setMeter(deepBar, run.keys.length ? run.done / run.keys.length : 0);
		}
		deepRescan.hidden = !d?.supported || deepBusy();
		deepList.replaceChildren();
		if (!d) {
			deepEmpty.hidden = false;
			deepEmpty.textContent = "Looking at your disk…";
		} else if (!d.supported) {
			deepEmpty.hidden = false;
			deepEmpty.textContent = "Deep clean isn't available on this system.";
		} else {
			deepEmpty.hidden = d.rows.length > 0 || d.scanning;
			deepEmpty.textContent = "Nothing worth cleaning right now.";
		}
		for (const category of Object.keys(CATEGORY_TITLES) as DeepCategory[]) {
			const rows = d?.rows.filter((r) => r.category === category) ?? [];
			if (!rows.length) continue;
			const heading = el("h2", "section-label clean-group", CATEGORY_TITLES[category]);
			const list = el("ul", "clean-list");
			list.setAttribute("aria-label", CATEGORY_TITLES[category]);
			for (const row of rows) {
				const size = `${row.upTo ? "up to " : ""}${bytes(row.disk)}`;
				const { text, item, actions } = checkRow(row, deepTicked(row), size, (on) => {
					deepChoice.set(row.key, on);
					resetConfirm();
					updateFooter();
				});
				text.append(
					el(
						"span",
						"row-desc",
						row.removal === "trash" ? "Goes to the Trash" : "Deleted, rebuilds when needed",
					),
				);
				const outcome = d?.outcomes[row.key];
				if (outcome) {
					const message = el("span", "row-outcome", outcome.message);
					message.setAttribute("data-tone", "error");
					actions.append(message);
				}
				const ignore = el("button", "link small row-ignore", "Ignore");
				ignore.type = "button";
				ignore.disabled = deepBusy();
				ignore.setAttribute("aria-label", `Ignore ${row.title} from now on`);
				ignore.addEventListener("click", () => ignoreRow(row, "disk"));
				item.append(ignore);
				list.append(item);
			}
			deepList.append(heading, list);
		}
		const done = d?.lastClean;
		if (done && !run) {
			const total = done.cleared + done.trashed;
			const trash = done.trashed
				? ` ${bytes(done.trashed)} of it is in the Trash until you empty it.`
				: "";
			show(`Cleaned ${done.count}, freed ${bytes(total)}.${trash}`, "success");
			request("deep_seen").catch(() => {});
		}
		updateFooter();
	}

	function updateFooter() {
		cancelButton.hidden = !confirming;
		if (view === "running") {
			const ticked = runningRows().filter(runningTicked);
			const total = ticked.reduce((sum, s) => sum + s.memory + s.disk, 0);
			goButton.disabled = closing || ticked.length === 0;
			goButton.textContent = closing
				? "Closing…"
				: confirming
					? `Yes, close ${ticked.length}`
					: ticked.length
						? `Close ${ticked.length}, free ${bytes(total)}`
						: "Nothing ticked";
		} else {
			const ticked = (deep?.rows ?? []).filter(deepTicked);
			const total = ticked.reduce((sum, r) => sum + r.disk, 0);
			const upTo = ticked.some((r) => r.upTo) ? "up to " : "";
			goButton.disabled = deepBusy() || ticked.length === 0;
			goButton.textContent = deep?.cleaning
				? "Cleaning…"
				: confirming
					? `Yes, clean ${ticked.length}`
					: ticked.length
						? `Clean ${ticked.length}, free ${upTo}${bytes(total)}`
						: "Nothing ticked";
		}
	}

	function resetConfirm() {
		if (!confirming) return;
		confirming = false;
		show("");
		updateFooter();
	}

	function renderStats(stats: Stats, level: Level) {
		const mem = stats.memTotal > 0 ? stats.memUsed / stats.memTotal : 0;
		memValue.textContent = `${bytes(stats.memUsed)} of ${bytes(stats.memTotal)}`;
		setMeter(memBar, mem);
		cpuValue.textContent = `${Math.round(stats.cpu)}%`;
		setMeter(cpuBar, stats.cpu / 100);
		const hot = stats.thermal === "serious" || stats.thermal === "critical";
		levelText.textContent = hot
			? "Running hot"
			: level === "strained"
				? "Strained"
				: level === "busy"
					? "Busy"
					: "Running smooth";
		levelText.setAttribute("data-level", hot ? "strained" : level);
	}

	// One request at a time touches the lists, so ids never change under a close.
	function queue<T>(work: () => Promise<T>): Promise<T> {
		const next = inFlight.then(work, work);
		inFlight = next.catch(() => {});
		return next;
	}

	const refreshScan = () => {
		if (closing || confirming) return Promise.resolve();
		return queue(() => request<ScanResult>("scan"))
			.then((result) => {
				if (closing || confirming) return;
				scan = result;
				renderStats(result.stats, result.level);
				return request<string[]>("sweep").then((ids) => {
					sweep = ids;
					renderRunning();
				});
			})
			.catch((err) => show(errorText(err), "error"));
	};

	const refreshServices = (cached: boolean) => {
		if (closing || confirming) return Promise.resolve();
		return queue(() => request<ServicesResult | null>("services", { cached }))
			.then((result) => {
				if (result && !closing && !confirming) {
					services = result;
					renderRunning();
				}
			})
			.catch((err) => show(errorText(err), "error"));
	};

	const refreshStats = () => {
		request<{ stats: Stats; level: Level }>("stats")
			.then((live) => renderStats(live.stats, live.level))
			.catch(() => {});
	};

	const refreshFan = () => {
		if (!fanBox.open) return;
		request<FanResult>("fan")
			.then((fan) => {
				fanList.replaceChildren();
				fanNote.hidden = fan.culprits.length > 0;
				for (const c of fan.culprits) {
					const item = el("li", "clean-row");
					const line = el("div", "clean-check");
					const text = el("span", "row-text");
					text.append(
						el("span", "row-label", c.label),
						el("span", "row-desc", `Peak ${Math.round(c.peak)}% of a core`),
					);
					line.append(text, el("span", "row-size", `${Math.round(c.avg)}% avg`));
					item.append(line);
					fanList.append(item);
				}
				if (fan.culprits.length) {
					fanList.setAttribute("aria-label", `Busiest in the last ${fan.minutes} min`);
				}
			})
			.catch(() => {});
	};

	const refreshDeep = (rescan: boolean) => {
		request<DeepStatus>("deep", { rescan })
			.then((result) => {
				deep = result;
				renderDeep();
			})
			.catch((err) => show(errorText(err), "error"));
	};

	async function closeTicked() {
		const ticked = runningRows().filter(runningTicked);
		if (!ticked.length) return;
		closing = true;
		confirming = false;
		renderRunning();
		await inFlight;
		let closed = 0;
		let freed = 0;
		for (const row of ticked) {
			show(`Closing ${row.title}…`);
			let outcome: Outcome;
			try {
				outcome = await request<Outcome>("close", { id: row.id, force: false });
			} catch (err) {
				outcome = { status: "failed", message: errorText(err) };
			}
			if (outcome.status === "closed") {
				closed++;
				freed += outcome.freed + outcome.disk;
				runningChoice.delete(row.key);
				runningOutcomes.delete(row.key);
			} else {
				runningOutcomes.set(row.key, outcome);
			}
		}
		closing = false;
		if (closed) react("dusty", "r-sweep", 760);
		const left = ticked.length - closed;
		const summary = closed ? `Closed ${closed}, freed ${bytes(freed)}.` : "Nothing closed.";
		show(
			left ? `${summary} ${left} still running, see below.` : summary,
			left ? "error" : "success",
		);
		await refreshScan();
		await refreshServices(false);
	}

	function forceClose(row: Suggestion, button: HTMLButtonElement) {
		if (!forceArmed.has(row.key)) {
			forceArmed.add(row.key);
			button.textContent = "Confirm force close";
			button.setAttribute("data-tone", "error");
			show(`Force close ${row.title}? Anything unsaved in it is lost.`, "error");
			return;
		}
		forceArmed.delete(row.key);
		closing = true;
		renderRunning();
		show(`Force closing ${row.title}…`);
		queue(() => request<Outcome>("close", { id: row.id, force: true }))
			.then((outcome) => {
				if (outcome.status === "closed") {
					runningOutcomes.delete(row.key);
					show(outcome.message, "success");
				} else {
					runningOutcomes.set(row.key, outcome);
					show(outcome.message, "error");
				}
			})
			.catch((err) => show(errorText(err), "error"))
			.finally(() => {
				closing = false;
				refreshScan();
			});
	}

	function ignoreRow(row: Suggestion, from: "running" | "disk") {
		queue(() => request("ignore", { id: row.id }))
			.then(() => {
				show(`Bitties will leave ${row.title} alone from now on.`);
				if (from === "disk" && deep) {
					deep = { ...deep, rows: deep.rows.filter((r) => r.key !== row.key) };
					renderDeep();
				} else {
					refreshScan();
					refreshServices(true);
				}
			})
			.catch((err) => show(errorText(err), "error"));
	}

	function cleanTicked() {
		const ids = (deep?.rows ?? []).filter(deepTicked).map((r) => r.id);
		confirming = false;
		request<DeepStatus>("deep_run", { ids })
			.then((result) => {
				deep = result;
				show("");
				react("dusty", "r-sweep", 760);
				renderDeep();
			})
			.catch((err) => {
				show(errorText(err), "error");
				refreshDeep(false);
			});
	}

	function askToConfirm() {
		confirming = true;
		if (view === "running") {
			const ticked = runningRows().filter(runningTicked);
			const first = ticked[0]?.title ?? "";
			const names = ticked.length > 1 ? `${first} and ${ticked.length - 1} more` : first;
			show(`Close ${names}? Apps are asked to quit, so they can save first.`);
		} else {
			const ticked = (deep?.rows ?? []).filter(deepTicked);
			const trashed = ticked.filter((r) => r.removal === "trash").length;
			const deleted = ticked.length - trashed;
			const parts = [
				deleted ? `${deleted} deleted (they rebuild when needed)` : "",
				trashed ? `${trashed} moved to the Trash` : "",
			].filter(Boolean);
			show(`Clean ${ticked.length}? ${parts.join(", ")}.`);
		}
		updateFooter();
		cancelButton.focus();
	}

	goButton.addEventListener("click", () => {
		if (!confirming) askToConfirm();
		else if (view === "running") closeTicked();
		else cleanTicked();
	});
	cancelButton.addEventListener("click", () => {
		resetConfirm();
		goButton.focus();
	});
	// More: alerts, disk age, protected and fan, kept off the main screen until asked for.
	function setMoreOpen(open: boolean, returnFocus = false) {
		morePop.hidden = !open;
		moreButton.setAttribute("aria-expanded", String(open));
		if (open) refreshFan();
		if (!open && returnFocus) moreButton.focus();
	}
	moreButton.addEventListener("click", () =>
		setMoreOpen(moreButton.getAttribute("aria-expanded") !== "true"),
	);
	document.addEventListener("pointerdown", (event) => {
		const target = event.target as Node | null;
		if (morePop.hidden || !target) return;
		if (!morePop.contains(target) && !moreButton.contains(target)) setMoreOpen(false);
	});

	byId("panel-clean").addEventListener("keydown", (event) => {
		if (event.key === "Escape" && !morePop.hidden) {
			event.preventDefault();
			setMoreOpen(false, true);
			return;
		}
		if (event.key === "Escape" && confirming) {
			event.preventDefault();
			resetConfirm();
			goButton.focus();
		}
	});

	sweepButton.addEventListener("click", () => {
		for (const row of runningRows()) runningChoice.set(row.key, sweep.includes(row.id));
		resetConfirm();
		renderRunning();
		show("Ticked the leftovers that are safe to close at the end of the day.");
	});

	fanBox.addEventListener("toggle", refreshFan);
	deepRescan.addEventListener("click", () => {
		show("");
		refreshDeep(true);
	});

	const setView = (next: "running" | "disk") => {
		if (busy()) return;
		view = next;
		confirming = false;
		show("");
		for (const segment of segments) {
			segment.setAttribute(
				"aria-pressed",
				String(segment.getAttribute("data-clean-view") === next),
			);
		}
		runningView.hidden = next !== "running";
		diskView.hidden = next !== "disk";
		if (next === "disk") {
			renderDeep();
			refreshDeep(false);
		} else {
			renderRunning();
			refreshScan();
		}
	};
	for (const segment of segments) {
		segment.addEventListener("click", () => {
			const next = segment.getAttribute("data-clean-view");
			if (next === "running" || next === "disk") setView(next);
		});
	}

	const saveSettings = (change: Partial<Settings>, revert: () => void) => {
		alertsSwitch.disabled = true;
		daysSelect.disabled = true;
		request<Settings>("settings_set", change)
			.then((saved) => {
				alertsSwitch.checked = saved.alerts;
				daysSelect.value = String(saved.deep_clean_days);
				if (view === "disk" && change.deep_clean_days !== undefined) {
					deepChoice.clear();
					refreshDeep(false);
				}
			})
			.catch((err) => {
				revert();
				show(errorText(err), "error");
			})
			.finally(() => {
				alertsSwitch.disabled = false;
				daysSelect.disabled = false;
			});
	};
	alertsSwitch.addEventListener("change", () => {
		const on = alertsSwitch.checked;
		saveSettings({ alerts: on }, () => {
			alertsSwitch.checked = !on;
		});
	});
	let savedDays = daysSelect.value;
	daysSelect.addEventListener("change", () => {
		const previous = savedDays;
		savedDays = daysSelect.value;
		saveSettings({ deep_clean_days: Number(daysSelect.value) }, () => {
			daysSelect.value = previous;
			savedDays = previous;
		});
	});

	const loadSettings = () => {
		request<Settings>("settings_get")
			.then((s) => {
				settingsLoaded = true;
				alertsSwitch.checked = s.alerts;
				daysSelect.value = String(s.deep_clean_days);
				savedDays = daysSelect.value;
				alertsSwitch.disabled = false;
				daysSelect.disabled = false;
			})
			.catch(() => {});
	};

	function setVisible(next: boolean) {
		if (next === visible) return;
		visible = next;
		while (timers.length) window.clearInterval(timers.pop());
		if (!next) {
			resetConfirm();
			setMoreOpen(false);
			return;
		}
		if (!settingsLoaded) loadSettings();
		refreshStats();
		if (view === "running") {
			refreshServices(true).then(() => refreshServices(false));
			refreshScan();
		} else {
			refreshDeep(false);
		}
		timers.push(
			window.setInterval(refreshStats, 2_000),
			window.setInterval(() => {
				if (view === "running") refreshScan().then(refreshFan);
			}, 10_000),
			window.setInterval(() => {
				if (view === "running") refreshServices(false);
			}, 60_000),
		);
	}

	const handlers: CleanHandlers = {
		onClean(req, ok, result) {
			const waiting = pending.get(req);
			if (!waiting) return;
			pending.delete(req);
			window.clearTimeout(waiting.timer);
			if (ok) waiting.resolve(result);
			else if (isOutcome(result)) waiting.reject(new Error(result.message));
			else waiting.reject(new Error(typeof result === "string" ? result : "Something went wrong."));
		},
		onCleanProgress(next) {
			deep = next;
			if (view === "disk") renderDeep();
		},
	};

	return { setVisible, handlers };
}
