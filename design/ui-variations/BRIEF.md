# Bitties UI variations: shared brief

Bitties is a small macOS toolbox (Electrobun webview, WebKit). Five tools, one per tab:
Screenshot, Dictation, Utilities, Clean, Keys. Each mockup is ONE self-contained HTML file
(inline <style> and <script>, no libraries, Google Fonts <link> allowed) that renders a fake
macOS window centred on a plain backdrop and is fully clickable.

The owner's complaints about the current UI: too much text, things squished to fit, titlebar a
different colour from the body, focus borders showing on load, layout jumping.

## Hard rules (every variation)

- Window: 440 x 600 CSS px, radius 12px, one soft shadow. Backdrop outside it is a plain neutral
  that is clearly not the window colour. Fake traffic lights (12px dots, 8px gap) at left 20px,
  top 20px. The titlebar is NOT a separate bar: the window is one background colour top to bottom.
  The top 52px row is a drag region (`class="electrobun-webkit-app-region-drag"`), interactive
  things inside it get `electrobun-webkit-app-region-no-drag`.
- 2 or 3 colours total (background, ink, one accent). Muted text is ink at a lower lightness,
  not a new hue. Neutrals tinted toward the background hue; no #000 / #fff. Define them as CSS
  custom properties at :root and use only those. Every filled surface sets its text colour in the
  same rule. WCAG AA contrast (4.5:1 text, 3:1 controls/icons/focus).
- No clutter. Max ONE short sentence of explanation per screen, and only where it is needed.
  Help/permission text only appears when something is actually wrong (see "Setup needed").
  Never show a control whose prerequisite is off.
- Nothing squished: generous spacing on a 4/8px scale (8, 12, 16, 24, 32). If something does not
  fit, cut it or tuck it away; never shrink type below 12px or padding below the scale.
- Reserve space for anything that changes: the status line has a fixed min-height and fades text
  in/out (opacity only); numbers use `font-variant-numeric: tabular-nums`; button labels that
  change get a min-width so the button does not resize; lists, progress and transcript areas have
  reserved heights; toggled content fades or slides with transform, never pushes layout.
- Focus: use `:focus-visible` only (2px ring in the accent or ink, offset 2px). Nothing is
  autofocused on load. No `:focus-within` container borders. Clicking with the mouse must leave no
  ring or border behind.
- Motion: light. Only `transform` and `opacity`. Durations 120 to 240ms, easing
  `cubic-bezier(0.2, 0, 0, 1)`. Idle animation (blinking etc.) only on the ACTIVE tool's character,
  long gaps (blink every ~4 to 6s). Full `@media (prefers-reduced-motion: reduce)` path that turns
  idle animation off and makes transitions instant. No `transition: all`.
- No emoji. Characters are inline SVG drawn by you. Any utility icons (copy, chevron, plus, more)
  use Lucide-style paths, 1.75 stroke, one family.
- No em dashes in UI copy. Sentence case. No uppercase micro-labels/eyebrows.
- Controls: buttons/inputs/tabs set `line-height: 1.25` explicitly; targets at least 32px tall
  (24px absolute minimum); inputs font-size 16px is not required (desktop), 14px min.
- Semantics: tabs are `role="tablist"`/`role="tab"`/`role="tabpanel"` with aria-selected and
  Left/Right arrow-key support; switches are `<input type="checkbox" role="switch">` inside a
  `<label>`; status lines are `role="status" aria-live="polite"`; hidden panels use `hidden`.

## The bitties (the characters)

"Bitties" = little guys, one per tool. Each one's silhouette comes from its tool, with simple dot
eyes. Give each a name (keep them short, used sparingly, e.g. only on hover/tab label or the
greeting line, never cluttering):
- Screenshot: a little crop-corner / viewfinder body. Reacts: squints and "flashes" on capture.
- Dictation: a mic-capsule body. Reacts: mouth opens and a sound wave plays while listening.
- Utilities: a switch/toggle-pill body. Reacts: its knob slides when any switch flips.
- Clean: a dustpan/broom or bubble body. Reacts: a short sweep wiggle while cleaning.
- Keys: a key-shaped body. Reacts: a small turn/jiggle when a key is copied.
The characters ARE the tab icons, so no separate icon set for tabs. Draw them in the variation's
own style (see your direction). Keep each SVG small (a few shapes).

## Content per tool (this is ALL the content; less is fine)

Screenshot
- Bitty + title "Screenshot". Keycaps ⇧ ⌘ 4 shown once, large and clear.
- One primary button "Take screenshot". Under it one muted line: "Drag an area, or press Space for a window."
- Demo: click the button -> 1.2s later status "Copied. Paste anywhere with ⌘V." and the bitty reacts.

