# Bitties

An all-in-one toolbox for macOS and Windows 10/11. Each tab in the window is one tool. The tools below are described with their macOS hotkeys; [Windows](#windows) lists what differs there.

## First run

A short setup opens in the window the first time (and once for existing installs). It takes about a minute:

1. **Hi**: meet the five Bitties.
2. **Allow** (macOS): Accessibility, Input Monitoring, Screen Recording and Microphone. Each row turns green once it's allowed. Microphone shows macOS's own prompt; the others open the right pane of System Settings with a panel underneath to drag Bitties into the list. Screen Recording only works after a relaunch, so its row offers **Reopen**, and setup comes back on the same step.
3. **Shortcuts** (macOS): **Fix it** turns off the macOS ⇧⌘4/⇧⌘5 screenshot shortcuts and sets "Press globe key to" to Do Nothing. If macOS doesn't take the change, the row links to Keyboard settings instead. It also shows whether Apple's speech model is ready.
4. **Try it**: a real dictation and a real ⇧⌘4 tick their rows.

On Windows the middle steps are one: **Set up dictation**, with the microphone setting and the speech model download (670 MB, with progress; you can carry on while it runs). Progress is saved in `setup.json` in Bitties' app data folder, and you can go back or skip the optional steps. Bitties no longer shows permission prompts at launch: setup asks for them, and a tool that needs one asks the first time you use it.

## Tools

Closing the window doesn't quit Bitties: it stays in the Dock with its hotkeys and dictation working. Click the Dock icon to bring the window back, and press ⌘Q to quit.

- **Capture**: one hotkey per job, each result straight on the clipboard.
  - ⇧⌘4 (or _Take screenshot_) drags an area; ⇧⌘5 picks a window. For these to reach Bitties, turn off the macOS ⇧⌘4 and ⇧⌘5 shortcuts (System Settings › Keyboard › Keyboard Shortcuts › Screenshots).
  - ⇧⌘2 drags an area and copies its text, read on-device with Apple's Vision. If the area holds a QR code, its link is copied instead. Turn off ⇧⌘2 in any app that already uses it.
  - ⌥⇧⌘4 drags an area for AI agents: one clipboard item holds both the image and its file path (`$TMPDIR/bitties-shots/shot-<time>.png`), so it pastes into Claude Code or Codex in a terminal. Shots are deleted after a day.
  - **Point & Tell**: right after an agent shot, hold fn and say what's wrong. While the shot is under 30 seconds old, still on the clipboard and the same app is in front, your words aren't pasted; they join the shot instead (`<path> <your words>` next to the image), and the pill says _Shot + note copied_. One ⌘V in the terminal gives Claude Code or Codex both. Otherwise (say, the shot was already pasted into a terminal) dictation pastes as usual.
  - ⌥⇧⌘P pins the image on the clipboard (a screenshot, an agent shot, any copied picture) on top of every window, by the cursor. Drag to move it, scroll or pinch to zoom, ⌘C copies it again, and Esc or a double-click closes it. Several pins can be open at once.
  - ⌥⇧⌘5 drags an area and records it (ScreenCaptureKit, H.264 MP4). Press it again, or click the Stop pill, to finish; recording stops by itself after 5 minutes. The clip goes on the clipboard as a file, ready for Slack or Messages. Turn on _Recordings as GIF_ for a looping GIF (10 fps, at most 800 px wide). Clips live in `$TMPDIR/bitties-clips` and are deleted after a day.
  - ⌥⇧⌘C opens the macOS colour magnifier; clicking a pixel copies `#RRGGBB`.
  - ⌥⇧⌘F copies the fonts (ranked by amount of text, with weights and sizes) and colours (ranked by area) of the front tab in Safari, Chrome, Arc, Brave or Edge, as CSS variables. The tab shows them as swatches; click one to copy its hex. Needs the browser's _Allow JavaScript from Apple Events_ (Safari: Develop menu; Chromium browsers: View › Developer) and, the first time, permission under Privacy & Security › Automation.
  - ⌥⇧⌘M copies the front tab in the same browsers as Markdown: the selection if there is one, otherwise the page's main content. It starts with `# Title` and the address, keeps headings, paragraphs, links (made absolute), bold and italic, code, lists, quotes, simple tables and images, leaves out scripts, navigation, footers and hidden parts, and stops at 200 KB. It needs the same browser setting as ⌥⇧⌘F.

  Bitties swallows its own hotkeys so the front app never acts on them too. Allow Bitties under Privacy & Security › Accessibility and Screen Recording.

- **Dictation**: hold fn and talk; let go and the text is pasted where your cursor is and kept on the clipboard. Uses Apple's on-device speech model (SpeechAnalyzer, macOS 26+) mutes system audio while listening, and shows a live sound wave beside the cursor. Turn on _Tidy up what I say_ to have Apple Intelligence remove filler words, apply self-corrections ("no wait", "I mean") and turn spoken "new line", "comma" or "question mark" into the real thing; it adds a second or two, and Bitties pastes the raw text if the model is unavailable, takes over 6 seconds or changes the length suspiciously. **Hands-free**: double-tap fn to start without holding it (a little lock shows on the wave); tap fn once to finish and paste, or press Esc to cancel. You can type meanwhile, and it finishes by itself after 5 minutes. Set System Settings › Keyboard › "Press globe key to" to Do Nothing (setup's **Fix it** does this; it also stops macOS's own "Press 🌐 twice" dictation from starting), and allow Bitties under Microphone, Input Monitoring and Accessibility. macOS checks these permissions on whatever launched the app, so test dictation with `hutch run open` rather than `hutch run dev` from a terminal.
- **Utilities**: one-click switches for Keep awake (like Caffeine), Dark mode, Hide desktop icons, Show hidden files and Auto-hide Dock, plus Sleep display. Dark mode asks once for permission to control System Events.
  - _Keep awake_ lasts _Until I turn it off_, _30 minutes_, _1 hour_ or _2 hours_ (the row shows "Until 14:30" and the switch turns itself off), or _While agents work_: the Mac stays awake (the display may sleep) while a coding agent session Clean recognises, like Claude Code or Codex, has used the CPU in the last 5 minutes, checked every minute.
  - _Share-safe mode_, for screen sharing: hides desktop icons, auto-hides the Dock, keeps the display awake, locks Keys and closes clipboard history. Turning it off puts back only what it changed, and so does quitting; it isn't kept across launches. It can't turn on Do Not Disturb (macOS has no supported way for an app to), so turn on a Focus yourself.
  - _Clipboard_: _Clean copied links_ strips tracking parameters (`utm_*`, `fbclid`, `gclid` and friends, plus `si` on YouTube and Spotify and `s`/`t` on X) and unwraps Google and Facebook redirect links as you copy them; copies marked concealed or transient, like password managers', are never read. ⌥⇧⌘V pastes the clipboard as plain text, then puts its formatting back.
  - _Remember what I copy_ (off until you turn it on) keeps the last 50 copies, text up to 256 KB each and images up to 20 MB in all, in memory only: they're gone when Bitties quits or the switch goes off. ⌥⇧⌘H opens them by the cursor: type to search, ↑/↓ and Enter to paste into the app you were in, Esc to close; copying something again moves it to the top. Copies marked concealed, transient or auto-generated (password managers, Keys) and Bitties' own short-lived swaps for plain-text paste are never kept, and nor are copied files.

  Switches and the Keep awake length are saved in `prefs.json` in Bitties' app data folder.
- **Clean**: keeps a busy dev machine running smooth. _Running_ lists leftovers (dev and MCP servers whose terminal is gone, idle agent sessions, idle Docker containers, old Docker images and build cache, loaded Ollama models) with what each holds and why; safe leftovers are pre-ticked and nothing closes until you confirm. Apps are asked to quit first; force close is offered only after that fails, and asks again. _Protected_ shows what Bitties never suggests (the app in front, recently used, system, Bitties itself) and _What's working the fan_ shows the busiest processes over the last 30 minutes. _Disk_ (Deep clean) finds package caches, build folders of projects you haven't touched in 1, 3 or 6 months, Xcode and simulator leftovers, and downloaded models; rebuildable caches are deleted and everything else goes to the Trash. With Alerts on, macOS notifications warn about low memory, heat, a maxed-out CPU (each at most every 30 minutes) or a memory leak (once per process). Deep clean may ask for access to folders like Desktop and Documents. Settings and a log (`clean.log`) live in Bitties' app data folder.
- **Keys**: save API keys by name and search them as you type; copy, show, edit or delete one (delete asks first). Switch to **Clients** to save a client's keys too: client name, key name and key, listed under each client. Keys are stored in your macOS Keychain (your own under service `com.bitties.app.api-keys`, clients' under `com.bitties.app.client-keys`), never in a file. Copied keys are marked concealed, so clipboard managers (Bitties' history included) skip them. Shown keys are hidden again when you leave the tab. After a rebuild, macOS may ask once to let Bitties read a key.

## Windows

The same tabs and tools, with Ctrl in place of ⌘ and Alt in place of ⌥:

| Tool                         | macOS     | Windows                                                                                          |
| ---------------------------- | --------- | ------------------------------------------------------------------------------------------------ |
| Drag an area / pick a window | ⇧⌘4 / ⇧⌘5 | Ctrl+Shift+4 / Ctrl+Shift+5 (Space switches between them)                                        |
| Text or a QR link            | ⇧⌘2       | Ctrl+Shift+2 (text read with Windows' own OCR)                                                   |
| Image and path for agents    | ⌥⇧⌘4      | Ctrl+Alt+Shift+4                                                                                 |
| Record an area               | ⌥⇧⌘5      | Ctrl+Alt+Shift+5 (Windows Graphics Capture; Windows 10 may show a yellow border while recording) |
| A colour                     | ⌥⇧⌘C      | Ctrl+Alt+Shift+C (Bitties' own loupe)                                                            |
| Paste as plain text          | ⌥⇧⌘V      | Ctrl+Alt+Shift+V                                                                                 |
| Pin on top                   | ⌥⇧⌘P      | Ctrl+Alt+Shift+P                                                                                 |
| Clipboard history            | ⌥⇧⌘H      | Ctrl+Alt+Shift+H (images are listed by size, without a thumbnail)                                |
| Dictation                    | hold fn   | hold Ctrl+Win                                                                                    |
| Hands-free dictation         | fn twice  | Ctrl+Win twice                                                                                   |

- **Dictation** runs NVIDIA's Parakeet TDT 0.6B v3 (int8 ONNX, from [istupakov/parakeet-tdt-0.6b-v3-onnx](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx)) on the CPU, so nothing leaves the PC. The first time you hold Ctrl+Win, Bitties downloads the model (about 670 MB, once) from a pinned commit and checks every file's SHA-256; an interrupted download resumes where it stopped. It lives in `models/` in Bitties' app data folder. _Tidy up what I say_ uses built-in rules instead of Apple Intelligence: it drops "um" and "uh" and turns spoken "comma", "full stop" or "period", "question mark", "new line" and "new paragraph" into the real thing. Allow the microphone in Settings › Privacy & security › Microphone and turn on _Let desktop apps access your microphone_.
- **Closing the window** leaves Bitties running in the notification area by the clock, so its hotkeys keep working. To quit, use _Quit Bitties_ on its Bitties icon, which also has _Open Bitties_.
- **Pasting** (dictation and plain-text paste) can't reach apps running as administrator; the text stays on your clipboard to paste yourself.
- **Utilities**: Show hidden files changes File Explorer's setting, and _Auto-hide Dock_ becomes _Auto-hide taskbar_.
- **Keys** are stored in Windows Credential Manager (generic credentials named `com.bitties.app.api-keys/<name>` and `com.bitties.app.client-keys/<client>…`), at most 2,560 bytes each. Copied keys are kept out of Windows' clipboard history.
- **Clean**: apps are closed through their windows, and Deep clean sends files to the Recycle Bin.
- The page style kit (⌥⇧⌘F) and copying a page as Markdown (⌥⇧⌘M) are macOS-only; they read browser tabs through Apple Events.
- **Keep awake** _While agents work_ keeps the PC awake without holding the display on; share-safe mode auto-hides the taskbar and suggests Do not disturb.
- Bitties isn't code-signed yet, so the first launch shows a SmartScreen warning: choose _More info_ › _Run anyway_.

## Development

```bash
hutch run install
hutch electrobun sync
hutch run dev
```

- Check: `hutch run check`
- Test: `cargo test --locked`
- Build: `hutch run build`
- Type-check the Windows build from a Mac: `rustup target add x86_64-pc-windows-msvc`, then `cargo clippy --target x86_64-pc-windows-msvc --all-targets --locked -- -D warnings`. CI builds and tests on Windows too.

## Structure

```
src/
├── main.rs         # Rust main process: window, global shortcut, UI bridge
├── dictation.rs    # Runs the dictation helper (Swift on macOS, src/win on Windows), relays its events
├── dictation/      # Swift helper, built by build.rs from every .swift file here
│   ├── main.swift      # fn-key dictation, event taps, overlays, sounds, command loop
│   ├── capture.swift   # Text and QR reading (Vision), agent shots and Point & Tell, colour picker
│   ├── recorder.swift  # Area selection, ScreenCaptureKit recording, GIF writer
│   ├── clipboard.swift # Link watcher, paste as plain text
│   ├── history.swift   # Clipboard history and its ⌥⇧⌘H panel
│   ├── pin.swift       # Pinned images on top
│   └── tidy.swift      # Dictation tidy-up with Apple's on-device model
├── win/            # Windows: the Swift helper's commands and events, in process
│   ├── mod.rs          # Command parser, event emitter, helper thread and timers
│   ├── keyboard.rs     # Ctrl+Win hold-to-talk, hotkeys, keycaps (low-level hook)
│   ├── dictate.rs      # Listen, transcribe with Parakeet, tidy, paste
│   ├── audio.rs        # Microphone (WASAPI), muting, chirps
│   ├── model.rs        # Pinned speech model download (manifest.rs: files and hashes)
│   ├── select.rs       # Area and window pickers over a frozen screen
│   ├── capture.rs      # Screenshots, OCR and QR, agent shots
│   ├── recorder.rs     # Area recording to MP4 or GIF
│   ├── colour.rs       # Colour loupe
│   ├── clipboard.rs    # Clipboard formats, link watcher, paste as plain text
│   ├── history.rs      # Clipboard history and its popup
│   ├── pin.rs          # Pinned images on top
│   └── overlay.rs      # Pills by the cursor and the scoop (draw.rs paints them)
├── tidy_rules.rs   # Windows "Tidy up": filler words and spoken punctuation
├── screenshot.rs   # Area/window/text/agent capture (macOS screencapture, Windows src/win)
├── links.rs        # Clean copied links: tracking parameters and redirects
├── webstyle.rs     # Page style kit: front browser tab's fonts and colours
├── pagemd.rs       # Front browser tab (or selection) as Markdown
├── handsfree.rs    # Double-tap timing for hands-free dictation
├── prefs.rs        # Capture and clipboard switches (prefs.json)
├── utilities.rs    # Utilities tab: system toggles, timed and agent-aware keep awake, share-safe mode
├── keys.rs         # Keys tab: API keys in the macOS Keychain or Windows Credential Manager
├── clean/          # Clean tab engine, ported from Butters (see Credits)
│   ├── app.rs      # State, operations the page calls, background watch, alerts
│   ├── engine/     # Groups processes and decides suggest / protect / leave alone
│   ├── actions.rs  # Closing, re-checked right before acting
│   ├── deepclean.rs  # Deep clean: find, measure and remove disk leftovers
│   └── …           # services (Docker, Ollama), sampler, trends, alerts, platform
└── mainview/       # Tabbed webview UI (HTML/CSS/TS); clean.ts and keys.ts drive the Clean and Keys tabs, platform.ts the per-OS text
```

## Credits

The Clean tab's engine is ported from [Butters](https://github.com/KenKaiii/butters) (MIT, © 2026 KenKai) at commit 271f33c, with its safety rules and tests unchanged, including its Windows platform code. Windows dictation uses [transcribe-rs](https://github.com/cjpais/transcribe-rs) and the Parakeet ONNX export by [istupakov](https://github.com/istupakov/onnx-asr) of NVIDIA's Parakeet TDT 0.6B v3 (CC-BY-4.0).
