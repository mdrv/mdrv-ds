# 70 · GUI (`mdrv-ds-gui`)

Tray-resident dashboard for the daemon, built with the **nsh** Rust UI
framework (fork `mdrv/nsh`, branch `mdrv-oq/tray-api` — carries the
colored-SVG tray fixes). Standalone exe, **Rust-only** (no QuickJS/TSX),
per the mdrv-oq precedent.

## Decisions (grilled, 2026-11)

- v1 scope: **status + knobs** (live subset) → phase 2: launch-matrix
  wizard → deferred: calibration wizard, live forward tuning.
- GUI = separate process; daemon stays headless and owns all audio/COM
  authority. All existing CLI verbs unchanged.
- Lifecycle: tray icon + window; **shown on launch**, close = hide, quit
  via tray; **no GUI autostart by default** (daemon autostart stays the
  scheduled task's job) — `mdrv-ds.ps1 gui-autostart on|off|status`
  registers a second logon task running `open` when wanted. The Start
  Menu shortcut (`mdrv-ds.ps1 shortcut`) runs `open` too: daemon
  up if down, then the GUI.
- Deploys next to the daemon; `.ps1 gui-start` builds nothing, copies
  `gui\target\release\mdrv-ds-gui.exe` → `%LOCALAPPDATA%\mdrv-ds\`
  and starts it (no-op when already running).
- Toolchain: **no pin** (mdrv-oq's rustc 1.99.1 pin is turso-specific;
  this repo builds on current stable).

## Workspaces are separate — on purpose

`gui/` has its own `[workspace]` + its own `[patch.crates-io]` block.
Unifying windows-rs versions across the daemon's wasapi chain and the
nsh chain in one workspace breaks `wgpu-hal` (D3D12 trait bounds).
Two workspaces = daemon builds never touch nsh evolution, same
isolation mdrv-oq uses. Costs: second `Cargo.lock`/`target/`.

The fork patch must list the **whole chain** (`nsh-core`, `-base`,
`-engine`, `-macros`, `-platform-{linux,windows}`): nsh crates use
workspace deps, partial patches create a second nsh-core and break the
`Component` impl.

## Control protocol v1 (`\\.\pipe\mdrv-ds`, JSON lines)

Client → daemon: `{"v":1,"cmd":"hello"|"get-status"|"reload"|"ping"}`.
Daemon → client: `{"event":"hello","proto":1}`, `{"event":"status",
"status":{...},"log":[...]}` pushed on every state change, `{"event":
"reload","ok":true,"applied":[...]}` (or `ok:false` + `error`), and
`{"event":"error","msg":...}` for unknown/malformed input.

`Status` schema: `pad, transport ("bt"|"usb"|""), jack, route,
bt_volume, usb_volume, forward, forward_device, haptics, haptic_gain,
config_valid, config_error, battery, charging, touch_mode` + `log` =
last 200 `daemon.log` lines (ring in `mdrv_ds::pipe`, fed from `logln`).
`battery`/`charging` come from the input loop's status byte (kernel
mapping: 10 % buckets, `charging`/`full`/`not-charging`/`unknown`); both
are null until the pad reports, and cleared when no pad is present.
`touch_mode` is the configured pad-as-mouse style, restart-only.

`reload` answers honestly: `applied` lists the knobs that really took
effect (live knobs, including a rebuilt chord map), `pending` lists what
still needs a daemon restart. Both empty = nothing changed.

Implementation notes (dead-end-informed):

- Blocking-mode pipe handles serialize their I/O: one session thread
  that both reads and **writes** (an out-queue pumped at 50 ms +
  `PeekNamedPipe` for reads). A separate pusher thread only *enqueues*;
  writing from two threads on one handle deadlocks.
- The GUI reconnects forever (2 s backoff); commands go through a
  `VecDeque` that survives reconnects instead of an mpsc tied to one
  session.
- Signals are only touched on the nsh runtime thread: the pipe thread
  fills a `Mutex<Cell>`, a 1 s `set_interval` syncs it into signals and
  repaints the tray when the label changed.
- `signal()` requires `T: PartialEq`; the wire `Status` derives it.
  The `App` component must end with a **bare `view()` expression** — a
  trailing semicolon silently makes the component return `()`
  (`: IntoElement` bound error on the fn signature line).

## Live vs restart-required knobs

Live (daemon re-reads `config.toml` per cycle — usb routing loop, BT
sink reload closure): `bt.route`, `bt.volume`+curve, `bt.haptic_gain`,
`usb.route`, `usb.volume`, forward-mute. `reload` (or any edit + ~2 s)
applies these without a restart. `chords.*` is live too: the reload
rebuilds the chord engine in place, so GUI chord edits fire immediately.

Structural (baked into audio threads at spawn → daemon restart):
`bt.forward`, `bt.forward_device`, `bt/usb.forward_buffer_ms`,
`bt.bitrate`, `bt.audio`, `bt.haptics`, `bt.no_mic`,
`daemon.touch_*`/`margin`. The GUI lists them as "restart-only" text —
it never pretends they applied (the `pending` list in the reload reply is
produced by diffing against the daemon's running config, not by a static
table).

## Config editing

GUI writes `%APPDATA%\mdrv-ds\config.toml` with `toml_edit`
(format-preserving full-document model: `set_toml_key` /
`upsert_toml_key` / `delete_toml_key`, unit-tested — keeps comments,
inline trailing comments, multi-line arrays and key order), then
queues `reload`. The document must parse before any write: a broken
file is refused, not mangled.
Writes are atomic for the daemon's 2 s poller: the previous file is
copied to `config.toml.bak`, then a temp file (`config.toml.tmp~`) is
renamed over the target (the poller could otherwise read a truncated
file mid-write). The backup is seeded at launch, so `Restore config
backup` always has the immediately-previous version to go back to.
TOML literal forms: route = `'auto'` (quoted lowercase), `haptic_gain`
needs a decimal point (`1.0`), bools `true`/`false`.

`[gui] circle_confirm` (default `true`) selects the dashboard's pad layout:
PlayStation / Asian (○ selects, ✕ goes back) when true, Xbox (✕ selects, ○
goes back) when false. The footer glyphs and help text follow it; the keyboard
never swaps (Enter confirms, Esc goes back). Also a toggle on the System tab.
The launcher grid follows it too: the selecting face button launches a game
there, the other one backs out.

## Number rows

Every knob row - volumes, haptic gain, trigger threshold, touch
sensitivity, tap/long-press windows, pointer margin, toast opacity,
low-battery level, notice hold and the two per-pad light rows - is the
kit's `NumberInput`: a `[ - value + ]` pill whose minus and plus are
separate pointer targets (a press anywhere else on the row only moves
the ring; the old caret rows stepped on any click) and which dims at
its limit. Under the pointer the row scrubs like Blender: press the
row or the value zone and drag sideways, 12 px per step (Shift for
36 px fine steps); the value follows the drag and exactly one config
write lands at release. A plain click on the value zone opens the
type-in sheet, which carries a "Default" row that writes the knob's
default. Pad and keyboard behavior is unchanged: Left/Right one step,
L2/R2 five, Cross one up. Touchpad note: the synthetic press lands
about 60 px into the finger's travel, so start an upward drag from the
left part of the row. The component and the dashboard's other shared
controls live in the `mdrv-ds-kit` crate (`crates/windows/gui/kit`).

## Page scrolling

A screen taller than the window scrolls instead of clipping its bottom
rows (the System tab does even at the default 780 × 520). Every tab is
one single page with one scroller (`screens::scroll_page`): the mouse
wheel over the window scrolls it natively (no listener in the app),
the pad's right stick steps it through the daemon's nav events
(`su` / `sd`, repeat while held), and when a key moves the focus ring
the app reveals the new band's row (nearest edge, not animated) so
the ring never hides under the fold. A tab switch returns the page to
its top; L2 / R2 page nothing (the kit carries their scroll wire
codes, `NavKey::ScrollUp` / `ScrollDown`, but the app intercepts them
before the navigation). The sheets scroll the same way instead of
paging: the picker and the help render every entry in one bounded
scroller (ring movement still reveals the rows), so a mouse-only user
reaches them all.

A control's answer (`applied: …`, `failed …`) stands in for the
footer's key hints while it is fresh (2.5 s, `Ui::notice_at`; a new
answer restarts it), then the hints return on their own through the
1 s sync's note beat — no banner above the footer, and `report("")`
stays silence.

## System tab: Start at logon

The System tab keeps its daemon rows together: under
`Daemon` (restart) sits a `Start at logon` toggle. Selecting it queues
`{"cmd":"autostart","value":"on"|"off"}` on the pipe; the daemon writes
or removes the hidden per-user Task Scheduler logon tasks
`mdrv-ds-daemon` and `mdrv-ds-gui` (per-user, no admin needed) and
pushes a fresh status. While on, the row's second line says
`daemon + app` — or `daemon only` when the GUI exe was missing beside
the daemon's at registration time (deploy it beside, then toggle off
and on). The reply lands in the footer (`starts at
sign-in` / `won't start at sign-in`; a failure shows the daemon's
`msg`, like any other command). The CLI does the same job:
`mdrv-ds autostart on|off|status`.

