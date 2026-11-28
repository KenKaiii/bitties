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
			"src/mainview/fonts/bricolage-grotesque-latin.woff2":
				"views/mainview/fonts/bricolage-grotesque-latin.woff2",
		},
		mac: {
			bundleCEF: false,
			// Also written to Info.plist as the permission prompts' usage descriptions.
			entitlements: {
				"com.apple.security.device.audio-input":
					"Bitties listens to your voice while you hold fn to dictate.",
				// Electrobun 2.0.7 writes no Info.plist text for this one; osascript sends the events and macOS asks for it.
				"com.apple.security.automation.apple-events":
					"Bitties reads the fonts and colours of the page in your browser when you press ⌥⇧⌘F.",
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
