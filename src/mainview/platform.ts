// The OS the page runs on, and the words and keycaps that differ between macOS and Windows.
// On Windows, Ctrl stands in for ⌘ and holding Ctrl+Win stands in for fn.

// `?platform=win32` lets the setup preview show the Windows steps in any browser.
const forced = new URLSearchParams(location.search).get("platform");
export const isWindows = forced ? forced === "win32" : /\bWindows\b/.test(navigator.userAgent);

export const words = isWindows
	? {
			hold: "Ctrl+Win",
			paste: "Ctrl+V",
			record: "Ctrl+Alt+Shift+5",
			store: "Credential Manager",
			unlock: "Windows Hello",
			model: "Downloading the speech model…",
			notPasted:
				"Copied. Paste it with Ctrl+V; apps running as administrator can't receive Bitties' paste.",
			utilityError: "That didn't work. Try again, or change it in Windows Settings.",
		}
	: {
			hold: "fn",
			paste: "⌘V",
			record: "⌥⇧⌘5",
			store: "Keychain",
			unlock: "Touch ID or your password",
			model: "Downloading Apple's speech model…",
			notPasted: "Copied. Allow Bitties under Accessibility to paste automatically.",
			utilityError: "That didn't work. Check Bitties' permissions in System Settings.",
		};

const WINDOWS_KEYS: Record<string, string> = {
	shift: "Shift",
	cmd: "Ctrl",
	alt: "Alt",
	fn: "Ctrl+Win",
};
// Windows writes shortcuts as Ctrl+Alt+Shift+key.
const WINDOWS_ORDER = ["cmd", "alt", "shift"];

function rank(element: Element): number {
	const at = WINDOWS_ORDER.indexOf(element.getAttribute("data-key") ?? "");
	return at < 0 ? WINDOWS_ORDER.length : at;
}

/** The primary shortcut modifier: ⌘ on macOS, Ctrl on Windows. */
export function primaryKey(event: KeyboardEvent): boolean {
	return isWindows ? event.ctrlKey && !event.metaKey : event.metaKey && !event.ctrlKey;
}

/** Marks the page with its OS and swaps in the Windows text and keycaps. */
export function applyPlatform(): void {
	document.documentElement.setAttribute("data-platform", isWindows ? "windows" : "mac");
	if (!isWindows) return;
	for (const element of document.querySelectorAll("[data-win]")) {
		element.textContent = element.getAttribute("data-win");
	}
	for (const cap of document.querySelectorAll("kbd[data-key]")) {
		const label = WINDOWS_KEYS[cap.getAttribute("data-key") ?? ""];
		if (label) cap.textContent = label;
	}
	for (const caps of document.querySelectorAll(".keycaps")) {
		caps.append(...Array.from(caps.children).sort((a, b) => rank(a) - rank(b)));
	}
}