## Log tab

The log is a ring of the last 200 daemon lines. `Pause` freezes the view
captured at the press (the ring keeps filling, `Resume` returns to
live), `Copy` puts the buffer on the clipboard, `Save` writes it to
`%LOCALAPPDATA%\mdrv-ds\gui-log.txt` and reports the path.
Filtering by substring is deliberately not there yet: 200 lines are
scannable as-is.

## Tray menu

Right-click: `Open`, a separator, `Haptics` (checkable, writes
`bt.haptics`), `Mouse mode: relative|absolute` (writes
`daemon.touch_mode`), `Open config` (`explorer`-opens config.toml), `Restore config backup`
(copies the previous `config.toml.bak` back, reloads and reports in the
Status card), a separator, `Quit`. Quick actions go through the same
`edit_and_reload` path as the window and queue a reload; both knobs are
restart-only, so the reload reply reports them under `pending`. The menu
is rebuilt only when tray-facing state changed (label, battery,
haptics, touch mode) — not every tick — because rebuilding a Windows
tray menu is a shell round-trip.

Tooltip: `mdrv-ds · <state>` plus `· <battery>` when a pad is attached.
The battery label always names the charge state (`75% (charging)`,
`full`, `unknown`), never a bare number.

## Shot toast

When the daemon's `mdrv:shot` chord fires, the pipe thread sees the
`shot_seq` bump in the pushed status and lifts it into the cell; a
100 ms tick on the runtime thread shows a PS5-style card top-center of
a full-display `WindowKind::Overlay` window (transparent, pointer
-through, never focused, opened once for the app's life; `nsh.json`
grants `capabilities.windows.overlay`). The card names the saved file
(or the failure reason in `destructive`), holds ~2.2 s and fades over
0.5 s in five 100 ms steps. The window's content shares the app's
signals — no IPC between dashboard and toast.

