# Dashboard gamepad-first redesign

Status: design (final decisions, ready to implement). Target: `crates/windows/gui`
(the nsh dashboard in `gui/src/lib.rs`). Companion reading: `docs/pad-profiles-plan.md`
(multi-pad P1), `crates/windows/src/config.rs` (knob inventory), `crates/windows/src/pipe.rs`
(Status wire).

## 0. Goal and ground rules

The dashboard is driven from the couch-chair distance of a PC desk while a game runs,
with P1 pad in hand. It must behave like a console system-settings screen (PS5 / Xbox /
Switch settings): **always exactly one focused element, a legend next to the tabs, and a
footer status bar that enumerates the buttons that work right now.** The original "no
scrolling anywhere" rule is amended (2026-12): a body taller than the window
scrolls — mouse wheel, right stick, and the ring's auto-reveal — while navigation stays
ring-only; screens and sheets are single scrollable pages, no pager (see §1.3).
hover.

Ground rules inherited from the product:

- PS-led chords are daemon property and keep working while the dashboard is focused.
  Dashboard navigation uses plain buttons only (D-pad/stick, face, shoulders, triggers,
  clicks, touchpad click).
- Two controller generations: labels differ only for Share/Create (written "Share").
  Glyphs are the universal shapes (cross / circle / square / triangle); DS4 users see
  the same shapes in different places — no mapping change.
- Several pads may be connected; **P1 always drives the dashboard**, as it drives the
  cursor and every other consumer.
- The window is frameless with custom chrome (already true, `WindowFrameStyle::None`).
- Light and dark themes exist and stay.

---

## 1. Information architecture

### 1.1 Full inventory, ranked by frequency × urgency

Rank 1 = checked constantly mid-game; rank 5 = set once and forgotten. "Live" =
daemon applies within ~2 s of `reload`; "pending" = needs a daemon restart;
"shim" = next time a game loads the shim.

| Rank | Item | Where it comes from | Change model | GUI treatment |
|---|---|---|---|---|
| 1 | Pad connected / model / transport | `Status.pad/model/transport/pads[]` | push | status tile |
| 1 | Battery % + charge state | `Status.battery/charging` | push | status tile (number + bolt icon + color band) |
| 1 | Master volume / mute card | `Status.volume/muted/volume_seq` | push | existing `volume_card.rs` overlay (unchanged) |
| 1 | Shot toast card | `Status.shot_seq/path/err` | push | existing `toast.rs` overlay (unchanged) |
| 2 | BT volume (pad amp %) | `Status.bt_volume` / `[bt].volume` | live | number row |
| 2 | USB volume | `Status.usb_volume` / `[usb].volume` | live | number row |
| 2 | Jack state (plugged) | `Status.jack` | push | suffix inside Route row |
| 2 | Effective route | `Status.route` / `[bt].route` | pending (restart) | cycle + restart note |
| 3 | Haptics on/off | `Status.haptics` / `[bt].haptics` | pending | toggle + restart note |
| 3 | Haptic gain 0.00–3.00 | `Status.haptic_gain` / `[bt].haptic_gain` | live | number row (0.25) |
| 3 | Touchpad mouse mode | `Status.touch_mode` / `[daemon].touch_mode` | live | cycle (also toggled by PS+R3) |
| 3 | Forward on → device | `Status.forward/forward_device` | — | read-only row (+ "restart to change") |
| 3 | Config valid / error | `Status.config_valid/config_error` | push | alert banner when invalid |
| 3 | Daemon reachable | GUI pipe state (`Cell.connected`) | reconnect loop | header dot + banner when off |
| 4 | P1 selection / pad management | `Status.pads[]` + `[pads].p1` | live (Make-P1 flip) | Pads tab: list + detail (§1.4) |
| 4 | Chord bindings (13 buttons) | `[chords]` map | live | chord rows + action picker |
| 4 | Chord trigger threshold % | `[chords].trigger_threshold` | live | number row (5) |
| 4 | Per-binding hold-repeat | `@delay/repeat` suffix | live | picker preset inside the chord picker |
| 4 | Daemon restart | GUI action (`restart_daemon`) | — | action row (confirm) |
| 4 | Reload config now | `reload` cmd | — | action row |
| 4 | Open config file | GUI action (`open_path`) | — | action row |
| 4 | Restore config backup | `config.toml.bak` | — | action row (confirm; destructive) |
| 4 | Daemon log (200-line ring) | `Status` push `log` | push | paginated log page |
| 4 | Shot toast opacity / position | `[capture].toast_opacity/toast_pos` | live | number row (5) / cycle |
| 4 | State-change notices | `[notify]` master + per-event switches, `battery_low`, `hold_ms` | live | two Notifications pages (toggles + number rows) |
| 5 | Theme system→light→dark | GUI-only (`theme_mode`) | instant | cycle |
| 5 | PS mode pass/swallow | `[ps].mode` | shim | cycle + "next game load" note |
| 5 | Touch sensitivity | `[daemon].touch_sens` | live | number row (0.25) |
| 5 | Focus guard | `[daemon].focus_guard` | pending | toggle |
| **cfg** | `[input]` dz/curve, `[calibration].block`, `[daemon].margin/tap_ms/long_ms`, `[bt].audio/bitrate/no_mic/curve/forward_buffer_ms/forward_device`, `[usb].curve/forward_buffer_ms`, `[capture].dir/sound/sound_file`, `[launcher].exe/bg_fade_ms/delay_ms/repeat_ms/stick_threshold` | config file | mixed | **config-file only**, reached via "Open config file". Justification below. |

Why the config-file-only bucket stays out of the GUI: every one of those knobs is
either (a) restart-pending *and* rare (bitrate, buffers, input dz), (b) text/array
typed (paths, device substrings, the 12-u16 calibration block) which a gamepad cannot
edit honestly, or (c) dangerous without the full doc comment at hand (`bt.audio = true`
can wedge a pad until a 10 s PS reset — its warning lives in config.toml, not in a
44 px row). The GUI reflects the honest split the daemon already reports: live knobs
in the GUI, everything else one Circle press from the file.

### 1.2 Tabs

Six tabs. Order = descending frequency; **Now is the default and the only screen a
player ever needs mid-game.**

| # | Tab | Contents |
|---|---|---|
| 1 | **Now** | status tiles (pad, battery, jack+route, config), and the five live knobs worth touching mid-game: mouse mode, haptics, haptic gain, BT volume, USB volume |
| 2 | **Audio** | route (+ jack suffix), BT volume, USB volume, haptics, haptic gain, forward status |
| 3 | **Chords** | 13 chord rows (glyph + name + action summary), trigger threshold, action picker with repeat presets |
| 4 | **Input** | mouse mode, touch sensitivity, focus guard |
| 5 | **Pads** | the pads manager: list of connected pads plus an "Ignored pads" section (Re-enable), per-pad detail (Make P1, Identify, Rumble test, Disconnect, lightbar color + brightness + player-LED override, name, battery bar, badges) — §1.4 |
| 6 | **System** | daemon row (restart, reload), config row (open, restore backup), theme; pages 2–5 = paginated daemon log, shot toast opacity/position, `[notify]` event switches, low-battery threshold + notice-hold number rows |

Volume rows appear on both Now and Audio deliberately (Now = the mid-game subset;
Audio = complete). They are the same cells, same ids — no state to sync.

### 1.3 Window geometry

