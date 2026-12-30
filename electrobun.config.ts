import type { ElectrobunConfig } from "./.hutch/devkit/api/config/ElectrobunConfig";

const { BITTIES_RELEASE_MODE: mode, ELECTROBUN_BUILD_ENV } = process.env;
const stable = ELECTROBUN_BUILD_ENV === "stable";
const macRelease = stable && (mode === "mac-sign" || mode === "mac-rehearse");
const winRelease = stable && (mode === "win-sign" || mode === "win-rehearse");
const signed = macRelease && mode === "mac-sign";

export default {
	scripts: macRelease
		? { postBuild: "scripts/release-hook.ts", postWrap: "scripts/release-hook.ts" }
		: winRelease
			? { postBuild: "scripts/release-hook.ts" }
			: {},
	app: {
		name: "bitties",
		identifier: "com.bitties.app",
		version: "0.0.1",
	},
	build: {
		mainProcess: "rust",
		rust: {
			manifest: "Cargo.toml",
			binary: "main",
		},
		views: {
			mainview: {
				entrypoint: "src/mainview/index.ts",
			},
		},
		copy: {
			"src/mainview/index.html": "views/mainview/index.html",
			"src/mainview/index.css": "views/mainview/index.css",
			"src/mainview/fonts/OFL.txt": "views/mainview/fonts/OFL.txt",
			"THIRD-PARTY.txt": "views/mainview/THIRD-PARTY.txt",
			"src/mainview/fonts/bricolage-grotesque-latin.woff2":
				"views/mainview/fonts/bricolage-grotesque-latin.woff2",
		},
		mac: {
			bundleCEF: false,
			codesign: signed,
			notarize: signed,
			entitlements: macRelease
				? {
						"com.apple.security.cs.allow-jit": false,
						"com.apple.security.cs.allow-unsigned-executable-memory": false,
						"com.apple.security.cs.disable-library-validation": false,
						"com.apple.security.device.audio-input": true,
						"com.apple.security.automation.apple-events": true,
					}
				: {
						"com.apple.security.device.audio-input":
							"Bitties uses the microphone for dictation while you hold fn or after you double-tap fn for hands-free mode.",
						// Electrobun 2.0.7 writes no Info.plist text for this one; osascript sends the events and macOS asks for it.
						"com.apple.security.automation.apple-events":
							"Bitties reads page styles or text when you request it, and controls System Events to change appearance.",
					},
		},
		linux: {
			bundleCEF: false,
		},
		win: {
			bundleCEF: false,
		},
	},
} satisfies ElectrobunConfig;