## State-change notices

State changes whose effect is otherwise invisible push a `notify` event
from the daemon (`pipe::notify(topic, title, detail, kind)`, kinds
`ok`/`warn`/`info`). Topics: touchpad mouse toggle, always-on-top pin,
launcher start/failure, DanteTL commands, pad connected/re-enabled, pad
disconnected/ignored, and one low-battery warning per dip below the
threshold. The `[notify]` section has a master `enabled` switch, one
boolean per topic, `battery_low` (1-100, default 20) and `hold_ms`
(600-10000, default 2400); the System tab's Notifications rows
popup shares `[capture] toast_pos` and `toast_opacity` with the shot
toast. The GUI's pipe thread calls `notice::show`, a persistent Win32
layered popup (`mdrvDsNotice`, topmost, click-through, no-activate); a
new notice replaces the card and resets the timer (hold_ms, then 0.4 s
fade), so rapid events update one popup instead of stacking cards. The
popup is independent of the dashboard window: it shows while the
dashboard is hidden.

The Pads list separates connected cards (with transport, charge and
blinking badges plus the lightbar color dot) from an "Ignored pads"
section for soft-disconnected USB pads; the Now screen shows P1's
lightbar color as an accent strip under the tiles. The Pads detail adds
lightbar swatches (including White and Custom hex entry), a Rename value
sheet and an in-place two-step Disconnect that reverts after 5 s. For
DualSense pads it also shows LED brightness (0 dim / 1 medium / 2 bright,
default 2) and player-LED override number rows (auto = slot pattern, or
0 off / 1-5 standard patterns / 6-7 alternate patterns); both write
`[pads.pad."id"]` keys of the same names and ride the 500 ms style tick.