- **Default 780 × 520** (landscape). Landscape because every redesigned layout is a
  stack of full-width rows; the old 420 × 640 portrait forced wrap-and-scroll.
  780 × 520 sits comfortably beside a 1920 × 1080 game window or on a second monitor.
- **Minimum 680 × 460.** Enforce on the window if the platform binding exposes a
  min-size; otherwise clamp in layout (rows never reflow below their fixed heights).
- Height budget at min size: header 44 + tab strip 40 + footer 36 = 120 chrome →
  **340 px of body**. Every screen is designed to fit 340; the default 520 gives 400.
- Width: rows are fluid; value text ellipsizes with `…`; the 4 status tiles reflow
  4-across → 2 × 2 below 700 px width.
- Resizing never hides rows: the page scroller is the overflow
  mechanism (a screen or sheet taller than the body scrolls; L2 / R2
  page nothing any more; the right stick and the wheel drive the
  scroller). (Scaling/shrinking text rejected: 10-foot legibility
  is the point of the redesign; hiding content silently rejected:
  scrolling keeps every row reachable, so nothing is invisible.)

### 1.4 Screen layouts (default 780 × 520; body 748 × 400, padding 16)

Common frame:

```
┌────────────────────────────────────────────────────────────────────┐ 780
│ ● mdrv-ds   daemon: connected                        [theme] —  ✕ │ 44  header (drag)
│ L1  Now  Audio  Chords  Input  Pads  System                  R1   │ 40  tab strip (legend)
│                                                                    │
│  … screen body …                                                   │ 400 body
│                                                                    │
│ ✕ Select  ○ Hide  △ Help  ≡ Menu   [L2/R2 ±5]      Share Shot  P1 82%│ 36  footer hint bar
└────────────────────────────────────────────────────────────────────┘
```

**Now** (all rows 44 px high, 8 px gaps, tiles 64 px):

```
│ ┌ Pad ─────────┐ ┌ Battery ─────┐ ┌ Jack·Route ──┐ ┌ Config ─────┐ │ 64
│ │ DS5·BT    ▊ │ │ 82%    ⚡    │ │ plugged·auto │ │ valid       │ │
│ └──────────────┘ └──────────────┘ └──────────────┘ └─────────────┘ │
│ ⚠ config banner (only when config_valid = false, 28 px)            │
│ Mouse mode            relative                              ‹ ›   │ 44
│ Haptics               on                                     [on] │ 44
│ Haptic gain           1.00                          [−]  [+]    │ 44
│ BT volume             30%                           [−]  [+]    │ 44
│ USB volume            60%                           [−]  [+]    │ 44
```

Tiles are non-focusable (read-only); the first focusable cell is Mouse mode.

**Audio**: Route (+ "jack: plugged") / BT volume / USB volume / Haptics / Haptic
gain / Forward ("on → Q15 · restart to change"), same row form; 6 × 44 + tile row
56 = 320 ✓.

**Chords** (rows 40 px, tighter because there are many):

```
│ Chords · hold PS + button                        page 1/2  ◀  ▶   │ 28 pager (L2/R2)
│ ✕  cross      mdrv:mouse-toggle                            ⏎     │ 40
│ ○  circle     mdrv:launcher                              ⏎     │
│ □  square     mdrv:pin                                   ⏎     │
│ △  triangle   unbind                                            │
│ L1            mdrc:…  →  "mdrv:dantetl-overlay"                 │
│ R1            mdrv:dantetl-overlay                              │
│ L2            mdrv:vol-down  @400/140                           │
│ (page 2: R2, L3, R3, share, options, touchpad, threshold row)    │
```

Cross on a row opens the **action picker** (§3.4); the picker, not a text field,
is how bindings are edited. "⚙ repeat" is gone — repeat presets live in the picker.

**Input**:

```
│ Mouse mode            relative                              ‹ ›  │ 44
│ Touch sensitivity     1.00                          [−]  [+]   │ 44
│ Focus guard           on                                     [on]│ 44
```

The pad management that used to live here is its own tab (below).

**Pads** — two levels: a list of every pad (connected and remembered), and a
detail screen per pad. Cross on a card opens the detail; ○ from the detail
returns to the list (§2.5); L2/R2 page between *connected* and *remembered*
when both exist. Opening the tab always lands on the list, focused on the
first connected card (P1 sorts first). Opening the detail lands on its first
cell (Make P1).

List (0–4 connected pads; 340 px body fits all four):

```
│ Pads · 2 connected · 1 remembered            page 1/2  ◀  ▶   │ 28 pager
│ ┌ P1 ──────────────────────────────────────────────────────┐  │
│ │ │DS│ Player 1     dualsense · bt · audio     ▬▬▬▬▬ 82% ⚡│  │ 56
│ └───────────────────────────────────────────────────────────┘  │
│ ┌ ─────────────────────────────────────────────────────────┐  │
│ │ │DS4│ Player 2    dualshock4 · usb          ▬▬▬░░ 61%   │  │ 56
│ └───────────────────────────────────────────────────────────┘  │
│ wake a pad: press PS, or plug it in (up to 4 at once)          │ 20 hint
```

- A card is one band, one cell: leading model badge, name, `model · transport`
  badges, optional `audio` tag (DualSense-USB), battery bar. Empty slots render
  nothing — up to four cards, then the hint line. Zero pads → the warn banner
  ("no pads connected — press PS to wake it or plug it in") and the footer's
  keyboard line; the Remembered page still works.
- Cross = open detail. There is no Make-P1 shortcut on the list — Make P1 is a
  detail action (§4.12), so a two-pad swap is: cross, cross. Two presses is
  acceptable for a rank-3 action; a list-level shortcut duplicated state.

Detail (total 308 px, fits the 340 min body; actions are a 2 × 2 grid):

```
│ ┌DS┐ Player 2   [dualshock4] [usb]        ○ back to list      │ 56
│ Battery             ▬▬▬▬▬▬░░░░ 61%                            │ 36
│ ┌ Make P1 · is P1 ──────┐  ┌ Identify ─ blinking… ┐             │ 44
│ ┌ Rumble test ───────────┐ ┌ Disconnect… ! ───────┐             │ 44
│ Lightbar   ▪ ▪ ▪ ▪ ▪ ▪ ▪ ▪ Custom                    ✓       │ 44
│ Name        Player 2 · cross = picker                 ⏎       │ 44
```

- **Make P1** — a state cell: on the P1 pad it reads `is P1` and cross does
  nothing (footer drops Select); on any other pad it flips `[pads].p1` live
  (same `edit_and_reload` path as today's chip).
- **Identify** — blinks the pad's light for ~2 s (DualSense lightbar/player LED;
  DS4 = lightbar flash). While blinking the cell shows `blinking…`; re-press
  re-triggers. Disabled (40 %) with the reason in its help sheet if the daemon
  reports the transport/model can't.
- **Rumble test** — one-shot 0.5 s strong+weak pulse; same state/disabled rules.
- **Disconnect** — opens the confirm sheet (below). Destructive-ish, reversible.
- **Lightbar** — a palette strip: 8 preset swatches + `Custom…`; the applied
  swatch carries a ✓ glyph (redundant with its ring). Presets put the console
  player palette first (PS5 order), then four extras:
  `#2662C4 blue · #C0392B red · #1E8E3E green · #E84393 pink · #E8E8EC white ·
  #E67E22 orange · #8E44AD purple · #17A2B8 teal`
  ←/→ steps swatches; cross applies (live if the protocol allows, else a one-line
  info note "applies on next reconnect" under the strip). **Custom…** opens the
  color sheet: ←/→ hue in 24 steps of 15° (L2/R2 = ±90°), ↑/↓ tone cycle
  (`vivid` / `soft` / `dark` — fixed S/L triples), a 28 px live preview swatch,
  `✕ Apply`, `○ Cancel`. **No free text anywhere.**
