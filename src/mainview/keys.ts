// Keys tab: your API keys and your clients' keys, stored in the macOS Keychain (Windows:
// Credential Manager) by the Rust side
// (src/keys.rs). The page only holds a key's value while it is shown, and forgets it when the tab is left.

import { words } from "./platform";

type Tone = "neutral" | "success" | "error";
type Send = (message: Record<string, unknown>) => boolean;
type React = (kind: string, className: string, ms: number) => void;

export interface KeysHandlers {
	onKeys: (req: number, ok: boolean, result: unknown) => void;
}

const NO_BRIDGE = "Can't reach the app. Try restarting Bitties.";
// Rust asks for Touch ID, the password or Windows Hello after this long without Keys; the page hides its list too.
const IDLE_MS = 60 * 60 * 1000;
// Rust starts a locked error with one of these; "nohello" means Windows Hello isn't set up.
const LOCK_PREFIX = /^(locked|nohello):/;

class LockedError extends Error {
	constructor(
		text: string,
		readonly needsHello = false,
	) {
		super(text);
	}
}

function lockedError(text: string): LockedError | null {
	const match = LOCK_PREFIX.exec(text);
	if (!match) return null;
	return new LockedError(text.slice(match[0].length), match[1] === "nohello");
}
const MASK = "••••••••••••";
const COPY_ICON =
	'<svg class="icon" viewBox="0 0 24 24" aria-hidden="true"><rect width="14" height="14" x="8" y="8" rx="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/></svg>';

type View = "mine" | "clients";
// client is null for your own keys.
interface Entry {
	client: string | null;
	name: string;
}

// Matches the Rust side's separator; names can't contain control characters.
const SEPARATOR = "\u001f";

function entryId(entry: Entry): string {
	return entry.client === null ? entry.name : `${entry.client}${SEPARATOR}${entry.name}`;
}

// How a key is named in messages and button labels: "Stripe" or "Acme's Stripe".
function entryLabel(entry: Entry): string {
	return entry.client === null ? entry.name : `${entry.client}'s ${entry.name}`;
}

function entryArgs(entry: Entry): Record<string, unknown> {
	return entry.client === null ? { name: entry.name } : { client: entry.client, name: entry.name };
}

function byId<T extends HTMLElement = HTMLElement>(id: string): T {
	const node = document.getElementById(id);
	if (!node) throw new Error(`Missing #${id}`);
	return node as T;
}

function button(className: string, text: string, label: string): HTMLButtonElement {
	const node = document.createElement("button");
	node.type = "button";
	node.className = className;
	node.textContent = text;
	node.setAttribute("aria-label", label);
	return node;
}