Dictation
- Bitty + title "Dictation". Instruction: "Hold fn and talk." with an fn keycap.
- States in one reserved area (same height in every state): Ready / Listening (live 5 to 7 bar
  wave, transform scaleY only) / Turning speech into text… / Last dictation (the text, plus a
  "Copy" text button). Demo: press-and-hold the fn keycap (pointerdown/up, also Space/Enter
  keydown/up on it) to simulate. Sample transcript: "Move the standup to Thursday and send the
  notes to the team."

Utilities
- Five switches: Keep awake, Dark mode, Hide desktop icons, Show hidden files, Auto-hide Dock.
  Label only, optional 1 short muted line (max ~5 words) ONLY if the label is ambiguous
  (Show hidden files: "Restarts Finder").
- One action row: Sleep display, with a secondary button "Sleep now".
- Initial: Keep awake on, others off.

Clean (the busy one; be most careful here)
- Bitty + title "Clean" + health: one word, only coloured/shown prominently if strained.
- Two slim meters: Memory "11.2 of 16 GB", CPU "23%". Tabular nums, fixed widths.
- Segmented control: Running | Disk.
- Running: list of leftovers, each row = checkbox, title, one short muted reason, size on the right.
  Sample (pre-ticked first three):
  - "vite dev server" / "Port 5173, its terminal is closed" / 412 MB
  - "Claude Code session" / "Idle for 3 hours" / 286 MB
  - "postgres-dev container" / "Docker, idle for 2 days" / 1.1 GB
  - "llama3.2 model" / "Ollama, not used today" / 2.0 GB  (not ticked)
- Footer pinned at bottom: one primary button whose label tracks the ticks with a fixed min-width:
  "Close 3 · 1.8 GB" / "Nothing ticked" (disabled). Clicking -> confirm step ("Close 3? Confirm")
  with a quiet "Cancel" -> then rows fade out and status "Closed 3. Freed 1.8 GB.".
- A single "More" (overflow) button opens a small popover/sheet with: Protected (count),
  What's working the fan, Alerts switch, Deep clean age select (1, 3, 6 months). These are not on
  the main screen.
- Disk view: before scan, one sentence "Caches and old build folders." + "Scan disk" button.
  Click -> progress bar in a reserved slot (~2s, transform scaleX) -> 3 results:
  "npm cache" 3.4 GB (ticked), "Xcode DerivedData" 6.1 GB (ticked), "old-portfolio/node_modules"
  "Not opened in 4 months" 820 MB (not ticked). Footer button becomes "Clean 2 · 9.5 GB".

Keys
- Bitty + title "Keys" + an "Add key" button (icon + label) in the header.
- Search field "Search keys".
- List rows: name (mono font ok here, it is real technical content) and masked value "••••••••3f9a",
  and a Copy icon button (aria-label "Copy OPENAI_API_KEY"). Clicking/Enter on a row expands it
  in place to reveal Show / Edit / Delete (Delete asks "Delete? Yes / No" inline). Only one row
  expanded at a time. Sample names: OPENAI_API_KEY, ANTHROPIC_API_KEY, STRIPE_TEST_KEY,
  GITHUB_TOKEN.
- Add key: an inline form (Name, Key with Show toggle, Cancel / Save) that appears in place of the
  search+list with a fade; the list is not visible at the same time.
- Search with no match: "No keys match "xyz"."

## Setup needed (UX: don't show X when Y isn't on)

Outside the window, below it, a small subdued demo strip (it is NOT part of the app):
"Variation N: <name>" · "Sample data" · a toggle "Permissions missing". When on, Screenshot and
Dictation panels hide their main controls and show only: the bitty looking sad/asleep, one line
("Bitties needs Screen Recording access." / "Bitties needs Microphone access."), and one primary
button "Open System Settings". Same panel size, no layout jump in the tab bar.

## Deliverable

Write only your own file. Then run, from the project root:
  python3 /Users/kenkai/.gg/skills/evidence-led-ui/scripts/uniformity.py <your file> --quiet
  python3 /Users/kenkai/.gg/skills/evidence-led-ui/scripts/contrast.py --scan <your file>
(if a script cannot parse inline HTML, copy the <style> block to /tmp/<name>.css and scan that)
and check your colour pairs by hand with `contrast.py "<fg>" "<bg>"`. Fix failures.
Report back: the file path, the 3 colours (values), fonts, the script summary lines, and anything
you could not do.
