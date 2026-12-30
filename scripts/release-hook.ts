import { execFileSync } from "node:child_process";

export default function () {
	const { ELECTROBUN_BUILD_ENV, ELECTROBUN_APP_NAME, ELECTROBUN_OS, ELECTROBUN_ARCH } = process.env;
	if (ELECTROBUN_BUILD_ENV !== "stable" || ELECTROBUN_APP_NAME !== "bitties") {
		throw new Error("Unexpected release hook context");
	}
	if (ELECTROBUN_OS === "macos" && ELECTROBUN_ARCH === "arm64") {
		execFileSync("python3", ["scripts/release.py", "mac-plist"], { stdio: "inherit" });
		return;
	}
	if (ELECTROBUN_OS === "win" && ELECTROBUN_ARCH === "x64") {
		execFileSync(
			"pwsh",
			["-NoProfile", "-NonInteractive", "-File", "scripts/release-windows.ps1", "payload"],
			{ stdio: "inherit" },
		);
		return;
	}
	throw new Error("Unsupported candidate platform");
}