## Chord legend

The `mdrv:legend` chord shows what the chords are: bind it with e.g.
`share = 'mdrv:legend'` under `[chords]`, hold PS, press share, and the GUI
raises a card listing every bound chord - one row per `PS + button`, the
button in an accent pill and what it does beside it (from the same table
the Chords tab shows). The event (`legend`) carries those rows and
`hold_ms`; an unbound config (or one whose chords all failed to read)
shows a "No chords bound - add entries under [chords] in config.toml"
note instead.

The card lives in its own window (`chord-legend`, a frameless popup beside
the dashboard in the app's root), sized to its rows and centered: 520 pt
wide, at most 720 tall - longer legends are cut at 15 rows. It is always
topmost (`WindowLevel::Floating`, which is `HWND_TOPMOST` and lands above
other topmost windows, a game pinned always-on-top included) on every
workspace, without a taskbar button, and it never activates or takes the
focus, so the keyboard keeps going to the game while it is up. The daemon
closes it with `legend-close` when a button that was not held at show time
goes down (so it works while a game owns the keyboard) or when the hold
runs out; keyboard keys are not watched (the daemon installs no keyboard
hook), so with no pad in hand the hold is what closes it. The card itself
also closes on a pointer press, and the GUI keeps a 500 ms safety timer
that closes it 1.5 s past the hold in case the daemon dies mid-legend. A
`legend` while the card is up swaps the rows and restarts the hold.

## On-screen keyboard

The `mdrv:keyboard` chord (aliases `mdrv:osk` / `osk:toggle`) toggles a
pad-driven keyboard window (`osk.rs`, window id `osk`): with a game's
chat or a launcher's search box in focus, the keyboard types into that
window — never into the dashboard. The daemon pushes
`{"event":"keyboard"}`; the GUI toggles its window and answers
`{"cmd":"osk-on"}` / `"osk-off"` (queued like any other command, and
replayed on connect next to `nav-on`, so a daemon that starts while the
keyboard is up learns the state). With no GUI running the daemon starts
one with `--keyboard`: the dashboard begins hidden (the toggle chord or
the tray brings it back) and the keyboard begins open.

The window is a legend-sibling: a `WindowKind::Popup` of 614 × 282 in
the app's root, always topmost (`WindowLevel::Floating` =
`HWND_TOPMOST` — `ScreenSaver` needs a capabilities grant a standalone
Rust app cannot make, and Floating is already topmost on Windows), no
taskbar button, and it never activates or takes the focus, so the game
keeps its keyboard while this one is up. Its contents re-read on every
show, so a page turn while it was down is picked up on the next open.

