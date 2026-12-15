// Whole-UI bench for the Bitties webview. Needs the bench client script tag in the dev build's
// built index.html (not the source): after `hutch electrobun build --env=dev`, add
// <script src="http://127.0.0.1:47615/client.js"></script> after index.css's <link>. `ready` = app init done.
const APP = "build/dev-macos-arm64/bitties-dev.app/Contents/MacOS/launcher";
const ready = () => !!window.bitties;

export default {
	time: 10,
	check: process.env.BITTIES_BENCH_ROOT
		? 'cd "$BITTIES_BENCH_ROOT" && hutch run check'
		: "hutch run check",
	cases: [
		// Run via sh scripts/capture-bench.sh in a private workdir, never the dev app.
		...[
			"area-cold",
			"window-cold",
			"area-repeat",
			"window-repeat",
			"area-large",
			"window-large",
			"control",
		].map((scenario) => ({
			name: `capture-${scenario}`,
			cmd: `./capture ${scenario}`,
			check: (out) => out.trim() === "ok",
		})),
		{ name: "launch", webview: { cmd: APP, ready } },
		{
			name: "tab-tour",
			webview: {
				cmd: APP,
				ready,
				action: async (p, ctx) => {
					for (const id of ["panel-switches", "panel-clipboard", "panel-sound", "panel-keys"]) {
						await p.click(`[data-show="${id}"]`);
						await p.waitFor(`#${id}:not([hidden])`);
						await p.click(`#${id} [data-back]`);
						await p.waitFor("#panel-home:not([hidden])");
					}
					ctx.mark("home-subpages");
					for (const [tab, panel] of [
						["tab-screenshot", "panel-screenshot"],
						["tab-dictation", "panel-dictation"],
						["tab-clean", "panel-clean"],
						["tab-home", "panel-home"],
					]) {
						await p.click(`#${tab}`);
						await p.waitFor(`#${panel}:not([hidden])`);
					}
					ctx.mark("tabs");
					return p.eval(() => document.querySelector("main > .panel:not([hidden])")?.id ?? "none");
				},
			},
			check: (visible) => visible === "panel-home" || `visible panel after tour: ${visible}`,
		},
		{
			name: "scroll-panels",
			webview: {
				cmd: APP,
				ready,
				action: async (p, ctx) => {
					for (const [tab, panel] of [
						["tab-clean", "panel-clean"],
						["tab-home", "panel-home"],
					]) {
						await p.click(`#${tab}`);
						await p.waitFor(`#${panel}:not([hidden])`);
						await p.scroll(`#${panel}`, 1500);
						await p.scroll(`#${panel}`, -1500);
					}
					ctx.mark("scrolled");
					return p.eval(() => document.getElementById("panel-home").scrollTop);
				},
			},
			check: (top) => top === 0 || `home scrollTop ${top} after scrolling back`,
		},
		{
			name: "deep-scan",
			timeout: 600000,
			webview: {
				cmd: APP,
				ready,
				action: async (p, ctx) => {
					await p.click("#tab-clean");
					await p.waitFor("#panel-clean:not([hidden])");
					await p.click('[data-clean-view="disk"]');
					await p.waitFor("#deep-rescan:not([hidden])", { timeout: 600000 });
					ctx.mark("looking");
					await p.click("#deep-rescan");
					await p.waitFor("#deep-rescan[hidden]", { state: "attached", timeout: 600000 });
					await p.waitFor("#deep-rescan:not([hidden])", { timeout: 600000 });
					ctx.mark("looked");
					return p.eval(() => document.querySelectorAll("#deep-list > *").length);
				},
			},
			check: (rows) => (typeof rows === "number" && rows >= 0) || `bad row count ${rows}`,
		},
		{
			name: "keys-search",
			webview: {
				cmd: APP,
				ready,
				action: async (p, ctx) => {
					await p.click('[data-show="panel-keys"]');
					await p.waitFor("#panel-keys:not([hidden])");
					await p.fill("#keys-search", "");
					await p.type("#keys-search", "cmd", { delay: 30 });
					ctx.mark("typed");
					const typed = await p.eval(() => document.getElementById("keys-search").value);
					await p.click("#panel-keys [data-back]");
					await p.waitFor("#panel-home:not([hidden])");
					return typed;
				},
			},
			check: (typed) => typed === "cmd" || `search box has "${typed}"`,
		},
	],
};
