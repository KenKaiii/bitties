# Bitties

An all-in-one toolbox targeting macOS 26+ and Windows 10/11. This describes intended behavior, not a verified release. See [release checks](RELEASE-CHECK.md). The window has four tabs: **Home** (quick switches, plus Copy and paste, Sound levels and Saved keys one click down), **Capture**, **Talk** and **Clean up**. The tools below are described with their macOS hotkeys; [Windows](#windows) lists what differs there.

## What runs in the background

While Bitties is running, it listens for shortcuts and tracks clipboard changes. Depending on the switches, it can read or replace copied content. Clean samples the front app, processes, resource use and Docker/Ollama activity. Docker cleanup is limited to local sockets and checks the scanned context and engine again before acting. Remote Docker contexts are skipped. Old files scans folders on request. Quit Bitties to stop background work; closing a window is not the same as quitting.

Screens, audio, browser content and clipboard items may contain other people's data. Get permission before capturing or sharing them. Pasting sends content to the destination app. OS clipboard history, device sync and other apps may retain copies, even after you quit or turn off Bitties history. Share-safe doesn't clear the system clipboard. Apple may fetch speech assets; Windows downloads model files from Hugging Face. Download providers can see network details such as your IP address.

Settings, ignored items (which can identify projects), activity data and rotating Clean logs persist locally. Older logs may include names and paths. Review logs before sharing. Temporary files can outlive a crash. There is no Bitties cloud restore: keep an independent copy of important files and keys before deleting them. See the [engineering review](COMPLIANCE.md) and [credits](THIRD-PARTY.txt).

## First run

A short setup opens in the window the first time (and once for existing installs). Permissions and download times vary:

1. **Hi**: meet the seven Bitties.
2. **Allow** (macOS): Accessibility, Input Monitoring, Screen Recording and Microphone. Each row turns green once it's allowed. Microphone shows macOS's own prompt; the others open the right pane of System Settings with a panel underneath to drag Bitties into the list. If you grant Screen Recording after launch, use **Reopen**. The row checks the OS permission, not whether a real capture succeeds.
3. **Shortcuts** (macOS): **Fix it** turns off the macOS ⇧⌘4/⇧⌘5 screenshot shortcuts and sets "Press globe key to" to Do Nothing. If macOS doesn't take the change, the row links to Keyboard settings instead. It also shows whether Apple's speech model is ready.
4. **Try it**: a real dictation and a real ⇧⌘4 tick their rows.

On Windows the middle steps are one: **Set up dictation**, with the microphone setting and the speech model download (670 MB, with progress; you can carry on while it runs). Progress is saved in `setup.json` in Bitties' app data folder, and you can go back or skip the optional steps. Some tools can prompt for additional access when used. If a setting fails to save, it may need to be set again.

## Tools

Closing the window doesn't quit Bitties: it stays in the Dock with its hotkeys and dictation working. Click the Dock icon to bring the window back, and press ⌘Q to quit.

**Launcher**: ⌥Space opens a small palette by the cursor with every action: the capture tools, the browser and clipboard tools, Keep awake, Dark mode and Share-safe mode (each showing On or Off), and Open Bitties. Each row has a letter; type it alone and that row runs after about a third of a second, or keep typing to search. ↑/↓ and Enter pick a row, Esc closes, and ⌥Space again closes it too. The last three you ran come first. Every hotkey below still works; the launcher is one more way in. Bitties takes ⌥Space for itself, so it no longer reaches other launchers that use it, or types a non-breaking space. macOS only for now.

- **Capture**: one hotkey per job, each result straight on the clipboard. The tab has a card for each of the main four that runs it, and the rest under _More_.
  - ⇧⌘4 (or _Take screenshot_) drags an area; ⇧⌘5 picks a window. For these to reach Bitties, turn off the macOS ⇧⌘4 and ⇧⌘5 shortcuts (System Settings › Keyboard › Keyboard Shortcuts › Screenshots).
  - Every picker is drawn by hand: a pencil and a pen-sketched edge with its size for areas, a doodled camera and a sketched outline round the window under the pointer. Space switches between area and window (not mid-drag, and not when recording); Esc or a right-click cancels. The pickers need Screen Recording; until it's allowed, screenshots fall back to macOS's own picker.
  - ⇧⌘2 drags an area and copies its text, read on-device with Apple's Vision. If the area holds a QR code, its link is copied instead. Turn off ⇧⌘2 in any app that already uses it.
  - ⌥⇧⌘4 drags an area for AI agents: one clipboard item holds both the image and its file path (`$TMPDIR/bitties-shots/shot-<uuid>.png`), so it pastes into Claude Code or Codex in a terminal. On a later agent shot, Bitties attempts to remove marked shots older than 24 hours. Copy anything you want to keep elsewhere.
  - **Point & Tell**: right after an agent shot, hold fn and say what's wrong. While the shot is under 30 seconds old, still on the clipboard and the same app is in front, your words aren't pasted; they join the shot instead (`<path> <your words>` next to the image), and the pill says _Shot + note copied_. One ⌘V in the terminal gives Claude Code or Codex both. Otherwise (say, the shot was already pasted into a terminal) dictation pastes as usual.
  - ⌥⇧⌘P pins the image on the clipboard (a screenshot, an agent shot, any copied picture) on top of every window, by the cursor. Drag to move it, scroll or pinch to zoom, ⌘C copies it again, and Esc or a double-click closes it. Several pins can be open at once.
  - ⌥⇧⌘5 drags an area and records it (ScreenCaptureKit, H.264 MP4). Press it again, or click the Stop pill, to finish; recording stops by itself after 5 minutes. The clip goes on the clipboard as a file, ready for Slack or Messages. Turn on _Recordings as GIF_ for a looping GIF (10 fps, at most 800 px wide). Clips live in `$TMPDIR/bitties-clips` and are temporary. Starting another recording attempts to remove marked clips older than 24 hours. Neither shots nor clips have a deletion timer. Older, changed or unmarked files and failed writes may remain. Your OS may also clear temporary storage sooner.
  - ⌥⇧⌘C freezes the screen and opens Bitties' own loupe beside an eyedropper: 15 × 15 magnified pixels, the middle one marked in tomato, its hex on a tag. Clicking copies `#RRGGBB`; Esc or a right-click gives up. Without Screen Recording it opens the macOS colour magnifier instead.
  - ⌥⇧⌘F copies the fonts (ranked by amount of text, with weights and sizes) and colours (ranked by area) of the front tab in Safari, Chrome, Arc, Brave or Edge, as CSS variables. The tab shows them as swatches; click one to copy its hex. Needs the browser's _Allow JavaScript from Apple Events_ (Safari: Develop menu; Chromium browsers: View › Developer) and, the first time, permission under Privacy & Security › Automation.
  - ⌥⇧⌘M copies the front tab in the same browsers as Markdown: the selection if there is one, otherwise the page's main content. It starts with `# Title` and the address, keeps headings, paragraphs, links (made absolute), bold and italic, code, lists, quotes, simple tables and images, leaves out scripts, navigation, footers and hidden parts, and stops at 200 KB. It needs the same browser setting as ⌥⇧⌘F.

  Bitties swallows its own hotkeys when it can; OS conflicts may still prevent a shortcut from working. Allow Bitties under Privacy & Security › Accessibility and Screen Recording.

- **Talk** (dictation): hold fn and talk; let go and the text is pasted where your cursor is and kept on the clipboard. Uses Apple's on-device speech model (SpeechAnalyzer, macOS 26+) mutes system audio while listening, and shows a live sound wave beside the cursor. Turn on _Tidy up what I say_ to have Apple Intelligence remove filler words, apply self-corrections ("no wait", "I mean") and turn spoken "new line", "comma" or "question mark" into the real thing; it adds a second or two, and Bitties pastes the raw text if the model is unavailable, takes over 6 seconds or changes the length suspiciously. **Hands-free**: double-tap fn to start without holding it (a little lock shows on the wave); tap fn once to finish and paste, or press Esc to cancel. You can type meanwhile, and it finishes by itself after 5 minutes. Set System Settings › Keyboard › "Press globe key to" to Do Nothing (setup's **Fix it** does this; it also stops macOS's own "Press 🌐 twice" dictation from starting), and allow Bitties under Microphone, Input Monitoring and Accessibility. macOS checks these permissions on whatever launched the app, so test dictation with `hutch run open` rather than `hutch run dev` from a terminal.
- **Switches** (Home): Keep awake (like Caffeine), Dark mode, Share-safe mode and Hide desktop icons as tiles on Home; Show hidden files, Auto-hide Dock, Sleep display and the Keep awake length under _All switches_. Dark mode asks once for permission to control System Events.
  - _Keep awake_ lasts _Until I turn it off_, _30 minutes_, _1 hour_ or _2 hours_ (the tile shows "Until 14:30" and turns itself off), or _While agents work_: the Mac stays awake (the display may sleep) while a coding agent session Clean recognises, like Claude Code or Codex, has used the CPU in the last 5 minutes, checked every minute.
  - _Share-safe mode_, for screen sharing: hides desktop icons, auto-hides the Dock, keeps the display awake, locks Keys and closes the history panel; it does not erase copies or prevent a later unlock. Turning it off puts back only what it changed, and so does quitting; it isn't kept across launches. It can't turn on Do Not Disturb (macOS has no supported way for an app to), so turn on a Focus yourself.
  - _Windows_: with _Snap windows with keys_ on, ⌃⌥←/→ puts the front window on the left or right half of its screen, ⌃⌥↑/↓ the top or bottom half, ⌃⌥↩ fills the screen, ⌃⌥C centres it and ⌃⌥⌫ puts it back where it was before the first snap. It stays clear of the Dock and menu bar and uses the Accessibility permission Bitties already has. While it's off these keys go to the front app, so Rectangle or Magnet keep working.

  Switches and the Keep awake length are saved in `prefs.json` in Bitties' app data folder.
- **Copy and paste** (Home):
  - _Clean copied links_ strips tracking parameters (`utm_*`, `fbclid`, `gclid` and friends, plus `si` on YouTube and Spotify and `s`/`t` on X) and unwraps Google and Facebook redirect links as you copy them; copies marked concealed or transient, like password managers', are never read. ⌥⇧⌘V pastes the clipboard as plain text, then puts its formatting back. Protected copies are left untouched; use regular paste for them.
  - _Remember what I copy_ (off until you turn it on) keeps the last 50 copies, text up to 256 KB each and images up to 20 MB in all, in memory only: they're gone when Bitties quits or the switch goes off. ⌥⇧⌘H opens them by the cursor: type to search, ↑/↓ and Enter to paste into the app you were in, Esc to close; copying something again moves it to the top. Copies marked concealed, transient or auto-generated (password managers, Keys) and Bitties' own short-lived swaps for plain-text paste are excluded from Bitties history, as are copied files. Unmarked secrets may still appear.
  - _Shrink copied images_ (off until you turn it on) makes a copied picture smaller as you copy it: at most 1920 px on its long side, as JPEG (quality 0.85) when it has no transparency and as PNG when it does. A PNG of the result always goes along for apps that only paste PNG (browsers, terminals), and the smaller of the two leads. The copy is only replaced when it comes out at least a fifth smaller, and only lone images are touched: never a concealed copy, a file, or an image copied with other formats (a picture from a web page with its link). Agent shots (⌥⇧⌘4) stay PNG and are scaled down to 1920 px before they're copied.
  - _Files_: **Convert a file…** opens a file picker, then offers what the file can become. Images: PNG, JPEG, HEIC, TIFF, GIF or a _Smaller copy_ in the same format (1920 px, lighter compression). Videos (MOV, MP4, M4V): MP4 (H.264), MP4 (HEVC, smaller) or MOV. Sound (MP3, WAV, AIFF, FLAC and others): M4A (AAC). The copy goes next to the original as `name.ext` (or `name 2.ext` and so on, never over an existing file) and is shown in Finder; the original is kept.

  Its switches are saved in `prefs.json` too.
- **Sound levels** (Home): a slider for each app playing sound, refreshed every 2 seconds while the page is open. Below 100%, Bitties taps that app's sound (a Core Audio process tap, macOS 14.2+), which mutes the original, and plays it at the chosen level on your current output, following you to headphones. The first time, macOS asks to allow Bitties under _Screen & System Audio Recording_ (System Audio Recording Only). Levels last until Bitties quits; quitting, or a crash, ends the taps, so an app is never left silent.
- **Clean up**: keeps a busy dev machine running smooth. Home shows a card when there's at least 500 MB to free. _Running now_ lists leftovers, grouped by kind, (dev and MCP servers whose terminal is gone, idle agent sessions, idle Docker containers, old Docker images and build cache, loaded Ollama models) with what each holds and why; some suggestions are pre-ticked. Docker containers require manual selection and a fresh activity check. Auto-removing containers are excluded. Review selections before confirming; unsaved work can be lost. Apps are asked to quit first; force close is offered only after that fails, and asks again. _Protected_ shows what Bitties never suggests (the app in front, recently used, system, Bitties itself) and _What's working the fan_ shows the busiest processes over the last 30 minutes. _Old files_ (Deep clean) finds package caches, build folders of projects you haven't touched in 1, 3 or 6 months, Xcode and simulator leftovers, and downloaded models; some caches are permanently deleted and other items go to the Trash. Shutdown simulators must be selected individually. Confirming simulator deletion permanently removes all simulator data, including installed apps and their files. There is no undo. With Alerts on, macOS notifications warn about low memory, heat, a maxed-out CPU (each at most every 30 minutes) or a memory leak (once per process). Deep clean may ask for access to folders like Desktop and Documents. Settings and a log (`clean.log`) live in Bitties' app data folder.
- **Saved keys** (Home): save API keys by name and search them as you type; copy, show, edit or delete one (delete asks first). Switch to **Clients** to save a client's keys too: client name, key name and key, listed under each client. Keys are stored in your macOS Keychain (your own under service `com.bitties.app.api-keys`, clients' under `com.bitties.app.client-keys`). Bitties requests local-only copying and marks keys concealed. Other clipboard readers may still access them. Unlock uses device authentication, with a one-hour idle limit. Shown keys are hidden again when you leave the page. After a rebuild, macOS may ask once to let Bitties read a key.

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
| Launcher                     | ⌥Space    | not yet (macOS only)                                                                             |
| Dictation                    | hold fn   | hold Ctrl+Win                                                                                    |
| Hands-free dictation         | fn twice  | Ctrl+Win twice                                                                                   |