The keyboard carries its own ring: a kit `Nav` of its own (six bands —
the drag grip plus the five key rows; every row of the layout is eleven
keys wide, spacers fill short rows), so the dashboard's ring stays
frozen behind it. While the window is open every pad key routes to it
first (`Ui::key`): D-pad walks the ring, Cross (or a pointer click)
presses the key under it, L1 turns the page, L2 latches uppercase, R1
is backspace (hold repeats after 450 ms every 60 ms), Triangle types a
space, and R2, Circle and Options close — Circle's shortcut is closing,
the safer default than confirm on a keyboard. A key that only changes
state (page, shift) bumps a `faces` signal so the keycaps redraw. The
grid never scrolls: five rows is the whole keyboard, both pages fit.

The right stick never touches the ring — it drags the window itself
(the daemon stops driving the cursor while the keyboard is up, and
forwards the stick as `su`/`sd`/`sl`/`sr`). A nudge moves 24 pt, a
repeat within 200 ms of the last one adds 12 pt (cap 72), and the move
clamps to the work area of the display under the window's center (the
primary's when it hangs between two). The first open places it
bottom-center of the primary display's work area, 24 pt above the
bottom — under the game's hands, like a console's keyboard — and after
that it stays wherever the stick dragged it.

What a key types goes through a `Sink` trait (injectable for tests;
the default is `SendInputSink`): characters as `KEYEVENTF_UNICODE`
strokes (surrogate pairs sent as two units), controls as their virtual
keys (Backspace, Tab, Enter, Esc, arrows, Home/End/Delete). The layout
itself (pages, case, shortcuts) and its state machine live in
`mdrv-ds-kit`'s `osk` module, usable without the window, like the rest
of the kit.

## Game launcher

The fullscreen grid launcher (`mdrv-ds-launcher.exe`, same workspace) reads
`%USERPROFILE%\.config\mdrv-ds\games.toml` (legacy `%APPDATA%\mdrv-ds`
fallback): one `[[game]]` per cover with `title`, `exe` and optional `dir`,
`args`, `cover`, `background`. The daemon spawns it (the `mdrv:launcher`
chord) and drives the pad into it while its `Local\mdrv-ds-launcher` mutex
exists; escape and the corner X quit it. Picking a cover spawns the game
detached and hides the launcher window.

Because a game must stay above everything else (the dashboard, the notice
popup), the launcher then drops its mutex (the daemon goes back to driving
the pad into the dashboard) and a guard thread in the launcher process
watches the game: it walks the process tree with `CreateToolhelp32Snapshot`
(wrapper exes hand off to children and die, so the recorded parent pid stays
the ancestor key), finds the first visible top-level window of that tree
with `EnumWindows`, raises it with `SetWindowPos(HWND_TOPMOST)` plus one
`SetForegroundWindow`, and re-walks tree and windows every 2 s — games
recreate windows on fullscreen toggles, so nothing is pinned once. It waits
up to 90 s for a window, and when the tree dies it ends the process
directly (`process::exit`: the Windows platform leaves `run_app` that way
too, and a `DesktopCommand::Quit` queued from a foreign thread never
flushes — the message loop is parked with no input).

## Icon pipeline

- `gui/icon.svg` — source of truth (user artwork: pink→purple gradient,
  white "DS"). Hardened for font-less machines: font-family fallback
  chain `Sofia Sans Extra Condensed → Bahnschrift → Arial Narrow →
  Arial`, plus `textLength="118" lengthAdjust="spacingAndGlyphs"` so
  the text fits the frame under any fallback.
- `gui/src/bin/icongen.rs` — resvg rasterizer:
  `cargo run --manifest-path gui/Cargo.toml --bin icongen --
  gui/icon.svg gui/icon.png 256`. resvg 0.46 API notes:
  `Tree::from_data(data, &opt)` (2 args), `Options::fontdb` is
  `Arc<fontdb::Database>` — load fonts via `opt.fontdb_mut()`.
- `gui/icon.ico` — PNG-compressed ICO container (ICONDIR + 1
  ICONDIRENTRY + raw PNG bytes, offset 22) wrapped by a PowerShell
  one-liner from `icon.png`. Vista+ shells accept PNG inside ICO.
