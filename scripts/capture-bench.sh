#!/bin/sh
# Compile just the view and key table declarations, without helper startup or event taps.
set -eu
cd "$(dirname "$0")/.."
mkdir -p target
scratch=$(mktemp -d "$PWD/target/capture.XXXXXX")
{
    cat src/dictation/picker.swift
    sed -n '/^let functionKeyCode/,/^let spaceKeyCode/p; /^enum Bitty {/,/^}/p; /^enum Pill {/,/^}/p; /^final class CopiedView:/,/^}/p; /^final class ShortcutTap {/,/^    \]$/p' src/dictation/main.swift
    echo '}'
    cat scripts/capture-bench.swift
} > "$scratch/main.swift"
swiftc -O "$scratch/main.swift" src/dictation/sketch.swift -o "$scratch/capture"
export BITTIES_BENCH_ROOT="$PWD"
ln -s "$PWD/bench.config.mjs" "$scratch/bench.config.mjs"
cd "$scratch"
node ~/.gg/skills/bench/bench.mjs -P capture
node ~/.gg/skills/bench/bench.mjs -T --check capture
