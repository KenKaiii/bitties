# Bitties launch gate — 2026-12-13

**Mac: HOLD** — signature checks failed. **Windows: HOLD** — no verified native build or signature. Neither platform has installed-app evidence or matching green CI. See [candidate checks](#candidate-checks).

C = traced in source, P = observed pass, F = observed failure, U = untested, — = intentionally absent. C/U means source only; test results below apply only to their stated scope, not an installed run.

Traced README and feature map through `src/mainview` (index, platform, onboarding, clean, keys), `main.rs` (webview_event_bridge, handle_setup_message, run_tool, launch), Swift main and win/mod + keyboard. Home subpages have Back; tabs select Home/Capture/Talk/Clean. S = Shift+Cmd on Mac or Ctrl+Shift on Windows, A adds Option/Alt to S. Capture buttons and foreground keys feed screenshot/tool; native hooks and registered accelerators feed the same host handlers. Launcher letters in brackets.

| Feature           | Entry → action, fallback or difference                                                                                                                                                             | Mac | Windows |
| ----------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --- | ------- |
| screenshot        | Capture S4 [S] area, S5 [W] window; Space switches before drag, Esc/right click cancel; Mac system picker if unavailable                                                                           | C/U | C/U     |
| screen-text       | S2 [T] text → OCR or QR; empty/error feedback                                                                                                                                                      | C/U | C/U     |
| agent-shot        | A4 [A] agent → PNG + path, note while fresh (30 s), unchanged and same app, else normal paste                                                                                                      | C/U | C/U     |
| screen-record     | A5 [R] record-toggle or stop pill, 5 min cap; MP4 or gif-clips                                                                                                                                     | C/U | C/U     |
| colour-picker     | AC [C] pick-colour → hex; cancel; Mac system fallback                                                                                                                                              | C/U | C/U     |
| pin-image         | AP [P] pin, move/zoom/copy/close; empty feedback                                                                                                                                                   | C/U | C/U     |
| style-kit         | AF [F] style + copy-swatch; browser Apple Events or error                                                                                                                                          | C/U | —       |
| page-markdown     | AM [M] markdown selection or main page; same permissions                                                                                                                                           | C/U | —       |
| clean-links       | Copy and paste → clean-links → set-link on same copy                                                                                                                                               | C/U | C/U     |
| plain-paste       | AV [V] paste-plain, restore; Windows admin targets may block paste                                                                                                                                 | C/U | C/U     |
| clipboard-history | clipboard-history → AH [H] history-show, search/arrows/Enter/Esc; off clears, share closes; Windows image size only                                                                                | C/U | C/U     |
| shrink-images     | shrink-images → shrink-image only when worth replacing; agent path separate                                                                                                                        | C/U | C/U     |
| file-convert      | convert-pick → convert choice/progress/result; Mac images/video/audio, Windows images                                                                                                              | C/U | C/U     |
| dictation         | Hold fn / Ctrl+Win, release to paste or manual clipboard; status, Mac language/system default, Windows model download                                                                              | C/U | C/U     |
| hands-free        | Double tap hold key, tap finish, Escape cancel, 5 min cap                                                                                                                                          | C/U | C/U     |
| tidy-dictation    | tidy-dictation: Apple Intelligence or raw; Windows rules                                                                                                                                           | C/U | C/U     |
| sound-mixer       | Sound → mixer-list/set; Mac tap permission/settings, Windows session volume; quit release/reset                                                                                                    | C/U | C/U     |
| switches          | utilities-refresh/set: keep-awake [K] always/30m/1h/2h/agents, dark-mode [D], share-safe [X] temporary, hide-desktop-icons, show-hidden-files, auto-hide-dock/taskbar; sleep-display; Focus manual | C/U | C/U     |
| window-snap       | window-snap Ctrl+Option arrows halves, Return fill, C centre, Delete restore; Windows OS Snap                                                                                                      | C/U | —       |
| clean             | Running now stats/scan/services/sweep, groups/protected/fan, ignore, confirm close then separate force, settings_get/set                                                                           | C/U | C/U     |
| deep-clean        | Old files 30/90/180 days deep/rescan, deep_seen, select/confirm deep_run; caches vs Trash/Recycle Bin and simulator risk                                                                           | C/U | C/U     |
| health-alerts     | Alerts settings → memory, heat, CPU, leaks via notification                                                                                                                                        | C/U | C/U     |
| api-keys          | Mine/Clients unlock OS prompt/Hello settings, list/search/add/copy/reveal/hide/update/confirm delete; idle lock                                                                                    | C/U | C/U     |
| setup             | setup-get/step/done, back/skip/try; Mac perms request/open/guide-stop/relaunch/fix-shortcuts, Windows mic settings/model-download                                                                  | C/U | C/U     |
| launcher          | Option+Space toggle, letters above or search, recent three, arrows/Enter, Esc, [B] open                                                                                                            | C/U | —       |
| hotkeys           | Registered shortcuts + native events, repeat filtering, foreground keycaps; Mac system conflicts, input permissions                                                                                | C/U | C/U     |
| tray              | Close hides, Dock reopen/Cmd+Q on Mac; notification area open/quit on Windows                                                                                                                      | —   | C/U     |

## Capture evidence

Mac M4 Pro, `sh scripts/capture-bench.sh` (isolated target directory; original reports unchanged). Offscreen AppKit component tests P. Profile → thorough p95/max ms, CPU ms and RSS MB below, **whole fixture processes**, not shortcut latency. Second pass adds full decoded pixel comparison (extra decode and memory outside stage spans); no product changes. Load ~7/14. Not a speedup comparison.

```
                        profile              full validation
area 800x600            79.7/79.8 30 72      82.4/88.3 30 76
window                  79.5/79.7 30 72      76.4/80.2 30 76
area x4                 102/103   60 74      110/118   60 77
window x4               100/100   60 74      114/145   80 76
area 3840x2160          127/127   70 134     199/255  160 198
window 3840x2160        130/130   90 134     188/216  170 197
launcher table lookup   8.48/8.73  0 8       8.23/14.7  0 8
```

- Shortcut → picker: Mac registered 4/5 → start_screenshot (atomic admission) → worker → wait_for_pick (10 min timeout) → Picker.pickForShot; ShortcutTap handles related shortcuts including text/agent, Space and Esc. Windows keyboard::hook → helper or global accelerator → take_screenshot → Frozen::capture (virtual screen BitBlt and dim before on_open). First offscreen picker draw with initialization 56–59 ms, fourth ~3 ms. No actual window enumeration or panel presentation timed.
- Release → pasteable: Mac panel orderOut then **120 ms scheduled** to avoid capturing dimmer → picked → capture_to_clipboard → screencapture → osascript → PNG. Windows crop → clipboard::set_image publishes DIB and PNG. Synthetic private PNG encode/copy ~5 ms small, ~53 ms large; short native samples included libz. Not a measurement of the system capture commands or Windows formats.
- Copy → feedback: showCopied → CaptureTracker.finish reads image; Windows overlay::show_copied consumes remembered shot. Both schedule pill **600 ms** after scoop starts, immediate without scoop. Synthetic read/decode + pill drawing ~3 ms cold, <1 ms warm; no animation or human selection time in measurements.

No intermittent stall reproduced. No timing changes justified. Actual three end-to-end intervals, repeat physical presses, OCR recognition, agent paste, general clipboard fidelity and Windows timings U; test against a fixture desktop with a disposable login before release. Log shortcut, first presented frame, release, successful paste read, scoop and pill independently. Do not include user selection time.

## Safety and privacy evidence — isolated, not installed

- **Pass (fixtures):** simulator selection excludes defaults and bulk actions, rescan clears the choice, explicit confirmation includes permanent IDs. Synthetic folders only. No actual simulator deletion. Windows identity checks cross-compiled, not exercised on NTFS.
- **Pass (fixtures):** exclusive conversion output preserves a concurrent winner, failing preferences/setup saves are reported, Keys writes serialize and rollback failures surface. A mocked Share-safe event removed the revealed value from the panel and unlock returned a masked list. No OS credential changes.
- **Pass (fixtures):** scoped media expiry, model digest and range checks, native bridge URL and logging tests. Setup disclosure clipping at 390 px corrected; simulated model result and dock focus inspected. See [controls and outstanding issues](COMPLIANCE.md).
- Local recordings in `.gg/browser/`: `video-1797153112711.mp4` (mock selection), `video-1797153412442.mp4` and `shot-1797153430660-1.png` (mock Keys), `video-1797154053741.mp4` (setup). These are not installed-app evidence.

## Native matrix — U on both platforms

No clean, disposable Mac or Windows installation of this candidate was available. No new install, host setting change or real cleanup was attempted. No installed UI recording or installed regression result is claimed.

- On each clean profile, exercise setup, denial, relaunch, Home tools and restoration on quit, every capture path, Talk languages and hands-free, Clean scans/actions/alerts, launcher, tray and background lifecycle using synthetic content only.
- Check offline errors, idle and active CPU/memory, repeated navigation, shortcut latency and shutdown. Record OS, build digest, sanitized evidence and observed results per row above. Reproduce failures with isolated fixtures before adding regressions.

## Candidate checks

Working tree based on `0dd7f56`, including untracked sources, not the committed build. No install or launch. Keep existing releases and backups; this build has not demonstrated a safe upgrade, downgrade or restore.

- **P locally:** `hutch run check`, `cargo test --locked` (233/233), both Swift fixtures, and Clippy with warnings denied for Windows x64 MSVC and Linux x64 targets. Cross-target checks do not run either OS.
- **U for this tree:** `gh run list --workflow ci.yml` showed latest run `47465115138` failed on `0dd7f56` (Linux Clippy, Windows formatting), before these changes. Added macOS 26 to the build/check/test matrix and ran its Swift fixture commands locally. Windows remains a separate native job. No push or hosted run of this revision.
- **Open on both:** complete the installed matrix, including the intermittent shortcut investigation, accessibility and recovery tests. Resolve [dependency, attribution and publisher gaps](COMPLIANCE.md). Require green native CI and repeat package checks on the exact signed deliverables; rebuilding invalidates the hashes below.

### Mac arm64 — HOLD

- **P packaging only:** `hutch run build` on macOS 27.2.1 in an isolated copy. Compared sources, build configuration and lockfiles with the working tree. Stable `com.bitties.app` 0.0.1, build hash `2aw3njsefxhry`. SHA-256 of DMG: `27780d9b661beee5a33f05cefeac34bc09d66cd942492abc2e65be0cbcec4cb7`; compressed app payload: `575e05b576af9ac77729af3be4cd406c1c3f279a9bfc12427043971a5d8c4f5a`.
- **P contents:** DMG checksum valid; mounted read-only, compared embedded archive byte-for-byte, ejected. Uncompressed tar digest and length matched checksum metadata. Found arm64 launcher and main, icon, compiled JS and matching HTML, CSS, font, OFL and credits. Main contains the compiled Swift helper with its microphone and app-audio plist. App plist includes microphone text but no Apple Events description; check actual automation prompts on a clean Mac.
- **F distribution:** `codesign --verify --deep --strict` found an unsigned DMG and invalid resource seals on both the ad hoc wrapper and payload app. `spctl --assess --type execute` did not pass for any; `xcrun stapler validate` found no stapled tickets. Require a properly signed and notarized candidate with verified tickets, not a Gatekeeper bypass.
- **U recovery and runtime:** no clean launch, permission/relaunch, shortcut restoration, Keychain recovery or Trash restore proof. Simulator deletion and permanent cache removal have no in-app undo; verify independent recovery on disposable fixtures before relying on it.

### Windows x64 — HOLD

- **U distribution:** no native Windows host or matching installer. Run `hutch run build` there, hash the exact deliverables, inspect resources and notices, and run `Get-AuthenticodeSignature` on the installer and installed executables. Require valid signatures from the expected publisher and test SmartScreen, install, launch and quit without bypassing protections.
- **U recovery and runtime:** exercise NTFS identity and capture markers, replacement and busy-file refusal, Recycle Bin restoration, Hello and Credential Manager recovery, settings persistence, tray exit and interrupted model downloads. Permanent cleanup has no Recycle Bin fallback; use backed-up synthetic data only. No recovery of lost credentials or files demonstrated.