- **Dictation** runs NVIDIA's Parakeet TDT 0.6B v3 (int8 ONNX, from [istupakov/parakeet-tdt-0.6b-v3-onnx](https://huggingface.co/istupakov/parakeet-tdt-0.6b-v3-onnx)) locally on the CPU. The model download uses the network, and clipboard sync may share the transcript. The first time you hold Ctrl+Win, Bitties downloads the model (about 670 MB, once) from a pinned commit and checks every file's SHA-256; an interrupted download resumes where it stopped. It lives in `models/` in Bitties' app data folder. _Tidy up what I say_ uses built-in rules instead of Apple Intelligence: it drops "um" and "uh" and turns spoken "comma", "full stop" or "period", "question mark", "new line" and "new paragraph" into the real thing. Allow the microphone in Settings › Privacy & security › Microphone and turn on _Let desktop apps access your microphone_.
- **Closing the window** leaves Bitties running in the notification area by the clock, so its hotkeys keep working. To quit, use _Quit Bitties_ on its Bitties icon, which also has _Open Bitties_.
- **Pasting** (dictation and plain-text paste) can't reach apps running as administrator; the text stays on your clipboard to paste yourself.
- **Switches, Clipboard and Sound**: Show hidden files changes File Explorer's setting, and _Auto-hide Dock_ becomes _Auto-hide taskbar_. _Shrink copied images_ writes the smaller picture as a bitmap plus PNG (and JPEG when that's smaller), so every app can paste it. _Convert a file_ handles images only (PNG, JPEG, BMP, TIFF or GIF, through Windows' own imaging); video and sound would need ffmpeg. Window snapping is left to Windows' own Snap (Win+arrows). The volume mixer sets each app's level in Windows' own mixer, and puts the ones Bitties turned down back to 100% when it quits.
- **Keys** are stored in Windows Credential Manager (generic credentials named `com.bitties.app.api-keys/<name>` and `com.bitties.app.client-keys/<client>…`), at most 2,560 bytes each. Bitties requests exclusion from Windows clipboard history and sync. These flags do not prevent other programs from reading the clipboard.
- **Clean**: apps are closed through their windows, and Deep clean distinguishes permanent deletion from moving items to the Recycle Bin.
- The page style kit (⌥⇧⌘F) and copying a page as Markdown (⌥⇧⌘M) are macOS-only; they read browser tabs through Apple Events.
- **Keep awake** _While agents work_ keeps the PC awake without holding the display on; share-safe mode auto-hides the taskbar and suggests Do not disturb.
- Do not bypass SmartScreen. Verify the publisher and signature before running a downloaded build.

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
│   ├── capture.swift   # Text and QR reading (Vision), agent shots and Point & Tell, copying a colour
│   ├── picker.swift    # The drawn area and window picker for screenshots and Record
│   ├── loupe.swift     # The colour loupe over frozen screens (ScreenCaptureKit)
│   ├── recorder.swift  # ScreenCaptureKit recording, GIF writer
│   ├── sketch.swift    # Drawn cursors (pencil, camera, eyedropper, hands), pen-sketched lines and tags
│   ├── clipboard.swift # Copy watcher (links and images), paste as plain text
│   ├── shrink.swift    # Shrinks copied images and agent shots (ImageIO)
│   ├── convert.swift   # Convert a file: images (ImageIO), video and sound (AVFoundation)
│   ├── snap.swift      # Window snapping through Accessibility
│   ├── mixer.swift     # Per-app volume through Core Audio process taps
│   ├── history.swift   # Clipboard history and its ⌥⇧⌘H panel
│   ├── launcher.swift  # The ⌥Space launcher palette
│   ├── pin.swift       # Pinned images on top
│   └── tidy.swift      # Dictation tidy-up with Apple's on-device model
├── win/            # Windows: the Swift helper's commands and events, in process
│   ├── mod.rs          # Command parser, event emitter, helper thread and timers
│   ├── keyboard.rs     # Ctrl+Win hold-to-talk, hotkeys, keycaps (low-level hook)
│   ├── dictate.rs      # Listen, transcribe with Parakeet, tidy, paste
│   ├── audio.rs        # Microphone (WASAPI), muting, chirps
│   ├── model.rs        # Pinned speech model download (manifest.rs: files and hashes)
│   ├── select.rs       # Area and window pickers over a frozen screen, drawn cursors
│   ├── sketch.rs       # Pen-sketched lines, tags and cursor drawings (tests run on the Mac too)
│   ├── capture.rs      # Screenshots, OCR and QR, agent shots
│   ├── recorder.rs     # Area recording to MP4 or GIF
│   ├── colour.rs       # Colour loupe
│   ├── clipboard.rs    # Clipboard formats, link and image watcher, paste as plain text
│   ├── shrink.rs       # Shrinking copied images and converting files (Windows.Graphics.Imaging)
│   ├── mixer.rs        # Per-app volume on the speakers' audio sessions
│   ├── history.rs      # Clipboard history and its popup
│   ├── pin.rs          # Pinned images on top
│   └── overlay.rs      # Pills by the cursor and the scoop (draw.rs paints them)
├── tidy_rules.rs   # Windows "Tidy up": filler words and spoken punctuation
├── screenshot.rs   # Area/window/text/agent capture (macOS: the helper's picker, then screencapture; Windows src/win)
├── links.rs        # Clean copied links: tracking parameters and redirects
├── shrink.rs       # Shrink copied images: new size and format, helper messages, image headers
├── convert.rs      # Convert a file: formats per file type and platform, the free output path
├── mixer.rs        # Volume mixer: app lists from the helpers, levels, commands
├── webstyle.rs     # Page style kit: front browser tab's fonts and colours
├── pagemd.rs       # Front browser tab (or selection) as Markdown
├── handsfree.rs    # Double-tap timing for hands-free dictation
├── prefs.rs        # Capture, clipboard and window switches (prefs.json)
├── utilities.rs    # Home switches: system toggles, timed and agent-aware keep awake, share-safe mode
├── keys.rs         # Saved keys: API keys in the macOS Keychain or Windows Credential Manager
├── clean/          # Clean up engine, ported from Butters (see Credits)
│   ├── app.rs      # State, operations the page calls, background watch, alerts
│   ├── engine/     # Groups processes and decides suggest / protect / leave alone
│   ├── actions.rs  # Closing, re-checked right before acting
│   ├── deepclean.rs  # Deep clean: find, measure and remove disk leftovers
│   └── …           # services (Docker, Ollama), sampler, trends, alerts, platform
└── mainview/       # Tabbed webview UI (HTML/CSS/TS); clean.ts and keys.ts drive Clean up and Saved keys, platform.ts the per-OS text
```

## Credits

The Clean tab's engine is ported from [Butters](https://github.com/KenKaiii/butters) (MIT, © 2026 KenKai) at commit 271f33c, with additional checks for file identity, simulator activity and permanent deletion. Windows dictation uses [transcribe-rs](https://github.com/cjpais/transcribe-rs) and the Parakeet ONNX export by [istupakov](https://github.com/istupakov/onnx-asr) of NVIDIA's Parakeet TDT 0.6B v3 (CC-BY-4.0).