- Runtime: `main.rs` resolves `icon.ico` next to the exe, falling back
  to the crate dir for dev runs; `AppOptions.icon` feeds the nsh
  window/taskbar icon (`LoadImageW`, skipped when the exe carries its
  own icon). The tray glyph is independent: `icon_svg()` in lib.rs
  embeds the same artwork as a percent-encoded SVG data URI; tray
  state lives in the tooltip text, not the glyph.
- Regeneration after editing the SVG: icongen → PNG, rewrap ICO,
  rebuild GUI (tray glyph is compiled in), redeploy exe + icon.ico.

## Design pass (mdrv-oq kinship, 2026-11)

After the first shipped look, the dashboard was reworked to the
sibling project's design language (and the nsh design guides):

- **Titled cards** instead of bare rows: `card(title, rows)` =
  `flex_col().gap(10).p(12).rounded(theme radius).bg(theme().card)`
  with a muted 13pt title. The Status tab holds two cards ("Live",
  "Knobs"); Chords and Log are single cards.
- **Status and Knobs merged** — one tab: live state answers "what is
  it doing now", the knob rows below edit it; separate tabs split one
  feature across two screens for no reason.
- **setting_row knobs**: name (muted 13pt) with the live value stacked
  under it (gap 2), controls right-aligned — same shape as mdrv-oq.
- **Quiet tabs** (`tab_chip`): inactive = transparent + muted text,
  active = `secondary` + normal text. A fully inverted active tab read
  heavy.
- **Token-only colors**: hover is derived, not a hex pair —
  `hover_bg() = AdaptiveColor::new(secondary.light.darken(0.08),
  secondary.dark.lighten(0.08))` (~8% lightness step; the first ~25%
  cut read as a color flip). Rationale: the default theme's `accent`
  equals `secondary` exactly (shadcn neutral), so the token is useless
  as a hover. Radii come from `theme().radius`.
- States stay: hover wash + `theme().ring` focus border (Tab cycling),
  `AdaptiveColor::TRANSPARENT` until focused. The active tab keeps its
  `secondary` fill without a hover wash — it is already the destination.
- **Pressed** (finishing checklist): every pressable deepens its wash one
  more step on hold — `press_bg() = secondary.light.darken(0.20) /
  secondary.dark.lighten(0.30)`. Measured in the app: light `#F5F5F5` →
  `#A1A1A1` pressed vs `#E1E1E1` hovered, dark `#262626` → `#313131` vs
  `#292929`. Same token, so pressed can never fall behind hover. The
  active tab stays `secondary` on both.
- **Card separation** (found by the pixel audit): the shadcn light theme
  has `card == background`, so white-on-white cards dissolved. Cards now
  take `card_bg() = card.light.darken(0.055)` (≈`#F1F1F1`, 1.13:1) plus a
  1px `card_border() = border.light.darken(0.05)` line; dark stays `card`.
  Never rely on `card` alone for elevation in this theme family.
- **Placeholder contrast**: the input placeholder is the only reading of
  an empty field, so it takes
  `color(muted_foreground.light.darken(0.05), muted_foreground.dark.lighten(0.04))`
  (~4.8:1 light, ~6.3:1 dark) through `nsh_core::element::color`, which
  resolves the active appearance — `placeholder_color` wants one `Hsla`,
  not an adaptive pair, and it must be passed as a **closure** or the
  colour freezes at build time in whatever appearance was active. Inputs
  hover like chips.
- **Gutter**: header, tab bar and scroll content share the same 20px
  horizontal padding (the header/tab bar used to hug the frame while the
  cards sat 19px in). A 12px spacer child after the tab body keeps the
  last card clear of the frame at end-of-scroll.
- **Root sizing**: a root without an explicit size lays out at its
  *content's* width — the app painted 295-355 px inside a 420 px client
  and the rest was bare window backdrop. `.p_safe_area()` also shrinks the
  Windows layout, and `w_full`/`h_full` on the root do not fix it. The fix
  is a `window.defaultSize` (420x640, `minSize` 300x400, `restoreBounds`)
  in `gui/nsh.json`; the root is then plain
  `.flex_1().flex_col().bg(theme().background)`. The scroll still needs
  `.w_full().min_h(px(0.0))` or it collapses to a narrow column.
