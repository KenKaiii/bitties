// @hutch cli=0.30.0 cottontail=0.7.8
export default {
	scripts: {
		install: ["hutch", "install", "--frozen-lockfile"],
		start: ["hutch", "electrobun", "dev"],
		dev: ["hutch", "electrobun", "dev", "--watch"],
		build: ["hutch", "electrobun", "build", "--env=stable"],
		lint: ["hutch", "pm", "exec", "biome", "lint", "."],
		format: ["hutch", "pm", "exec", "biome", "format", "--write", "."],
		typecheck: ["hutch", "pm", "exec", "tsc", "--noEmit", "-p", "."],
		fix: "hutch pm exec biome check --write . && cargo fmt",
		"lint:rust": ["cargo", "clippy", "--all-targets", "--locked", "--", "-D", "warnings"],
		"format:rust": ["cargo", "fmt"],
		check:
			"hutch pm exec biome check . && hutch pm exec tsc --noEmit -p . && cargo fmt --check && cargo clippy --all-targets --locked -- -D warnings",
	},
	electrobun: {
		version: "2.0.7",
	},
};
