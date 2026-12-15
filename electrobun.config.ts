import type { ElectrobunConfig } from "electrobun";

export default {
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
			// Also written to Info.plist as the permission prompts' usage descriptions.
			entitlements: {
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