- **Name** — cross opens the rename picker: presets `Player 1…Player 4` plus
  `Custom… (type with keyboard)` which opens the value sheet (real keyboard
  input; the only free text on this screen). Default label = `Player N` by
  player order, stored per identity in config (`[pads.labels]` — assumption
  below).
- **Capability rows disable honestly**: anything a model/transport cannot do
  renders disabled with the reason in its help sheet (triangle), never hidden.
  Assumed matrix: lightbar color + identify = both models (identify via
  lightbar on DS4); rumble test = both; `audio` tag = DualSense-USB only.

**Remembered pads** (list page 2) — pads the daemon has seen but that are
disconnected or currently ignored, one 44 px row each:

```
│ Remembered                                     page 2/2  ◀ ▶  │ 28
│ │DS│ Player 1 · disconnected · last seen 2d ago              │ 44
│ │DS4│ Player 3 · ignored    [✕ Re-enable]  [✕ Forget]        │ 44
```

- Each row is a band of two chips: cross on **Re-enable** clears the ignore
  flag (a still-plugged pad reappears within a tick); **Forget** opens the
  confirm sheet — it deletes the pad's label/color from config (the identity
  may never come back). Default focus on Cancel.
- `last seen` renders only if the daemon records it (assumption below); if it
  does not, the field is simply absent — never a permanent "unknown".

**Disconnect / Forget confirm sheet** (one template, named action):

```
│ Disconnect Player 2?                                           │
│ mdrv-ds stops using this pad until you re-enable it.           │
│ It stays in Remembered — nothing is deleted. A Bluetooth pad   │
│ is soft-ignored and wakes again when you press PS.             │
│               [ Cancel ]      [ ✕ Disconnect ]                 │
```

Default focus Cancel; the button names the pad and the verb. While the command
is in flight the source row shows `disconnecting…` until the next status push
confirms the pad left the connected list.

**Assumptions (protocol side — the second agent confirms; UI degrades safely):**

- `Disconnect`: USB = close the HID handle + add the identity to an ignore
  list; BT = soft-ignore only (no reliable remote power-off). The copy above
  says exactly what mdrv-ds does and promises reversibility.
- `Identify`: a blink command exists per model (DualSense light/player-LED
  command; DS4 RGB bytes per `pad-profiles-plan.md`). ~2 s duration.
- Lightbar color applies live where the protocol allows, else on reconnect
  (the info note covers the gap without an error state).
- Rumble: one-shot motor test supported on both models over USB and BT.
- Config/wire surface assumed: per-pad `label`, `color`, `ignored` keys under
  `[pads]` (e.g. `[pads.labels]`, `[pads.colors]`, an ignore list), an
  optional remembered-pads list with `last seen`, and pad commands
  (`pad-identify`, `pad-rumble`, `pad-disconnect`, `pad-color`, `pad-label`)
  over the pipe. Until those commands exist in the daemon build, the affected
  cells render disabled with "needs a newer daemon" in help — the layout
  never changes.

**System, page 1**:

```
│ Daemon                 connected · P1 driving                    │ 44
│ Restart daemon                                               ⏎   │ 44  (confirm)
│ Reload config now                                            ⏎   │ 44
│ Open config file                                             ⏎   │ 44
│ Restore config backup                                        ⏎   │ 44  (confirm, destructive)
│ Theme                  system                               ‹ ›  │ 44
│ Log (last 200 lines) · pause ▢ copy ⧉ save ⇩   page 1/3  ◀ ▶   │ 24
│ 12:01:03 [pipe] client connected                                 │
│ 12:01:04 [bt] sink started  (6 lines × 15 px = 90)               │
│ …                                                                │
```

Log controls: Pause, Copy, Save are cells in the log header band (40 px), not a
separate row. As shipped the sketch's page 1 splits in two and two Notifications
pages join it, for five System pages: 1 daemon/config/theme, 2 the paginated
daemon log, 3 shot toast opacity number row, shot toast position cycle plus a
read-only "shot folder" line, 4 the `[notify]` master switch and one toggle per
event, 5 the low-battery toggle, threshold number row (1–100 %, step 5) and notice
hold (600–10000 ms, step 200). (Old "Appearance" tab dissolves here.)

### 1.5 Modals (sheets)

All modals are **in-window sheets** that cover the body area (chrome stays visible),
dim the body 45 %, trap focus, and never scroll:

- **Action picker** (Chords row + cross): list of ~22 rows, 40 px each — `Unbind`,
  then the `mdrv:*` built-ins in the config.toml order, then `keys:` presets
  (`mdrv:snip`-style named ones), then `shell:… (type with keyboard)` and
  `keys:… (type with keyboard)` which open the value sheet for keyboard entry.
  Below the actions, a **Repeat** group: `no repeat`, `@400/140 (volume default)`,
  `@300/120`, `@200/80`, `custom (type)`. Choosing an action applies it live and
  closes; circle cancels.
- **Confirm** (Restart daemon, Restore config backup, Disconnect pad, Forget
  pad): title, one-line consequence, two cells side by side — `Cancel` (left,
  default focus, safe) and the named action (`Restore backup`,
  `Disconnect Player 2`). Never "OK".
- **Rename picker** (Pads detail → Name): preset rows `Player 1…Player 4` +
  `Custom… (type with keyboard)`, paginates if it ever grows.
- **Help** (triangle on any cell): the knob's description, a 2–4 line static table
  mirroring the config.toml comments, plus its config key path (`[bt].haptic_gain`)
  and whether it is live/pending/shim. Circle closes.
- **Value sheet** (long values: `config_error`, full shot path, typed shell/keys):
  full wrapped text (max 6 lines visible; beyond that a `page 1/2` pager), and for
  entry variants a real text input — keyboard/mouse territory, reached deliberately.

---

## 2. Focus / navigation model

### 2.1 The model: **bands-and-cells (a strict row/column list), app-managed**

Decided: a **list-of-bands model**, not 2D spatial navigation. Each screen is an
ordered list of bands; each band is an ordered list of cells. Every focusable thing
is a cell; tiles/headers/pagers are cells only when they act.

- **Up/Down** moves band; at the ends of the body list it **wraps** (last band →
  first). Wrap is on because every screen is short; the PS5/Xbox settings lists wrap
  and it keeps a paddle in one thumb.