export function setupKeys(send: Send, react: React = () => {}) {
	// Bridge: each request gets a number; Rust answers with window.bitties.onKeys(req, ok, result).
	let nextReq = 1;
	const pending = new Map<
		number,
		{ resolve: (value: unknown) => void; reject: (err: Error) => void; timer: number }
	>();

	function request<T>(op: string, args: Record<string, unknown> = {}): Promise<T> {
		return new Promise<T>((resolve, reject) => {
			const req = nextReq++;
			// Long enough for the user to answer a Keychain permission prompt.
			const timer = window.setTimeout(() => {
				pending.delete(req);
				reject(new Error("Bitties didn't answer. Try again."));
			}, 120_000);
			pending.set(req, { resolve: (value) => resolve(value as T), reject, timer });
			if (!send({ action: "keys", op, req, args })) {
				window.clearTimeout(timer);
				pending.delete(req);
				reject(new Error(NO_BRIDGE));
			}
		});
	}

	const addButton = byId<HTMLButtonElement>("keys-add");
	const viewButtons = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-keys-view]"));
	const form = byId<HTMLFormElement>("keys-form");
	const formTitle = byId("keys-form-title");
	const clientBlock = byId("keys-client-block");
	const clientInput = byId<HTMLInputElement>("keys-client");
	const clientOptions = byId<HTMLDataListElement>("keys-client-options");
	const nameLabel = byId("keys-name-label");
	const nameInput = byId<HTMLInputElement>("keys-name");
	const valueInput = byId<HTMLInputElement>("keys-value");
	const valueToggle = byId<HTMLButtonElement>("keys-value-toggle");
	const valueHint = byId("keys-value-hint");
	const formError = byId("keys-form-error");
	const cancelButton = byId<HTMLButtonElement>("keys-cancel");
	const saveButton = byId<HTMLButtonElement>("keys-save");
	const searchLabel = byId("keys-search-label");
	const search = byId<HTMLInputElement>("keys-search");
	const empty = byId("keys-empty");
	const list = byId<HTMLUListElement>("keys-list");
	const status = byId("keys-status");
	const lockedBox = byId("keys-locked");
	const lockedText = byId("keys-locked-text");
	const unlockButton = byId<HTMLButtonElement>("keys-unlock");
	const helloButton = byId<HTMLButtonElement>("keys-hello");

	let view: View = "mine";
	let entries: Entry[] = [];
	let loaded = false;
	// null while adding; the original key while editing.
	let editing: Entry | null = null;
	// Row ids (entryId) for the one confirming a delete and the one showing Show / Edit / Delete.
	let confirmingDelete: string | null = null;
	let expanded: string | null = null;
	// Set while Rust refused to open Keys; the list stays hidden until Unlock succeeds.
	let locked: LockedError | null = null;
	const revealed = new Map<string, string>();
	const busy = new Set<string>();

	function show(text: string, tone: Tone = "neutral") {
		status.textContent = text;
		status.setAttribute("data-tone", tone);
	}

	function message(err: unknown): string {
		return err instanceof Error && err.message ? err.message : "Something went wrong.";
	}

	function focusRow(id: string, action: string) {
		const row = Array.from(list.querySelectorAll<HTMLElement>(".key-row")).find(
			(child) => child.getAttribute("data-id") === id,
		);
		row?.querySelector<HTMLButtonElement>(`[data-action="${action}"]`)?.focus();
	}

	// Client keys sit under one heading per client, in the order Rust sorted them.
	function renderGroups(shown: Entry[]): HTMLLIElement[] {
		const groups = new Map<string, Entry[]>();
		for (const entry of shown) {
			const client = entry.client ?? "";
			groups.set(client, [...(groups.get(client) ?? []), entry]);
		}
		return Array.from(groups, ([client, group]) => {
			const item = document.createElement("li");
			item.className = "key-group";
			const heading = document.createElement("h2");
			heading.className = "section-label key-group-title";
			heading.textContent = client;
			const rows = document.createElement("ul");
			rows.className = "key-group-rows";
			rows.setAttribute("aria-label", `${client} keys`);
			rows.append(...group.map(renderRow));
			item.append(heading, rows);
			return item;
		});
	}

	function render() {
		const query = search.value.trim().toLowerCase();
		const shown = entries.filter(
			(entry) =>
				entry.name.toLowerCase().includes(query) ||
				(entry.client ?? "").toLowerCase().includes(query),
		);
		// While the form is open it is the whole panel; the list comes back when it closes.
		const formOpen = !form.hidden;
		const isLocked = locked !== null && !formOpen;
		lockedBox.hidden = !isLocked;
		if (locked) {
			lockedText.textContent = locked.message;
			helloButton.hidden = !locked.needsHello;
		}
		search.hidden = formOpen || isLocked || (loaded && entries.length === 0);
		list.hidden = formOpen || isLocked;
		list.replaceChildren(...(view === "clients" ? renderGroups(shown) : shown.map(renderRow)));
		if (formOpen || isLocked) {
			empty.hidden = true;
		} else if (!loaded) {
			empty.hidden = false;
		} else if (entries.length === 0) {
			empty.textContent = view === "clients" ? "No client keys yet." : "No keys yet.";
			empty.hidden = false;
		} else if (shown.length === 0) {
			empty.textContent = `No keys match "${search.value.trim()}".`;
			empty.hidden = false;
		} else {
			empty.hidden = true;
		}
	}

	function renderRow(entry: Entry): HTMLLIElement {
		const id = entryId(entry);
		const name = entryLabel(entry);
		const row = document.createElement("li");
		row.className = "key-row";
		row.setAttribute("data-id", id);
		const isBusy = busy.has(id);
		const value = revealed.get(id);
		const open = expanded === id;

		const main = document.createElement("button");
		main.type = "button";
		main.className = "key-main";
		main.setAttribute("data-action", "expand");
		main.setAttribute("aria-expanded", String(open));
		const label = document.createElement("span");
		label.className = "key-name";
		label.textContent = entry.name;
		const shownValue = document.createElement("span");
		shownValue.className = value === undefined ? "key-value" : "key-value revealed";
		shownValue.textContent = value ?? MASK;
		if (value === undefined) shownValue.setAttribute("aria-hidden", "true");
		main.append(label, shownValue);
		main.addEventListener("click", () => {
			expanded = open ? null : id;
			confirmingDelete = null;
			render();
			focusRow(id, "expand");
		});

		const copy = button("icon-button", "", `Copy ${name}`);
		copy.innerHTML = COPY_ICON;
		copy.title = "Copy";
		copy.setAttribute("data-action", "copy");
		copy.disabled = isBusy;
		copy.addEventListener("click", () => copyKey(entry));

		const line = document.createElement("div");
		line.className = "key-line";
		line.append(main, copy);
		row.append(line);
		if (!open) return row;

		const actions = document.createElement("div");
		actions.className = "key-actions";
		if (confirmingDelete === id) {
			const question = document.createElement("span");
			question.className = "key-confirm";
			question.textContent = `Delete from your ${words.store}?`;
			const yes = button("secondary small", "Delete", `Delete ${name} for good`);
			yes.setAttribute("data-action", "confirm-delete");
			yes.setAttribute("data-tone", "error");
			yes.disabled = isBusy;
			yes.addEventListener("click", () => deleteKey(entry));
			const no = button("quiet small", "Cancel", `Cancel deleting ${name}`);
			no.setAttribute("data-action", "cancel-delete");
			no.addEventListener("click", () => {
				confirmingDelete = null;
				render();
				focusRow(id, "delete");
			});
			actions.append(question, yes, no);
		} else {
			const verb = value === undefined ? "Show" : "Hide";
			const toggle = button("secondary small", verb, `${verb} ${name}`);
			toggle.setAttribute("data-action", "toggle");
			toggle.disabled = isBusy;
			toggle.addEventListener("click", () => toggleKey(entry));
			const edit = button("secondary small", "Edit", `Edit ${name}`);
			edit.setAttribute("data-action", "edit");
			edit.disabled = isBusy;
			edit.addEventListener("click", () => openForm(entry));
			const remove = button("secondary small", "Delete", `Delete ${name}`);
			remove.setAttribute("data-action", "delete");
			remove.disabled = isBusy;
			remove.addEventListener("click", () => {
				confirmingDelete = id;
				render();
				focusRow(id, "cancel-delete");
			});
			actions.append(toggle, edit, remove);
		}
		row.append(actions);
		return row;
	}

	function load(): Promise<Entry[]> {
		if (view === "clients") return request<Entry[]>("list", { scope: "clients" });
		return request<string[]>("list").then((names) => names.map((name) => ({ client: null, name })));
	}

	function refresh() {
		const asked = view;
		return load()
			.then((next) => {
				// A switch while the Keychain answered: the newer view's own refresh wins.
				if (asked !== view) return;
				locked = null;
				entries = next;
				loaded = true;
				const ids = new Set(entries.map(entryId));
				for (const id of revealed.keys()) if (!ids.has(id)) revealed.delete(id);
				clientOptions.replaceChildren(
					...Array.from(
						new Set(entries.map((entry) => entry.client ?? "").filter(Boolean)),
						(client) => {
							const option = document.createElement("option");
							option.value = client;
							return option;
						},
					),
				);
				render();
			})
			.catch((err) => {
				if (asked !== view) return;
				if (err instanceof LockedError) {
					lock(err);
					return;
				}
				loaded = true;
				entries = [];
				render();
				empty.textContent = "Couldn't read your keys.";
				show(message(err), "error");
			});
	}

	// Runs one Keychain action for a row, keeping its buttons disabled until it answers.
	function withRow(id: string, action: string, work: () => Promise<void>) {
		if (busy.has(id)) return;
		busy.add(id);
		// macOS may ask to allow access first; say why nothing has happened yet.
		show(`Waiting for the ${words.store}…`);
		render();
		work()
			.then(() => {
				if (status.textContent === `Waiting for the ${words.store}…`) show("");
			})
			.catch((err) => {
				if (err instanceof LockedError) lock(err);
				else show(message(err), "error");
			})
			.finally(() => {
				busy.delete(id);
				render();
				focusRow(id, action);
			});
	}

	function copyKey(entry: Entry) {
		withRow(entryId(entry), "copy", () =>
			request("copy", entryArgs(entry)).then(() => {
				show(`Copied ${entryLabel(entry)}. Paste it with ${words.paste}.`, "success");
				react("kee", "r-jiggle", 520);
			}),
		);
	}

	function toggleKey(entry: Entry) {
		const id = entryId(entry);
		if (revealed.has(id)) {
			revealed.delete(id);
			render();
			focusRow(id, "toggle");
			return;
		}
		withRow(id, "toggle", () =>
			request<string>("reveal", entryArgs(entry)).then((value) => {
				if (visible && !locked) revealed.set(id, value);
			}),
		);
	}

	function deleteKey(entry: Entry) {
		const id = entryId(entry);
		withRow(id, "delete", () =>
			request("delete", entryArgs(entry)).then(() => {
				confirmingDelete = null;
				expanded = null;
				revealed.delete(id);
				entries = entries.filter((other) => entryId(other) !== id);
				if (editing && entryId(editing) === id) closeForm();
				show(`Deleted ${entryLabel(entry)}.`, "success");
				search.focus();
			}),
		);
	}

	function setValueVisible(visible: boolean) {
		valueInput.type = visible ? "text" : "password";
		valueToggle.textContent = visible ? "Hide" : "Show";
		valueToggle.setAttribute("aria-label", visible ? "Hide key" : "Show key");
	}

	function openForm(entry: Entry | null) {
		const forClient = view === "clients";
		editing = entry;
		confirmingDelete = null;
		formTitle.textContent =
			entry === null ? (forClient ? "New client key" : "New key") : `Edit ${entryLabel(entry)}`;
		clientBlock.hidden = !forClient;
		clientInput.required = forClient;
		clientInput.value = entry?.client ?? "";
		nameLabel.textContent = forClient ? "Key name" : "Name";
		nameInput.value = entry?.name ?? "";
		valueInput.value = "";
		valueInput.required = entry === null;
		valueHint.hidden = entry === null;
		formError.textContent = "";
		setValueVisible(false);
		form.hidden = false;
		addButton.disabled = true;
		show("");
		render();
		(forClient ? clientInput : nameInput).focus();
	}

	function closeForm() {
		const was = editing;
		form.hidden = true;
		clientInput.value = "";
		nameInput.value = "";
		valueInput.value = "";
		formError.textContent = "";
		setValueVisible(false);
		addButton.disabled = false;
		editing = null;
		render();
		return was;
	}

	function cancelForm() {
		const was = closeForm();
		if (was === null) addButton.focus();
		else focusRow(entryId(was), "edit");
	}

	function submitForm() {
		const forClient = view === "clients";
		const client = clientInput.value.trim();
		const name = nameInput.value.trim();
		const key = valueInput.value;
		formError.textContent = "";
		if (forClient && !client) {
			formError.textContent = "Give the client a name.";
			clientInput.focus();
			return;
		}
		if (!name) {
			formError.textContent = "Give the key a name.";
			nameInput.focus();
			return;
		}
		if (editing === null && !key.trim()) {
			formError.textContent = "Paste the key.";
			valueInput.focus();
			return;
		}
		const original = editing;
		const target = forClient ? { client, name } : { name };
		const saving =
			original === null
				? request<{ client?: string; name: string }>("add", { ...target, key })
				: request<{ client?: string; name: string }>("update", {
						...entryArgs(original),
						...(forClient ? { newClient: client } : {}),
						newName: name,
						key: key ? key : null,
					});
		saveButton.disabled = true;
		saveButton.textContent = "Saving…";
		saving
			.then(async (reply) => {
				const saved: Entry = { client: reply.client ?? null, name: reply.name };
				if (original !== null) revealed.delete(entryId(original));
				revealed.delete(entryId(saved));
				closeForm();
				await refresh();
				show(`Saved ${entryLabel(saved)}.`, "success");
				focusRow(entryId(saved), "copy");
			})
			.catch((err) => {
				formError.textContent = message(err);
			})
			.finally(() => {
				saveButton.disabled = false;
				saveButton.textContent = "Save";
			});
	}

	addButton.addEventListener("click", () => openForm(null));
	cancelButton.addEventListener("click", cancelForm);
	valueToggle.addEventListener("click", () => setValueVisible(valueInput.type === "password"));
	form.addEventListener("submit", (event) => {
		event.preventDefault();
		submitForm();
	});
	form.addEventListener("keydown", (event) => {
		if (event.key === "Escape") {
			event.preventDefault();
			cancelForm();
		}
	});
	// A stale "Give the key a name." shouldn't linger once the user starts fixing it.
	for (const input of [clientInput, nameInput, valueInput]) {
		input.addEventListener("input", () => {
			formError.textContent = "";
		});
	}
	search.addEventListener("input", () => {
		confirmingDelete = null;
		render();
	});

	// Your keys or your clients': nothing revealed or half-edited carries across.
	function setView(next: View) {
		if (next === view) return;
		view = next;
		for (const segment of viewButtons) {
			segment.setAttribute("aria-pressed", String(segment.getAttribute("data-keys-view") === next));
		}
		revealed.clear();
		confirmingDelete = null;
		expanded = null;
		closeForm();
		entries = [];
		loaded = false;
		search.value = "";
		const placeholder = next === "clients" ? "Search clients and keys" : "Search keys";
		search.placeholder = placeholder;
		searchLabel.textContent = next === "clients" ? "Search client keys" : "Search keys by name";
		empty.textContent = "Loading your keys…";
		show("");
		render();
		refresh();
	}
	for (const segment of viewButtons) {
		segment.addEventListener("click", () => {
			const next = segment.getAttribute("data-keys-view");
			if (next === "mine" || next === "clients") setView(next);
		});
	}

	let idleTimer = 0;

	function lock(err: LockedError) {
		window.clearTimeout(idleTimer);
		locked = err;
		for (const waiting of pending.values()) {
			window.clearTimeout(waiting.timer);
			waiting.reject(err);
		}
		pending.clear();
		clientOptions.replaceChildren();
		search.value = "";
		entries = [];
		loaded = true;
		revealed.clear();
		confirmingDelete = null;
		expanded = null;
		closeForm();
		show("");
		render();
	}

	// Each answer from Rust restarts the hour; when it runs out the page locks before Rust would.
	function stayUnlocked() {
		window.clearTimeout(idleTimer);
		idleTimer = window.setTimeout(
			() => lock(new LockedError(`Locked after an hour away. Use ${words.unlock}.`)),
			IDLE_MS,
		);
	}

	unlockButton.addEventListener("click", () => {
		unlockButton.disabled = true;
		unlockButton.textContent = "Unlocking…";
		refresh().finally(() => {
			unlockButton.disabled = false;
			unlockButton.textContent = "Unlock";
			if (!locked) search.focus();
		});
	});
	helloButton.addEventListener("click", () => send({ action: "perm-open", id: "hello" }));

	let visible = false;
	function setVisible(next: boolean) {
		if (next === visible) return;
		visible = next;
		if (next) {
			refresh();
			return;
		}
		// Nothing secret stays on screen once the user moves to another tab.
		revealed.clear();
		confirmingDelete = null;
		expanded = null;
		closeForm();
		show("");
		render();
	}

	const handlers: KeysHandlers = {
		onKeys(req, ok, result) {
			const waiting = pending.get(req);
			if (!waiting) return;
			pending.delete(req);
			window.clearTimeout(waiting.timer);
			if (ok) {
				stayUnlocked();
				waiting.resolve(result);
				return;
			}
			const text = typeof result === "string" ? result : "Something went wrong.";
			waiting.reject(lockedError(text) ?? new Error(text));
		},
	};

	const shareLock = () => lock(new LockedError(`Share-safe locked Keys. Use ${words.unlock}.`));
	return { setVisible, handlers, shareLock };
}