- **Scrollbar** (it was wheel/keyboard only): the app registers a theme
  through `nsh_base::set_scrollbar_theme` in `prepare_window()` and the
  scroll keeps `.scrollbar(true)` — that is the core's built-in bar
  (`crates/nsh-core/src/core/scrollbars.rs` inserts it as a pinned
  decoration over the viewport), not a hand-mounted `Scrollbar`: a manual
  one lands in *content* coordinates, so the thumb slid away while
  dragging and its strip swallowed the wheel. The look is a 12 px strip
  (`absolute inset-y-0 right-0 w-3 p-1`) with a 4 px full-radius thumb,
  invisible until the pointer is over the strip, `ScrollbarMode::Hover`,
  fade in 120ms / out 200ms, idle 1200ms, `min_thumb_length` 40px, and
  `bg-foreground/20` → `/35` hover → `/50` active (measured light
  `#CECECE`/`#848484` on `#FFFFFF`, dark `#3C3C3C`/`#828282`). Because
  `scrollbar(true)` reserves a column, the **scroll paints
  `theme().background`** — without it a bare backdrop band appears down
  the right edge. Verified: hover reveals and hides again after idle, the
  thumb drags and keeps position, track presses page, the wheel still
  scrolls over the strip, and at a 260 px window the bar stays inside the
  client (content stops 14 px short).
- **Narrow windows**: the controls group (`chips`) is `.flex_1().min_w(0)`
  with `.flex_wrap().justify_end()`, chips are `flex_shrink(0)` with a
  40px floor and the fields a 52px floor under their 96px default, so on a
  narrow window the controls wrap to their own lines and stay inside the
  card (verified at 260px: no pixel past the card border). The row itself
  also wraps, so a very tight window stacks the label above the controls.
  The header wraps the same way: the title block shrinks, the chip group
  is `flex_1` + `justify_end`, and the `theme:`/`Hide` chips drop to a
  second right-aligned line instead of being clipped (verified at 260px).
  The tab bar wraps too.
- **Cursor**: every pressable is `.cursor_pointer()` and the number
  fields `.cursor(Cursor::Text)`; the platform maps them to `IDC_HAND`/
  `IDC_IBEAM` (verified through `GetCursorInfo`). Plain surfaces stay
  arrows.

KB write-up: `C:\x\m\v270\nsh\20-hover-focus-tabs.md` — the shared
best-practices guide (Tab cycling is engine-side, hover/pressed/focus
token steps, pointer and text cursors, wrapping instead of clipping, the
built-in scrollbar, the content-sized-root trap, contrast traps, and a
ship checklist for each screen).

## Protocol notes

- The daemon sends `hello` **followed immediately by the current
  status** on every client connect (push-on-connect). Pushes on change
  alone would leave a late joiner on default-zero status — which
  rendered as "Config invalid" with 0% volumes in the GUI. Belt and
  braces: the GUI also sends a `get-status` request right after
  connecting. Any new client should do one of the two.

## Verification trail

- Rust probe client (`examples/pipe_probe.exe`): hello, get-status,
  push-on-change (edit + restore) all received; daemon log shows
  enqueue/pump lines.
- **The .NET `NamedPipeClientStream` test client was the liar** — it
  never surfaced pushes the daemon provably sent (v-increase + probe
  received them). Don't debug the daemon against a PS 5.1 pipe client.
- GUI smoke test: process up, `[pipe] client connected` in daemon.log.

Phase 2 (planned): launch-matrix wizard; endpoint switching will be a
daemon-side `set-default-endpoint` pipe command (`IPolicyConfig`), GUI
stays COM-free. Dashboard icons: iconary MCP (Iconify) for free SVGs.