- **Left/Right** moves cells inside a band. At band edges it **clamps** — except it
  never moves between bands (that is Up/Down's job only). This is the Xbox-guide
  pattern; mixing "right at the row end jumps down" was rejected: it makes
  stepping through a 3-cell band overshoot into the next band.
- **Adjustable cells** (number row, toggle, cycle): Left/Right *adjusts the value*
  instead of moving. The band has a single cell, so nothing is lost. This is the
  PS5 settings slider idiom (highlight the row, tap ←/→ to change it) and kills the
  two-step focus dance entirely.
- A band with several cells (action bars, pager chips, tab-strip-like groups):
  Left/Right moves between those cells, cross presses the focused cell.

**Focus state lives in the app, not in nsh**: a single `FocusPath { tab, band,
cell }` signal, plus per-tab `last_band/cell` for restore. Widgets style themselves
by comparing their id against the signal — no nsh focus system, no Tab-cycling
interference. The invariant is enforced in one place: after every event the manager
re-resolves the path against the current screen's bands and **clamps to a valid
cell; a screen with ≥ 1 cell always resolves, so "exactly one focused element"
holds unconditionally.**

### 2.2 What is focusable

Cells: number rows, toggles, cycles, action rows (Restart/Reload/Open/Restore/Make-P1),
chord rows, picker rows, pager chips, log header chips, theme cycle, text inputs in
sheets. Non-cells: headers, read-only status rows/tiles, separators, the tab strip
(§2.3), the footer.

### 2.3 Tab strip: a legend, not a focus scope

**The tab strip is never focusable.** L1/R1 switch tabs from anywhere, any depth —
the shoulder-button tab convention (PS5, Xbox guide, Switch HOME all do this). The
strip renders the requested legend: an `L1` glyph at the far left of the strip and
an `R1` glyph at the far right, with the active tab filled. Up from the first body
band does nothing (clamp). This removes an entire scope and a whole class of
"how do I get back to the tabs" bugs. Keyboard: `PageUp/PageDown` (= L1/R1).

### 2.4 Value adjustment details

- Number row: tap ←/→ = −1/+1 step (volumes ±1 %, threshold ±5, gain ±0.25,
  opacity ±5). **L2/R2 = coarse ±5 steps** (volumes ±5 %, gain ±0.25 → ±1.00);
  triggers are analog but arrive as discrete events here — one press = one coarse
  step, no analog ramp.
- Pointer scrub: press anywhere on the row or its value zone and drag
  horizontally — 12 px per step, 36 with Shift; the value follows the drag live
  and commits once at release. A click on the value zone opens the type-in
  sheet, which carries a "Default" row.
- Hold-repeat on ←/→: **initial 350 ms, then every 90 ms** (a touch faster than the
  launcher's 400/110 because steps are small).
- Toggle: ←/→ or cross flips. Cycle: ←/→ steps through the option list (wraps);
  the current value renders as `‹ value ›` while focused so direction is visible.
- Adjustment applies immediately (writes config + queues reload), exactly like the
  mouse chips do today; the value text updates on the next status push (~instant)
  and the row shows the written value optimistically.

### 2.5 Cross / circle semantics and edge behavior

**Circle-to-confirm is the default** (PlayStation / Asian layout, `[gui]
circle_confirm = true` in `config.toml`): **○** is the cell's primary action
(toggle, open picker, run action, Make P1, enter sheet) and **✕** is back, one
level at a time: inside a sheet it closes the sheet; on the Pads detail it
returns to the Pads list; on any root screen it **hides the dashboard window**
(the console idiom — back out of the settings app; it mirrors the
PS+Triangle toggle chord, and hiding never loses state). Setting
`[gui] circle_confirm = false` (or the "Circle to confirm" toggle on the System
tab) switches to the Xbox layout: ✕ selects and ○ goes back. The footer glyphs
follow the setting (`○ Select` / `✕ Hide` or `✕ Select` / `○ Hide`); the
keyboard never swaps — `Enter` always confirms and `Esc` always goes back.
Square: unused on root screens (reserved; chords claim PS+Square).
- **Options (≡)** opens the current tab's command sheet: the rare actions of that
  tab (e.g. Now: Restart daemon, Reload config, Open config file, Restore backup,
  Theme). This keeps bodies clean; the footer announces it.
- **Share** = screenshot now (daemon `shot` cmd — same path the PS+Share chord
  takes), on every tab. **Triangle** = help sheet for the focused cell (§1.5).
- **L3** = jump to the first band of the current screen ("home" of the list).
  **R3** = unused, reserved. **Touchpad click** = cross equivalent (PS5 apps treat
  the pad click as confirm; harmless since PS+touchpad click stays a chord).

### 2.6 When gamepad navigation is active

Navigation processes an event only when **all** hold:

1. the dashboard window is foreground (focused) — checked per event, mouse typing
   in another window can never be puppeteered;
2. **PS is not held** — while PS is down the user is chord-ing (PS+Left =
   virtual-desktop-left etc.); the dashboard ignores every nav event until PS
   releases, so chords can never double as navigation. Recommended (small) daemon
   addition: a `ps_held` flag in the nav stream; if it is absent for a build, the
   GUI instead drops nav events for 250 ms after any event tagged as chord-adjacent
   — but the flag is the real design;
3. P1 is connected. No P1 → all pad events are simply not generated by the daemon.

Keyboard fallback is **always** active in parallel (§2.7); mouse works everywhere.

### 2.7 Keyboard fallback (no pad / mouse-first users)

Arrow keys = D-pad; `Enter` = cross; `Esc` = circle; `Tab` = next cell (row-major),
`Shift+Tab` = previous; `PageUp/PageDown` = L1/R1 tabs; `F1` = help; `[`/`]` =
page ◀/▶. Nothing is hover-dependent: every mouse click on a cell first sets the
focus path to that cell, then activates it — so the focus ring also shows
keyboard/mouse users what is selected.

### 2.8 Focus lifecycle edge rules

- **Tab switch (L1/R1):** restore that tab's remembered band/cell; a tab never
  visited starts at its first cell. Focus restore also survives hide/show of the
  window (state is in signals, not in the view tree).
- **Row disables/disappears** (pad disconnected → Make-P1 rows vanish; config valid
  → banner gone): the manager re-resolves the path against the new band list and
  clamps to the same band index if it still exists, else the nearest earlier band.
- **Sheet open:** focus trapped inside; `FocusPath` for the underlying screen is
  frozen and restored on close (the chord row that opened the picker regains focus).
- **Sub-screen open (Pads detail):** the list's remembered focus (which card was
  highlighted) is kept; returning from the detail restores it. The detail itself
  always opens at its first cell.
- **Window hidden mid-navigation** (PS+Triangle chord): sheets close, the path is
  kept, on reshow the same cell refocuses with a 150 ms fade-in. Nothing auto-presses.
- **P1 changes mid-navigation** (Make P1 from the other pad): nothing resets; the
  footer P1 badge updates from the next status push. Navigation events simply start
  arriving from the new P1.
- **First run / fresh install:** window opens focused on the Now tab's first cell
  (Mouse mode) — the first-run state IS "no pad connected": tiles show `—`, the
  banner says "no pad connected — press PS to wake it or plug it in", and the
  footer shows the keyboard fallback line.

---

## 3. Button mapping tables

Glyphs are drawn shapes (§5.3), always paired with a one-word verb — never color-
or glyph-only.

### 3.1 Global map (root screens)

| Button | Action | Footer chip |
|---|---|---|
| D-pad / L-stick ↑↓ | move band (wrap) | (implicit; footer shows only manipulators) |
| D-pad / L-stick ←→ | move cell / adjust value | shown on adjustable cells: `←→ adjust` |
| L1 / R1 | previous / next tab | `L1 ◀` / `▶ R1` strip glyphs |
| L2 / R2 | coarse step (adjustable) / page ◀▶ (paged screens) | `L2 R2 ±5` or `L2 R2 page` |
| ○ (circle) | select / apply (default; `circle_confirm = false` swaps with ✕) | `○ Select` |
| ✕ (cross) | back; on root: hide window (default; swapped when `circle_confirm = false`) | `✕ Hide` |
| △ (triangle) | help sheet for focused cell | `△ Help` |
| □ (square) | — (reserved; PS+□ pins the game) | not shown |
| Options ≡ | tab command sheet | `≡ Menu` |
| Share | screenshot now | `Share Shot` |
| L3 | jump to first band | not shown |
| Touchpad click | = cross | not shown |

Footer renders at most 7 chips; context-dependent entries replace defaults, never
accumulate (§3.2). When no pad is connected the pad chips are dimmed 40 % and the
line `keyboard: arrows · Enter · Esc` appears in their place.

### 3.2 Footer contents per context (exact strings)

| Context | Footer chips (left → right) |
|---|---|
| Root, plain cell focused | `✕ Select` · `○ Hide` · `△ Help` · `≡ Menu` · `Share Shot` · P1 badge |
| Root, adjustable cell focused | `←→ Adjust` · `L2 R2 ±5` · `△ Help` · `≡ Menu` · P1 badge |
| Root, paged screen (Chords, System) | defaults + `L2 R2 Page` (replaces ±5 unless an adjustable cell is focused) |
| Action picker open | `↑↓ Move` · `✕ Choose` · `○ Cancel` |
| Confirm sheet open | `✕ <named action>` · `○ Cancel` (focus starts on Cancel) |
| Help sheet open | `○ Close` |
| Value sheet, viewing | `○ Close` · (pager if long: `L2 R2 Page`) |
| Value sheet, text entry | `Enter ✕ Done` · `Esc ○ Cancel` · `(keyboard)` |
| Pads list, card focused | `✕ Open` · `○ Hide` · `L2 R2 Page` (when a Remembered page exists) · P1 badge |
| Pads list, no pads | warn banner + `keyboard: arrows · Enter · Esc` |
| Pads detail, plain cell | `✕ Select` · `○ Back` · `△ Help` · P1 badge |
| Pads detail, disconnected pad | `○ Back` · `△ Help` (action cells disabled) |
| Lightbar palette focused | `←→ Swatch` · `✕ Apply` · `○ Back` |
| Color sheet (Custom) | `←→ Hue` · `L2 R2 ±90°` · `↑↓ Tone` · `✕ Apply` · `○ Cancel` |
| Rename picker | `↑↓ Move` · `✕ Choose` · `○ Cancel` |
| Disconnect / Forget confirm | `✕ Disconnect <name>` (or `✕ Forget`) · `○ Cancel` (focus starts on Cancel) |
| PS held (daemon reports `ps_held`) | `PS + buttons = chords — navigation paused` (single amber chip; all others dim) |
| No pad connected | pad chips dimmed + `keyboard: arrows · Enter · Esc` |

### 3.3 Tab-strip legend (the user's requested L1/R1 glyphs)

```
│ ┌──┐                                                    ┌──┐ │
│ │L1│  [Now]  Audio  Chords  Input  Pads  System      │R1│ │
```

`L1`/`R1` are 18 × 14 rounded-rect shoulder glyphs at the strip's outer ends,
`muted_foreground` 11 px labels inside a 1 px border pill; the active tab is the
filled `secondary` chip; focused-tab-adjacent hint not needed (strip is not
focusable). Keyboard users see the same strip; `PageUp/PageDown` works.

### 3.4 Chord action picker — the exact list (order shown)

```
Unbind
mdrv:mouse-toggle      mdrv:shot             mdrv:vol-up
mdrv:vol-down          mdrv:mute             mdrv:play
mdrv:next              mdrv:prev             mdrv:snip
mdrv:shot-full         mdrv:clip-save        mdrv:rec
mdrv:gamebar           mdrv:desktop          mdrv:task-view
mdrv:vd-left           mdrv:vd-right         mdrv:dantetl-overlay
mdrv:dantetl-capture   mdrv:launcher         mdrv:pin
— hold-repeat —
no repeat   @400/140   @300/120   @200/80   custom…
— typed —
shell:… (type with keyboard)     keys:… (type with keyboard)
```

22 action rows + 6 repeat/type rows exceed one page: the picker paginates
(L2/R2, pager chips), 12 rows per page, page dots shown. The current binding's
action and repeat are pre-highlighted when the picker opens.

---

## 4. Widget spec

All values are px at 100 % scale; both themes use the same geometry. Colors are
nsh theme tokens (`theme()`), with the derivation rule in parentheses. Tokens used:
`background, foreground, muted_foreground, secondary, secondary_foreground, card,
border, ring, destructive` + the derived fills the GUI already has (`hover_bg`,
`press_bg`, `card_bg`, `card_border` — keep those functions verbatim).

**States every widget implements** (the game-UI rule: no missing states):
`default / hover (pointer) / focused (pad or keyboard path) / pressed / disabled /
value-changed (on/on-state)` + `error` where values can be invalid.

### 4.1 Row (the universal container)

- Height 44 (chord rows 40), full body width, radius 8, padding 12 left.
- default: transparent fill, no border.
- hover: `hover_bg()` fill (existing +8 % lightness step), 60 ms.
- **focused: `secondary` fill + 2 px `ring` border + a 4 px accent bar on the left
  edge** (`foreground` in dark, `foreground` in light — the shadcn ring token is
  the single accent; the bar is the redundant shape so CVD/greyscale users see it).
  This triple (fill + ring + bar) is the unmistakable focus state the skill demands;
  hover is deliberately weaker than focus.
- pressed: `press_bg()` + label shifts 1 px down, 40 ms.
- disabled: 40 % opacity, focus skips it.
- Label: 14 px `foreground`; value: 14 px `muted_foreground` right-aligned,
  tabular numbers; long values ellipsize.

### 4.2 Number row (numeric)

One cell, layout `[−] value [+]`: a 30 px pill (radius 8, 1 px border) whose
minus and plus zones are 32 px wide taps that dim at their limit; the value
zone is 84 px, 14 px tabular. Under the pointer the row scrubs like Blender's
number fields: press the row or the value zone and drag horizontally, 12 px per
step (36 with Shift for fine steps); the value follows the drag live and
commits exactly once at release. A plain click on the value zone opens the
type-in sheet, which carries a "Default" row that writes the knob's default.
Tapping ←/→ flashes the touched zone `press_bg()` for 80 ms (which side moved
is visible), value tweens 120 ms. Bounds clamp. Coarse L2/R2 shows `±5`
superscript for 400 ms.

### 4.3 Toggle

40 × 22 pill, radius 11, knob 16 circle inset 3. off: `secondary` fill, knob
`muted_foreground`; on: `foreground` fill, knob `background` (high-contrast both
themes, works in greyscale). Label side also carries the word `on/off` (redundant
encoding, never fill-only). Motion 120 ms ease-out. Focused = row focus treatment.

### 4.4 Cycle (choice)

Value text + `‹ ›` chevrons that appear only while focused (28 px tall, 16 px
glyphs). ←/→ steps; the value crossfades 100 ms. Used for: mouse mode, route,
theme, toast position, PS mode.

### 4.5 Action button (row-integrated)

The whole row is the button; the right edge shows a `✕`-adjacent verb chip
(`⏎` Enter-style glyph + verb, 12 px) that brightens when focused. Destructive
actions (Restore config backup, Restart daemon) show a `!` glyph in `destructive`
and still require the confirm sheet.

### 4.6 List item (chord row, pad row)

40 px; leading glyph slot 22 × 22 (face-button shape or P1 badge), name 13 px,
action value 13 px `muted_foreground` (prefix `mdrv:` dimmed further — the
distinctive part is the suffix), trailing `✕` hint glyph. Focused = row focus.
Chord row that is unbound: value shows `unbind` in 60 % opacity.

### 4.7 Pager

Height 24; left label `page 1/2` (12 px `muted_foreground`), right `◀ ▶` chips
28 × 24 (focusable cells). L2/R2 work anywhere on the screen as page keys.

### 4.8 Hint chip (footer)

Height 24, radius 6, 1 px `border`, glyph 14 px + verb 12 px `muted_foreground`,
padding 8. The "manipulator" chips (`←→ Adjust`, `L2 R2 ±5`) switch to
`secondary` fill while their context is active. Footer background: `card_bg()` +
top hairline `card_border()`, so it reads as chrome, not content.

### 4.9 Status tile (Now screen)

176 × 64 (2 × 2 below 700 px window width), radius 10, `card_bg()` fill,
`card_border()` hairline. Structure: 12 px caps `muted_foreground` label, 15 px
value, optional 16 px state glyph. Non-focusable. Error tile (config invalid):
`destructive` left bar 3 px + `!` glyph + red is never the only signal.

### 4.10 Section header

20 px tall, 12 px caps, letter-spacing 0.5 px, `muted_foreground`; no rules or
boxes (spacing does the grouping: 16 px above, 8 px below).

### 4.11 Alert banner

28 px, radius 8, `destructive`-tinted 12 % fill + 1 px `destructive` border,
`!` glyph + 13 px text (ellipsized; cross opens the value sheet with the full
`config_error`). Variants: error (config invalid), warn (no pad), info (daemon
reconnecting). Only one banner shows at a time; priority error > daemon-off > warn.

### 4.12 Pad card (Pads list)

56 px tall, radius 10, `card_bg()` + `card_border()`. Leading model badge
28 × 28 (rounded square, 10 px text `DS` / `DS4` — greyscale-safe, no hue
reliance), name 13 px, badge chips (`dualsense`, `bt`, `audio`, `P1`) 11 px in
bordered pills, battery bar right-aligned. States: default / hover (`hover_bg()`)
/ focused (row focus treatment) / disconnected (40 % opacity + the word
`disconnected` replacing the battery bar). The P1 card additionally carries a
`P1` pill in `foreground`-on-`secondary`.

### 4.13 Battery bar

120 × 6 px, radius 3: track = `border`, fill = `ok` ≥ 30 %, `warn` 10–29 %,
`error` < 10 % — and the fill lightness also ramps with the level so the bar
survives greyscale. Always paired with the 13 px percent number and a bolt
glyph while charging (never the fill alone). Unreadable battery → the word
`—` instead of the bar.

### 4.14 Swatch (lightbar color)

28 × 28, radius 6. default: 1 px `border`; focused: 2 px `ring` + 8 %
brighten; applied: 2 px `ring` + a ✓ glyph overlaid in a contrasting color;
disabled 40 %. The `Custom…` cell is a swatch with a rainbow 4-stop diagonal
fill and the word `Custom` beside it — same states.

### 4.15 Row chip (Re-enable / Forget / inline actions)

28 px tall pill inside pads rows, same states as the action button at chip
scale; a chip row's cross always acts on the focused chip, not the row.

---

## 5. Visual language

### 5.1 Type scale (one scale, desktop-monitor legibility)

| Role | Size/weight | Usage |
|---|---|---|
| Title | 15 px / 600 | header product name |
| Body / value | 14 px / 400, tabular numerals | rows, number rows |
| List item | 13 px | chords, pads |
| Caps label | 12 px / 500, +0.5 px tracking, uppercase | section headers, tile labels |
| Small | 12 px | footer verbs, pager, log lines (log may drop to 11 px monospace) |
| Minimum anywhere | 12 px (11 px log only) | nothing smaller, ever |

### 5.2 Spacing scale (one scale: 4 px base)

4, 8, 12, 16, 24, 32. Row height 44/40; band gap 8; section gap 16; body padding
16; chrome heights 44/40/36; radius: 8 controls, 10 tiles/sheets, 6 chips.
Panel style = the existing `card()` look (hairline + one-step fill) kept for
sheets only; root screens drop cards and use bare bands on `background` — fewer
boxes, calmer, more console-like.

### 5.3 Button glyphs (vector, 16 × 16 art in 22 × 22 slots, 2 px strokes)

Drawn as SVG data-URIs (the codebase already ships `icon_svg()` + `svg_data_uri()`):

- **Cross**: `M7 7 L15 15 M15 7 L7 15`, round caps.
- **Circle**: `<circle cx=11 cy=11 r=4.5>` stroke only.
- **Square**: `<rect x=6.5 y=6.5 w=9 h=9 rx=1.5>` stroke only.
- **Triangle**: `M11 6.2 L16 15 H6 Z` stroke, round joins.
- **D-pad**: chevrons `M8 7 L11 4 L14 7` rotated per direction.
- **Shoulder L1/R1**: 18 × 14 rounded rect (rx 4) with 10 px label text — used in
  the tab strip ends and footer.
- **Trigger L2/R2**: same rect with a 2 px notch on the top edge (distinguishes
  from shoulders in greyscale — redundant shape encoding).
- **Options ≡**: three 12 px lines; **Share**: a rectangle with an up arrow
  (PS5 share silhouette); **Touchpad**: rounded rect with a vertical seam.
- Glyph color: `foreground` on focused rows, `muted_foreground` otherwise;
  they never carry meaning alone — every glyph has a verb beside it.

### 5.4 Semantic color tokens (added to the GUI, mapped onto nsh theme)

| Token | Light | Dark | Used for | Redundant signal |
|---|---|---|---|---|
| ok | green ~#1A7F37 (4.5:1 on white) | ~#3FB950 | battery ≥ 30 %, valid config | number + check glyph |
| warn | amber ~#9A6700 | ~#D29922 | battery 10–29 %, pending-restart note | `!` glyph |
| error | `destructive` token | same | battery < 10 %, config invalid, restore | `!` glyph + banner |
| info | `muted_foreground` | same | daemon reconnecting, PS-held pause | text |
| focus/ring | `ring` token | same | focus border + accent bar | fill + bar |

All body text ≥ 4.5:1, focus ring and glyphs ≥ 3:1 — verified against the `card`
and `secondary` fills, not just `background`. No meaning lives in color alone
(greyscale test passes: every state pairs color with glyph, bar, or word).

### 5.5 Motion

| Transition | Duration/easing | Notes |
|---|---|---|
| Focus move (fill/border/bar) | 80 ms ease-out | never blocks input |
| Value change (number row) | 120 ms ease-out | instant on repeat holds |
| Toggle knob | 120 ms ease-out | |
| Sheet open/close | 160 ms ease-out / 120 ms ease-in | body dims 45 %; first frame skips if a nav event is already queued |
| Window reshow (chord toggle) | 150 ms fade | focus already in place |
| Press feedback | 40 ms | 1 px label shift + `press_bg()` |

Reduce motion: if nsh exposes the OS setting, all durations → 0 ms (state changes
become instant); the design loses nothing at 0 ms because focus is carried by
fill+border+bar, not by animation.

---

## 6. Edge cases & pitfalls (the checklist)

- **Resize below design:** min window 680 × 460 (clamped by layout if the platform
  can't enforce); width-flex rows ellipsize; tiles reflow 2 × 2; the page scroller
  keeps every row visible at every size. Never scale text down.
- **Pad disconnected mid-session:** nav events stop arriving (daemon-side), focus
  stays where it is, footer dims pad chips + shows the keyboard line, warn banner
  "pad disconnected — keyboard active". Nothing auto-moves.
- **Daemon off / protocol mismatch:** info banner "daemon not reachable" +
  `Restart daemon` action cell gets focus on the System tab; all number rows disable
  (40 %) because their values are unreadable — disabled controls show *why* in help.
- **Invalid config:** error banner with the ellipsized parse error; cross opens the
  value sheet with the full text; `Open config file` one Options-press away. The
  daemon already reports `config_valid/config_error` — display both states honestly.
- **Long values** (paths, identity strings, errors): single-line ellipsis in place;
  full text in the value sheet (wrapped, paged at 6 lines). Pad identity shown
  truncated (`a4538…dafd`, first 5 + last 4) with the full string in help.
- **Destructive actions** (restore backup, restart daemon): confirm sheet, default
  focus on **Cancel**, button named for the action ("Restore backup", never "OK").
  The backup file itself is seeded on first run (already implemented in
  `prepare_window()` — keep).
- **First-run focus:** Now tab, first cell; works identically with zero pads and a
  valid daemon because tiles are non-focusable and the banner replaces nothing.
- **Repeat tuning:** nav repeat 400/110 ms (matches `[launcher]` conventions);
  number row adjust 350/90 ms; coarse L2/R2 single-step per press. Numbers are
  constants in one place, tunable later without touching layout.
- **P1 changes while navigating:** no reset; new P1's events flow in; badge updates.
- **Tray:** stays mouse-first (a tray menu is a pointer UI; the gamepad never
  targets it). Tray keeps: Show dashboard, Open launcher, Haptics, Absolute mouse,
  Open config, Restore backup, Quit — unchanged from `apply_tray()`.
- **Toggle chord hides the window mid-navigation:** window hides, sheets close,
  path persists; on reshow focus is exactly where it was (§2.8).
- **Volume/shot overlay cards** (`volume_card.rs`, `toast.rs`): untouched — they
  are daemon-driven overlays, already gamepad-irrelevant and already correct.
- **Two pads, one DualSense-USB audio pad:** the pads card shows the audio-pad
  role via a small `audio` tag (read-only, from `is_audio_pad` semantics
  visible in status order); Make P1 never moves audio ownership — the help
  sheet says so, so nobody "fixes" audio by making the wrong pad P1.
- **Pad disconnects while its detail is open:** the detail stays put and
  re-renders to the disconnected state (battery `—`, Identify/Rumble/
  Disconnect/Make-P1 disabled 40 %, warn text), circle returns to the list.
  **No auto-jump back** — focus never moves without the user's input.
- **Disconnecting the pad being viewed:** same path as above; the row shows
  `disconnecting…` then the pad moves to Remembered (or drops off if the
  daemon forgets on close).
- **4 pads at once:** the list page fits all four cards + pager + hint in the
  340 px minimum body (28 + 4×56 + 24 + 20 = 296). A fifth connection is a
  daemon policy question, not a UI one; if it ever happens, the list paginates
  like any other screen.
- **Re-enable a still-plugged ignored pad:** it reappears on the connected
  page within a status tick (~2 s); if the daemon requires a physical
  reconnect, the Remembered row shows `reconnect to enable` as its state word
  instead of pretending otherwise.
- **Identify / rumble on unsupported transport:** cells render disabled with
  the reason in help ("not available over this transport"); they never
  silently no-op.
- **Launcher interplay:** PS+Options opens the fullscreen launcher which takes the
  pad's nav bridge. While it runs, the dashboard's nav events dry up (the daemon
  routes them to the launcher); the dashboard needs no special handling — the
  no-pads/no-events paths above already cover it.

---

## 7. Implementation plan (milestones, each shippable)

Mapping to `gui/src/lib.rs` as it stands (function names current at writing):

- **M1 — frame + focus engine.** New `nav.rs`: FocusPath manager, band/cell
  model, event intake (nav IPC + keyboard via `on_key`), activity rules (§2.6),
  repeat timers. Rework the root content closure (bottom of `App`, the
  `window().id("dashboard")` block): header keeps `window_drag` + title buttons
  (`title_button`), add the P1/battery badge; **tab strip becomes a legend**
  (replace `tab_bar`/`tab_chip` focusability; keep `Tab` enum, extend to 5 tabs);
  **add the footer**; set window size 780 × 520. Keep: pipe thread (`pipe_loop`,
  `Cell`, `CmdQ`), wire types, all `toml_edit` helpers, `apply_tray`,
  `restart_daemon`, `write_config_atomic`, backup seeding.
- **M2 — widget kit + Now + Audio.** New `widgets.rs`: Row, Stepper, Toggle,
  Cycle, ActionRow, Tile, Banner with all states (§4). Rebuild `status_tab` as
  the Now screen (replaces `row`, `knob_row`, `chips`, `num_input`, `vol_chip`,
  `fix_chip`, `route_chip`, `chip` usage there; `hover_bg`/`press_bg`/`card_bg`
  survive into the kit). Audio screen shares the same cells.
- **M3 — Chords + picker.** Replace `chords_tab` (the 13 `num_input`+Set+gear
  rows) with chord list rows + the paginated action picker sheet + confirm-free
  live apply via `chord_set_and_reload`/`threshold_set_and_reload` (kept). The
  `global()` draft vectors die with the text inputs.
- **M4 — Input + Pads + System.** New Input screen (mouse mode, sensitivity,
  focus guard); new `pads.rs`: Pads list + detail (§1.4) with pad card /
  battery bar / swatch widgets, the color sheet, rename picker and
  Disconnect/Forget confirms — pad actions ride the assumed `pad-*` pipe
  commands and render disabled ("needs a newer daemon") until the daemon
  ships them; today's `pads_card` (Make-P1 chip) is deleted. System screen
  with pages 1/2 replacing `appearance_tab`; `log_tab` → paginated log
  (Pause/Copy/Save as header chips; keep `log_dump_path`). Sheets: picker,
  confirm, help, value sheet, color.
- **M5 — polish + hardening.** Glyph set, semantic tokens, motion +
  reduce-motion, banners (config/daemon/pad), PS-held suppression (needs the
  daemon `ps_held` flag), footer context table, focus-lifecycle edge tests,
  light/dark screenshot pass.
- **M6 — cleanup + docs.** Delete the scroll infrastructure that only served the
  old layout (`scroll_theme`, `SCROLL_THUMB`, `scroll_motion`,
  `set_scrollbar_theme` call in `prepare_window`, the `scroll()` wrapper) — the
  redesign has no scrollable region. Update README/user docs; compat cases if
  any wire field was added (`ps_held`).

M1+M2 alone are a shippable gamepad-usable dashboard (Now covers the mid-game
90 %); M3–M6 are independent increments.

---

## 8. Decisions log

| Decision | Alternatives considered | Why rejected |
|---|---|---|
| Bands-and-cells list navigation, app-managed focus | (a) 2D spatial navigation over a real layout graph; (b) nsh built-in focus cycling | (a) spatial needs per-screen neighbor graphs and breaks on reflow/pagination; console settings UIs (PS5/Xbox) are lists for a reason — determinism. (b) nsh focus is pointer/keyboard-Tab oriented; app-owned `FocusPath` gives exact control over restore, traps and clamps in one place |
| Tab strip not focusable; L1/R1 always switch | strip as a focusable band (Steam Big Picture style) | an extra scope per screen, and the shoulder-tap is faster than navigating to the strip; the strip still shows the L1/R1 legend the user asked for |
| Inline adjust (←/→ on the row) | separate "adjust mode" toggled by cross | two-step adjust doubles presses for the most common act; PS5 settings does inline; adjust-mode only pays off for text, which the GUI avoids |
| Vertical wrap on, horizontal clamp | clamp both; wrap both | wrap-down at row-end overshoots into bands (Xbox guide got this wrong historically); vertical wrap keeps the thumb parked |
| 780 × 520 landscape, min 680 × 460 | keep 420 × 640 portrait; fullscreen overlay | portrait forced wraps/scrolling; fullscreen steals the desktop the user is gaming on; landscape rows match the row paradigm |
| Pagination (L2/R2 + pager) as the only overflow | scaling text; hiding rare rows; scrolling | scaling breaks legibility minimums; hiding hides; scrolling is the thing being abolished |
| Chord editing via picker, never free text | keep 13 text inputs (mouse-first); on-screen keyboard | 13 text fields cannot be driven by a pad honestly; the 22 known actions cover real usage; typed shell/keys remains via keyboard in the value sheet |
| Circle on root = hide window | circle = no-op on root; circle = quit | console idiom is back-out-of-app; hide mirrors the PS+Triangle toggle so one mental model covers both; quit lives in the tray |
| Options ≡ = per-tab command sheet | permanent action rows on every screen; one global menu | permanent rows spent the budget on rank-4 actions; a single global menu mixes contexts; per-tab keeps the footer honest about what ≡ does |
| Share = screenshot now | Share = nothing (reserved); Share = Game Bar | the button is *called* Share and the daemon's best feature is PS5-style shots; the plain-button press is free (PS+Share still works) |
| Triangle = help sheet | triangle = theme; triangle = unused | console UIs use △ for context info; knob explanations live in config comments today and are unreachable from the couch |
| Nav ignored while PS held (needs `ps_held` flag) | let nav run (chords and nav both fire); timing heuristic | PS+Left is a real chord (vd-left) — double-firing into the dashboard is exactly the confusion gamepad-first must kill; a 250 ms heuristic is a hack, the flag is one bool |
| Touchpad click = cross | touchpad = mouse-mode toggle; unused | PS+R3 already owns mouse-mode; pad-click-as-confirm is the PS5 convention and costs nothing |
| Advanced knobs config-file-only with "Open config file" | an Advanced tab with number rows for everything | typed/array knobs can't be pad-edited; restart-pending rare knobs would each need a restart-note row; the file is hot-reloaded and one press away |
| Keyboard fallback always parallel | pad-only, enable keyboard only when no pad | a mouse/keyboard user must never hit a dead UI; the same focus model serves both for free |
| Keep `volume_card`/`toast` overlays as-is | redesign them into the dashboard | they are daemon-driven OS overlays shown while gaming, independent of the dashboard window; already correct |
| Status tiles non-focusable | tiles as buttons opening detail screens | mid-game glance targets must not cost presses; detail lives in the footer badge and help |
| Dedicated Pads tab (6 tabs) | richer band inside Input; actions inline per card row | device management is a first-class console surface (Switch HOME → Controllers, PS5 → Accessories); 6+ actions × 4 pads cannot fit inline without scroll; six labels still fit the strip comfortably |
| Pads list → detail (two levels) | every action as a chip on every card | the space math (§1.4); detail matches PS5 Accessories per-device screens; the ○ hierarchy gives one clean way back |
| Color = 8-swatch palette + hue/tone sheet | free RGB number rows; hex via keyboard; single hue strip | no free text is the hard rule; the PS5 player palette is the familiar vocabulary; 24 × 15° hue + 3 fixed tones covers custom without a color-science UI |
| Rename = preset picker (Player 1–4) + keyboard fallback | on-screen alphabet grid; hex-like free text | an alphabet grid is 30+ presses per word; presets cover the real case; keyboard entry remains for the rare case |
| Disconnect/Forget confirm names the pad; default focus Cancel; "stays in Remembered" copy | immediate action; un-recoverable remove | destructive-but-reversible — the sheet says precisely what happens; naming the pad prevents wrong-pad accidents |

---

## 9. The on-screen keyboard (the typing escape hatch)

The redesign's "no free text" rule covers the dashboard's own config editing
(picker over keyboard, §4/§8). Typing into **other windows** — a game's chat, a
launcher's search — is a different job, and the pad needs an on-screen keyboard
for it (console games ship one for the same reason). It is deliberately *not*
wired into dashboard sheets: config stays preset/number driven; the value
sheet's "type with keyboard" keeps meaning the physical keyboard.

Decisions:

| Decision | Alternatives considered | Why rejected |
|---|---|---|
| A separate topmost popup window (`osk`), never focused, typing via `SendInput` into whatever has focus | an in-dashboard panel; a Win32-owned window in the daemon | an in-dashboard panel types into the wrong window (the dashboard is not the target) and freezes the dashboard's ring behind it; a daemon window drags Win32 ownership into a headless process. The GUI already has the popup machinery (the legend window) and the runtime thread |
| Its own kit `Nav` ring over the key grid (grip + 5 rows of 11 units) | reusing the dashboard's nav (bands off-screen); free pointer-only input | the dashboard's ring must stay frozen behind the keyboard; a second `Nav` is what the kit's band model is for and costs no new state shape |
| Circle/R2/Options = close; Triangle = space; L1 = page; L2 = case latch; R1 = backspace with hold-repeat | Circle = confirm; no case latch; no repeat | on a keyboard, closing is the safe universal "back"; case latch and repeat are the two affordances touch keyboards proved necessary; repeat mirrors the launcher's hold-repeat convention |
| Right stick drags the **window** (24 pt, +12 per repeat within 200 ms, cap 72, clamped to the display under the window center) | stick walks the ring; fixed position; free drag | the ring already has the D-pad; a fixed keyboard can sit under a taskbar or on the wrong monitor; unconstrained drag loses the window off-screen — the clamp is the honest bound |
| First placement bottom-center, 24 pt above the work area's bottom | center of screen; remember last position | console idiom (under the game's hands, thumb-reachable); remembering across sessions is daemon property, not window property |
| Characters via `KEYEVENTF_UNICODE` (surrogate pairs), controls via virtual keys, behind an injectable `Sink` trait | keybd_event per layout key; clipboard paste | Unicode covers every layout without scan-code tables; virtual keys are the only way to send controls (Backspace/Enter/arrows); the trait keeps the state machine testable without injecting into a real desktop |
| Toggle by chord (`mdrv:keyboard` → `{"event":"keyboard"}`), GUI answers `osk-on`/`osk-off`, `nav-on` covers dashboard-focus **or** keyboard-open, `--keyboard` starts keyboard-only (dashboard hidden) | pointer-only entry (tray item); GUI-local toggle state | the tray is pointer-first (§6) and the chord is the pad's way in; the daemon must know when to stop driving the cursor and where to forward the stick, so the state has to cross the pipe; `--keyboard` gives a game-adjacent always-available keyboard one launcher click away |
| Window re-reads its layout state on every show (faces bump on page/case changes) | cache content across shows | the window's content closure runs on open anyway; rebuilding from signals keeps a page turned while hidden honest on the next open |
| Pad disconnecting while viewed: detail stays, actions disable | auto-jump back to the list | auto-navigation steals agency mid-press; disabled rows + a warn banner report the change without moving focus |
