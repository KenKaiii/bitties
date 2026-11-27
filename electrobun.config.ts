import type { ElectrobunConfig } from "electrobun";

export default {
	app: {
		name: "bitties",
		identifier: "helloworld.electrobun.dev",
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
		},
		mac: {
			bundleCEF: false,
		},
		linux: {
			bundleCEF: false,
		},
		win: {
			bundleCEF: false,
		},
	},
} satisfies ElectrobunConfig;
