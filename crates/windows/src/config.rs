use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const CONFIG_DIR: &str = "mdrv-ds";
pub const CONFIG_FILE_NAME: &str = "config.toml";
pub const GAME_CONFIG_FILE_NAME: &str = "mdrv-ds.toml";

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct PsCfg {
    /// "pass" (games see PS) or "swallow" (only mdrv-ds chords see PS).
    pub mode: String,
}

impl Default for PsCfg {
    fn default() -> Self {
        Self {
            mode: "pass".into(),
        }
    }
}

impl PsCfg {
    pub fn swallow(&self) -> bool {
        self.mode.eq_ignore_ascii_case("swallow")
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ChordsCfg {
    /// button name -> action string (`shell:<command>` or `mdrv:mouse-toggle`).
    /// Flattened: the bindings are INLINE keys of the `[chords]` table
    /// (`touchpad = 'mdrv:mouse-toggle'`), not a nested `map = { .. }`.
    #[serde(flatten)]
    pub map: std::collections::BTreeMap<String, String>,
    /// Analog pull (percent) L2/R2 chords fire past; everything else
    /// keeps the same threshold for down vs up.
    pub trigger_threshold: u8,
    /// Keep the virtual-pad chords reader enabled: while a
    /// Moonlight/Sunshine stream is up, the daemon also reads the
    /// ViGEmBus virtual Xbox 360 pad so PS-led chords fire in
    /// streamed games (chords only, no output reaches the pad).
    /// Restart the daemon to apply.
    pub stream: bool,
    /// How long the chord legend popup (GUI) stays up without a new
    /// button press, in milliseconds (clamped 2_000..=60_000 where
    /// used).
    pub legend_ms: u32,
}

impl Default for ChordsCfg {
    fn default() -> Self {
        Self {
            map: Default::default(),
            trigger_threshold: 25,
            stream: true,
            legend_ms: 10_000,
        }
    }
}

impl ChordsCfg {
    /// Accept both `[chords]` inline keys (toml table) and explicit usage.
    pub fn from_table(t: std::collections::BTreeMap<String, String>) -> Self {
        Self {
            map: t,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct InputCfg {
    pub enabled: bool,
    pub inner_dz: f64,
    pub outer_dz: f64,
    pub curve: f64,
}

impl Default for InputCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            inner_dz: 0.08,
            outer_dz: 0.04,
            curve: 1.0,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct CalibrationCfg {
    /// Manual finetune block, 12 u16 ADC values in pad block order:
    /// LL LT RL RT LR LB RR RB LX LY RX RY
    /// (left/right stick L(eft)/T(op)/R(ight)/B(ottom) bounds + centers).
    /// Applied by `calibrate apply`; absent = leave pad untouched.
    pub block: Option<[u16; 12]>,
}

/// Touchpad interaction style for touchpad-as-mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TouchMode {
    /// Laptop-style: finger movement moves the cursor relatively;
    /// surface tap = left click; long physical press = right click;
    /// press + move = drag.
    #[default]
    Relative,
    /// Legacy: the pad surface maps 1:1 onto the desktop.
    Absolute,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DaemonCfg {
    /// Touchpad-as-mouse active area margin in pad pixels (absolute mode).
    pub margin: u16,
    /// Touchpad interaction style (see [TouchMode]).
    pub touch_mode: TouchMode,
    /// Relative-mode gain (pad pixels -> cursor pixels).
    pub touch_sens: f64,
    /// Surface tap shorter than this (ms) = left click.
    pub tap_ms: u64,
    /// Physical touchpad press held this long (ms) = right click.
    pub long_ms: u64,
    /// While a window is pinned (`mdrv:pin`), take the foreground back
    /// from pop-ups. Off = only the top-most style is enforced.
    pub focus_guard: bool,
}

impl Default for DaemonCfg {
    fn default() -> Self {
        Self {
            margin: 24,
            touch_mode: TouchMode::Relative,
            touch_sens: 1.5,
            tap_ms: 200,
            long_ms: 450,
            focus_guard: true,
        }
    }
}

/// Player order ([pads]). `p1` selects which connected pad is player 1
/// by its stable identity (the HID serial, else the transport-stable
/// path instance - `mdrv-ds status` shows it). Empty or unknown =
/// first connected pad. Evaluated per tick: a rewrite (the dashboard's
/// "Make P1") takes effect without reconnecting anything. P1 owns the
/// cursor and lists first everywhere.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct PadsCfg {
    pub p1: String,
    /// Per-pad preferences keyed by stable identity (quoted TOML keys).
    pub pad: std::collections::HashMap<String, PadPadCfg>,
    /// Global lightbar style: `auto` (player colors) or `off` (never
    /// write LEDs).
    pub style: PadStyle,
}

/// Global lightbar style ([pads] style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PadStyle {
    #[default]
    Auto,
    Off,
}

/// Per-pad preferences ([pads.pad."<identity>"]).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct PadPadCfg {
    /// Friendly name shown on the dashboard (empty = default model name).
    pub name: String,
    /// `auto` (player color), `none`/`off` (leave the lightbar alone),
    /// a preset name (`blue`/`red`/`green`/`pink`), or `#rrggbb`.
    pub color: String,
    /// DualSense player/microphone LED brightness 0 (low) ..= 2
    /// (bright). A TOML integer or the digit string the dashboard's
    /// one-line updater stores.
    #[serde(deserialize_with = "de_pad_number")]
    pub brightness: u8,
    /// DualSense player-LED pattern: absent/`auto` follows the player
    /// slot, 0 hides them, 1..=7 pick a fixed pattern.
    #[serde(deserialize_with = "de_pad_pattern")]
    pub pattern: Option<u8>,
}

impl Default for PadPadCfg {
    fn default() -> Self {
        Self {
            name: String::new(),
            color: "auto".into(),
            brightness: 2,
            pattern: None,
        }
    }
}

/// Sony player palette (vivid): P1 blue, P2 red, P3 green, P4 pink.
pub const PLAYER_COLORS: [(u8, u8, u8); 4] = [
    (0x00, 0x00, 0xFF),
    (0xFF, 0x00, 0x00),
    (0x00, 0xFF, 0x00),
    (0x80, 0x00, 0x80),
];

/// Preset names accepted in `[pads.pad] color` (matching the dashboard's
/// Light cycle).
pub fn preset_color(name: &str) -> Option<(u8, u8, u8)> {
    match name.trim().to_ascii_lowercase().as_str() {
        "blue" => Some((0x00, 0x00, 0xFF)),
        "red" => Some((0xFF, 0x00, 0x00)),
        "green" => Some((0x00, 0xFF, 0x00)),
        "pink" => Some((0x80, 0x00, 0x80)),
        "white" => Some((0xFF, 0xFF, 0xFF)),
        _ => None,
    }
}

/// Parses `#rrggbb`.
pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim();
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&h[0..2], 16).ok()?;
    let g = u8::from_str_radix(&h[2..4], 16).ok()?;
    let b = u8::from_str_radix(&h[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Validates a pad identity for use as a TOML table key.
pub fn valid_pad_identity(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 48
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' ' | ':' | '&'))
}

/// Validates a friendly pad name (≤ 24 chars, no control chars/`"`/`\`).
pub fn valid_pad_name(name: &str) -> bool {
    name.chars().count() <= 24
        && !name
            .chars()
            .any(|c| c.is_control() || c == '"' || c == '\\')
}

/// Validates a `[pads.pad] color` value.
pub fn valid_pad_color(color: &str) -> bool {
    let c = color.trim().to_ascii_lowercase();
    c == "auto"
        || c == "none"
        || c == "off"
        || preset_color(&c).is_some()
        || parse_hex_color(&c).is_some()
}

/// Validates a `[pads.pad] brightness` value (0-2).
pub fn valid_pad_brightness(v: &str) -> bool {
    matches!(v.trim(), "0" | "1" | "2")
}

/// Validates a `[pads.pad] pattern` value (`auto`, or 0-7).
pub fn valid_pad_pattern(v: &str) -> bool {
    let v = v.trim();
    v.eq_ignore_ascii_case("auto") || matches!(v.parse::<u8>(), Ok(p) if p <= 7)
}

/// Reads a per-pad number written either as a TOML integer or as the
/// digit string the dashboard's one-line updater stores.
fn de_pad_number<'de, D>(d: D) -> Result<u8, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = de_toml_string(d)?;
    raw.trim()
        .parse::<u8>()
        .map_err(|_| serde::de::Error::custom("expected a number"))
}

/// Reads a per-pad pattern written as a TOML integer or string:
/// `auto`/empty = `None`, digits = the value.
fn de_pad_pattern<'de, D>(d: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = de_toml_string(d)?;
    let t = raw.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    t.parse::<u8>()
        .map(Some)
        .map_err(|_| serde::de::Error::custom("expected auto or a number"))
}

/// Accepts any TOML scalar as its text (integers arrive as digits).
fn de_toml_string<'de, D>(d: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct V;
    impl serde::de::Visitor<'_> for V {
        type Value = String;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a number or a string")
        }
        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<String, E> {
            Ok(v.to_owned())
        }
        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<String, E> {
            Ok(v.to_string())
        }
        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<String, E> {
            Ok(v.to_string())
        }
    }
    d.deserialize_any(V)
}

impl PadsCfg {
    /// Resolved color for `identity`: (r, g, b) to write, `None` to leave
    /// the lightbar alone. `slot` is the 1-based player slot (for auto).
    pub fn resolve_color(&self, identity: &str, slot: usize) -> Option<(u8, u8, u8)> {
        if self.style == PadStyle::Off {
            return None;
        }
        let raw = self
            .pad
            .get(identity)
            .map(|p| p.color.trim().to_ascii_lowercase())
            .unwrap_or_else(|| "auto".into());
        match raw.as_str() {
            "" | "auto" => {
                if (1..=PLAYER_COLORS.len()).contains(&slot) {
                    Some(PLAYER_COLORS[slot - 1])
                } else {
                    None
                }
            }
            "none" | "off" => None,
            other => preset_color(other).or_else(|| parse_hex_color(other)),
        }
    }
}

/// BT audio output route. "auto" (default) follows the physical 3.5 mm
/// jack (daemon-fed detect latch): headset plugged -> jack, else the
/// internal speaker. "jack"/"speaker" force a fixed route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Route {
    #[default]
    Auto,
    Jack,
    Speaker,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct BtCfg {
    /// Experimental: stream system audio (CABLE Output capture) to the pad
    /// over Bluetooth as 0x36 reports. Keep false unless testing.
    pub audio: bool,
    /// Output route for the BT audio stream (see [Route]).
    pub route: Route,
    /// Headphone/speaker volume percent (mapped through `curve`).
    pub volume: u8,
    /// Volume-curve semantics for `volume` (same values as `[usb] curve`;
    /// default perceptual).
    pub curve: VolumeCurve,
    /// Opus CBR bitrate; multiples of 800, max 160000.
    pub bitrate: i32,
    /// Use 0xFE in the 0x36 control TLV — suppresses the mic uplink and
    /// the per-report echo frames that flood HID readers over BTHENUM.
    pub no_mic: bool,
    /// Derive REAL haptics from the game's RL/RR channels via process
    /// loopback of ffxvi.exe (requires the game's quad stream — set the
    /// 4-channel "CABLE In 16ch" endpoint as the Windows default output
    /// and launch the game AFTER that). Stereo fallback sends no haptics.
    pub haptics: bool,
    /// Haptics PCM gain (1.0 = direct RL/RR average into s8).
    pub haptic_gain: f32,
    /// Forward the game's music to an external render endpoint whenever
    /// the pad's jack is EMPTY (pad speaker would otherwise play it);
    /// with the jack plugged, music returns to the headset. Haptics
    /// always stay on the pad. Daemon restart to toggle.
    pub forward: bool,
    /// Friendly-name substring of the forward endpoint (e.g. "JA11");
    /// empty = Windows default render device.
    pub forward_device: String,
    /// Forward render endpoint buffer in milliseconds — this IS the fixed
    /// music delay (the buffer is pre-filled at start). Lower = less
    /// delay, higher underrun risk under load. 40 default; 20-25 works on
    /// most USB DACs. Applies at sink (re)start.
    pub forward_buffer_ms: u32,
}

impl Default for BtCfg {
    fn default() -> Self {
        Self {
            audio: false,
            route: Route::Auto,
            volume: 100,
            curve: VolumeCurve::Perceptual,
            bitrate: 160_000,
            no_mic: true,
            haptics: true,
            haptic_gain: 1.0,
            forward: false,
            forward_device: String::new(),
            forward_buffer_ms: 40,
        }
    }
}

/// Volume-curve semantics for the pad's amp bytes: the byte is linear in
/// attenuation while perceived loudness is roughly a cube law (byte 50/100
/// sounds like ~10-12%), so "percent" inputs get a cbrt mapping by default.
/// Note the Windows endpoint (mixer) volume stacks multiplicatively on top
/// of this byte — keep the mixer at 100% and tune here (or vice versa).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VolumeCurve {
    Linear,
    #[default]
    Perceptual,
}

/// Map a user-facing volume percent to the amp byte under a curve.
/// Perceptual: byte = round(127 * cbrt(pct/100)) — 50 -> 101, 25 -> 80,
/// 100 -> 127 (the register's true max, matching mixer 100%).
pub fn vol_byte(pct: u8, curve: VolumeCurve) -> u8 {
    match curve {
        VolumeCurve::Linear => pct.min(0x7F),
        VolumeCurve::Perceptual => {
            let p = f64::from(pct.min(100)) / 100.0;
            (127.0 * p.cbrt()).round() as u8
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct UsbCfg {
    /// Main-audio volume over USB, in percent of perceived loudness
    /// (mapped through `curve`): scales the audible FL/FR pair via the HID
    /// headphone/speaker volume bytes. The RL/RR haptic pair is NOT
    /// affected — separate transducers with their own amp path — so
    /// haptics always stay at 100%.
    pub volume: u8,
    /// How `volume` maps to the amp byte: "perceptual" (default — 50
    /// really sounds like half) or "linear" (raw byte semantics).
    pub curve: VolumeCurve,
    /// Output route over USB (see [Route]); "auto" (default) follows the
    /// physical 3.5 mm jack. The shim's sticky-path rewrite honors the
    /// same value (game-dir config wins there).
    pub route: Route,
    /// USB-forward render buffer in milliseconds (the fixed music delay
    /// on the USB path; the BT path uses [bt] forward_buffer_ms). Lower =
    /// less delay, higher underrun risk.
    pub forward_buffer_ms: u32,
}

impl Default for UsbCfg {
    fn default() -> Self {
        Self {
            volume: 100,
            curve: VolumeCurve::Perceptual,
            route: Route::Auto,
            forward_buffer_ms: 25,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    pub ps: PsCfg,
    pub chords: ChordsCfg,
    pub input: InputCfg,
    pub calibration: CalibrationCfg,
    pub daemon: DaemonCfg,
    pub bt: BtCfg,
    pub usb: UsbCfg,
    pub capture: CaptureCfg,
    pub launcher: LauncherCfg,
    pub pads: PadsCfg,
    pub gui: GuiCfg,
    pub notify: NotifyCfg,
}

/// Which state-change popups the daemon pushes to the dashboard
/// ([notify]). Position and opacity come from [capture].toast_pos /
/// toast_opacity (the popup shares the shot toast's corner).
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(default)]
pub struct NotifyCfg {
    /// Master switch for every notice below.
    pub enabled: bool,
    /// PS + R3 touchpad-as-mouse on/off.
    pub mouse: bool,
    /// Always-on-top pin/unpin (Square chord).
    pub pin: bool,
    /// Launcher started / failed.
    pub launcher: bool,
    /// DanteTL overlay/capture commands sent or unreachable.
    pub dante: bool,
    /// A pad connected.
    pub pad_connect: bool,
    /// A pad disconnected or was ignored.
    pub pad_disconnect: bool,
    /// Low-battery warning (once per dip below `battery_low`).
    pub pad_battery: bool,
    /// Low-battery warning threshold, percent (1-100).
    pub battery_low: u8,
    /// How long a notice stays fully visible, milliseconds (600-10000).
    pub hold_ms: u32,
}

impl Default for NotifyCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            mouse: true,
            pin: true,
            launcher: true,
            dante: true,
            pad_connect: true,
            pad_disconnect: true,
            pad_battery: true,
            battery_low: 20,
            hold_ms: 2400,
        }
    }
}

/// The fullscreen game launcher ([launcher]). Summoned by a chord
/// (`options = 'mdrv:launcher'` under [chords]); while it is open the
/// daemon's nav bridge drives it with the pad.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct LauncherCfg {
    /// Full path to the launcher exe. Empty = search: the daemon's
    /// folder, then %LOCALAPPDATA%\mdrv-ds.
    pub exe: String,
    /// The launcher crossfades game art behind its covers; how long
    /// that fade runs, in milliseconds (0: swap instantly).
    pub bg_fade_ms: u32,
    /// Nav hold-repeat: ms a D-pad direction must stay held before
    /// repeats begin (xset-style, like chord repeats).
    pub delay_ms: u32,
    /// Nav hold-repeat period in milliseconds.
    pub repeat_ms: u32,
    /// Left-stick nav: fraction of full deflection that counts as a
    /// direction (0.0–1.0; the D-pad always navigates).
    pub stick_threshold: f32,
}

impl Default for LauncherCfg {
    fn default() -> Self {
        Self {
            exe: String::new(),
            bg_fade_ms: 300,
            delay_ms: 400,
            repeat_ms: 110,
            stick_threshold: 0.5,
        }
    }
}

/// Share-button screenshot options ([capture]).
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CaptureCfg {
    /// Save folder for Share-button screenshots. Empty = the Windows
    /// default, %USERPROFILE%\Pictures\Screenshots (created on demand).
    pub dir: String,
    /// Play the synthesized camera shutter click after a shot
    /// (winmm PlaySoundW, default output device).
    pub sound: bool,
    /// Override the synthesized click with your own wav (full path).
    pub sound_file: String,
    /// Shot toast opacity, percent (the GUI holds the card at this
    /// opacity, then fades it out; 50 gives the PS5 feel).
    pub toast_opacity: u8,
    /// Where the shot toast shows: "top"|"bottom" x "left"|"center"|
    /// "right", e.g. "top-left", "bottom-center". Junk = "top-left".
    pub toast_pos: String,
}

impl Default for CaptureCfg {
    fn default() -> Self {
        Self {
            dir: String::new(),
            sound: true,
            sound_file: String::new(),
            toast_opacity: 50,
            toast_pos: "top-left".into(),
        }
    }
}

/// Dashboard preferences ([gui]). The GUI reads these itself; the daemon
/// only keeps them in the default config so they are documented.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct GuiCfg {
    /// PlayStation-style confirm: Circle selects and Cross goes back.
    /// On by default (the Asian layout); false is the Xbox layout
    /// (Cross selects, Circle goes back). The keyboard never swaps:
    /// Enter always confirms and Esc always goes back.
    pub circle_confirm: bool,
}

impl Default for GuiCfg {
    fn default() -> Self {
        Self {
            circle_confirm: true,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> std::io::Result<Settings> {
        let raw = std::fs::read_to_string(path)?;
        let s: Settings = toml::from_str(&raw)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        Ok(s)
    }

    pub fn load_or_default(path: &Path) -> Settings {
        Self::load(path).unwrap_or_default()
    }
}

/// The config directory: `%USERPROFILE%\.config\mdrv-ds` on Windows,
/// `$XDG_CONFIG_HOME/mdrv-ds` on Linux — the same relative path on both
/// (synced dotfiles work unchanged). Created on demand.
pub fn config_dir() -> PathBuf {
    let root = if cfg!(target_os = "windows") {
        std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".config"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
    .unwrap_or_else(|| PathBuf::from(".config"));
    let dir = root.join(CONFIG_DIR);
    std::fs::create_dir_all(&dir).ok();
    dir
}

/// Where the daemon reads its `config.toml`: the `.config\mdrv-ds`
/// directory (`config_dir`), falling back to a config left at
/// `%APPDATA%\mdrv-ds` — the standalone Windows layout — while the new
/// file is absent, so an installed tree keeps working across the move.
pub fn home_config_path() -> PathBuf {
    let modern = config_dir().join(CONFIG_FILE_NAME);
    if modern.exists() {
        return modern;
    }
    if let Some(base) = std::env::var_os("APPDATA") {
        let legacy = PathBuf::from(base).join(CONFIG_DIR).join(CONFIG_FILE_NAME);
        if legacy.exists() {
            return legacy;
        }
    }
    modern
}

/// Resolution order for the in-game shim: game-dir mdrv-ds.toml override,
/// then the home config, then defaults.
pub fn resolve_for_shim(exe_dir: &Path) -> (PathBuf, Settings) {
    let game = exe_dir.join(GAME_CONFIG_FILE_NAME);
    if game.exists() {
        let s = Settings::load_or_default(&game);
        return (game, s);
    }
    let home = home_config_path();
    let s = Settings::load_or_default(&home);
    (home, s)
}

pub const DEFAULT_CONFIG: &str = r#"# mdrv-ds configuration
# Copy to %USERPROFILE%\.config\mdrv-ds\config.toml
#
# Chords: hold PS, press a bound button -> action. The chord button press
# (and PS, in swallow mode) is masked from the game's report copy until
# PS is released, so FF16 never sees them.
# Apply changes by restarting the game (shim) / the daemon.

[ps]
# "pass" (default) = games see PS presses; "swallow" = PS bit stripped —
# only mdrv-ds chords see the PS button.
mode = 'pass'

[chords]
# Button names: south|cross, east|circle, west|square, north|triangle,
#   l1, r1, l3, r3, l2, r2 (analog), share|create, options|start,
#   touchpad
# 'trigger_threshold' = percent of full L2/R2 pull a chord needs
#   (default 25). Volume actions 'mdrv:vol-up'/'mdrv:vol-down' repeat
#   while held; any action can carry an explicit '@delay/repeat' (ms),
#   e.g. 'mdrv:vol-down@300/120'.
# Actions: 'shell:<command>' runs via powershell; 'mdrv:mouse-toggle'
#   toggles touchpad-as-mouse; 'mdrv:shot' = daemon captures the whole
#   screen itself (PNG + shutter + GUI card). Built-in key combos (the
#   daemon sends them): 'mdrv:snip' = Win+Shift+S snip, 'mdrv:shot-full'
#   = Win+PrtScn (saved to Pictures\Screenshots), 'mdrv:clip-save' =
#   Game Bar save last 30 s, 'mdrv:rec' = toggle recording,
#   'mdrv:gamebar', 'mdrv:vol-up'/'mdrv:vol-down'/'mdrv:mute',
#   'mdrv:play', 'mdrv:next'/'mdrv:prev', 'mdrv:desktop',
#   'mdrv:task-view', 'mdrv:vd-left'/'mdrv:vd-right' (virtual desktops).
#   'mdrv:dantetl-overlay'/'mdrv:dantetl-capture' drive the DanteTL
#   overlay app directly over its local pipe (no keyboard needed).
#   'mdrv:keyboard' toggles the GUI's on-screen keyboard window (the
#   right stick moves it while it is open).
#   Any other combo: 'keys:<mods>+<key>', e.g. 'keys:win+alt+g'. Key
#   names: win ctrl shift alt tab enter esc space del ins home end pgup
#   pgdn arrows prtsc volup voldown mute play next prev stop f1..f24,
#   single letters/digits, or hex 0xNN. Last part = tapped key.
# Examples:
# share = 'mdrv:shot'
# touchpad = 'mdrv:mouse-toggle'
# r3 = 'mdrv:mouse-toggle'
# options = 'mdrv:launcher'   (PS+Options opens the game launcher)
# r3 = 'mdrv:keyboard'  # toggle the on-screen keyboard (right stick moves it)
# 'stream' = also read the virtual Xbox 360 pad ViGEmBus creates while
#   a Moonlight/Sunshine stream is up, so PS-led chords work in
#   streamed games (chords only: no LEDs, no rumble; the game never
#   sees us). Default on. Restart the daemon to apply.
# stream = true
# legend_ms = 10000   # chord legend: auto-close after this long without a button press

[launcher]
# The fullscreen game launcher. While it is open the daemon drives it
# with the pad: D-pad = arrows (hold-to-repeat below), cross = Enter,
# circle = Escape. 'exe' empty = search the daemon's folder, then
# %LOCALAPPDATA%\mdrv-ds.
exe = ''
# How long the launcher crossfades game art behind the covers,
# in milliseconds (0: swap instantly).
bg_fade_ms = 300
delay_ms = 400
repeat_ms = 110
# stick_threshold = 0.5   (left-stick slant counted as a direction,
#                          0.0–1.0 of full deflection)

[capture]
# Share-button (PS5-style) screenshots: the daemon captures the whole
# virtual desktop itself and saves a PNG. 'dir' empty = the Windows
# default %USERPROFILE%\Pictures\Screenshots. 'sound' plays a
# synthesized camera shutter click on the default output device;
# 'sound_file' swaps in your own wav (full path). 'toast_opacity' is
# how opaque the GUI's shot card stays (percent, 0-100; 50 feels like
# the PS5). 'toast_pos' places the card: top|bottom x left|center|
# right, e.g. 'top-left', 'bottom-center'.
dir = ''
sound = true
sound_file = ''
toast_opacity = 50
toast_pos = 'top-left'

[pads]
# Player 1 identity (stable pad id shown on the dashboard). Empty or
# unknown = first connected pad.
p1 = ''
# Lightbar style: 'auto' (Sony player colors) or 'off' (never write LEDs).
style = 'auto'

# Per-pad preferences live in [pads.pad."<identity>"] tables:
#   [pads.pad."a453854cdafd"]
#   name = 'Couch'
#   color = 'auto'        # 'auto' | 'none' | 'blue' | 'red' | 'green' | 'pink' | '#rrggbb'
#   brightness = 2        # DualSense small LEDs: 0 low, 2 bright
#   pattern = 'auto'      # DualSense player LEDs: 'auto' | 0 (off) | 1-7

[gui]
# The dashboard's and launcher's pad layout. 'circle_confirm = true'
# (default) is the PlayStation / Asian layout: Circle (○) selects,
# Cross (✕) goes back - in the dashboard and in the launcher grid.
# false is the Xbox layout: Cross selects, Circle goes back. The
# keyboard never swaps (Enter confirms, Esc goes back). Also a toggle
# on the dashboard's System screen.
circle_confirm = true

[notify]
# State-change popups (a small card at the [capture].toast_pos corner,
# with the [capture].toast_opacity opacity). 'enabled' is the master
# switch; each event below can be turned off on its own. Position and
# opacity are shared with the shot toast. Every toggle is also on the
# dashboard's System -> Notifications pages.
enabled = true
mouse = true            # PS + R3 touchpad mouse on/off
pin = true              # always-on-top pin / unpin
launcher = true         # launcher opened or failed
dante = true            # DanteTL overlay / capture commands
pad_connect = true      # a pad connected
pad_disconnect = true   # a pad disconnected or was ignored
pad_battery = true      # low battery warning
battery_low = 20        # low battery threshold, percent (1-100)
hold_ms = 2400          # how long the card stays visible (600-10000)

[input]
# Radial stick dead zone applied by the in-game shim (fractions of throw).
# Firmware-level alternative: [calibration] block via `calibrate apply`.
enabled = true
inner_dz = 0.08
outer_dz = 0.04
curve = 1.0

[calibration]
# Firmware-level stick calibration (DualSense NVS finetune block, 12 u16).
# Block order: LL LT RL RT LR LB RR RB LX LY RX RY
#   left stick:  LL(left) LT(top) LR(right) LB(bottom) LX(center) LY(center)
#   right stick: RL RT RR RB RX RY
# Dump the live block first:  mdrv-ds calibrate dump
# Apply this block:           mdrv-ds calibrate apply
# Restore a dumped backup:    mdrv-ds calibrate restore
# Native guided recalibration: mdrv-ds calibrate native center|range
# block = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]

[daemon]
# Touchpad-as-mouse active-area margin (pad pixels, pad is 1920x1080).
margin = 24

[bt]
# EXPERIMENTAL (validated once, end-to-end): stream system audio to the
# pad over Bluetooth (WASAPI CABLE Output capture -> resample 45k ->
# Opus CBR -> 0x36 reports). Requires VB-CABLE as the default output.
# Keep audio = false unless testing: killing the daemon mid-stream can
# wedge the pad until it is power-cycled (PS ~10 s).
audio = false
jack = true
volume = 100
bitrate = 160000
"#;

pub fn write_default_config(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, DEFAULT_CONFIG)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vol_byte_perceptual() {
        assert_eq!(vol_byte(0, VolumeCurve::Perceptual), 0);
        assert_eq!(vol_byte(100, VolumeCurve::Perceptual), 127);
        assert_eq!(vol_byte(50, VolumeCurve::Perceptual), 101);
        assert_eq!(vol_byte(25, VolumeCurve::Perceptual), 80);
        assert_eq!(vol_byte(75, VolumeCurve::Perceptual), 115);
        assert_eq!(vol_byte(200, VolumeCurve::Perceptual), 127); // clamped
    }

    #[test]
    fn vol_byte_linear() {
        assert_eq!(vol_byte(50, VolumeCurve::Linear), 50);
        assert_eq!(vol_byte(100, VolumeCurve::Linear), 100);
        assert_eq!(vol_byte(200, VolumeCurve::Linear), 0x7F); // clamped
    }

    #[test]
    fn config_parses_curve() {
        let s: Settings = toml::from_str("[usb]\nvolume = 50\ncurve = 'linear'").unwrap();
        assert_eq!(s.usb.volume, 50);
        assert_eq!(s.usb.curve, VolumeCurve::Linear);
        let d: Settings = toml::from_str("").unwrap();
        assert_eq!(d.usb.curve, VolumeCurve::Perceptual);
        assert_eq!(d.bt.curve, VolumeCurve::Perceptual);
    }

    #[test]
    fn chords_flatten_inline_keys() {
        // regression: without #[serde(flatten)] the inline bindings were
        // silently ignored (unknown fields) and the map defaulted EMPTY —
        // "chords: 0" with valid-looking configs
        let s: Settings =
            toml::from_str("[chords]\ntouchpad = 'mdrv:mouse-toggle'\nr3 = 'mdrv:mouse-toggle'\n")
                .unwrap();
        assert_eq!(s.chords.map.len(), 2, "inline bindings must be captured");
        assert_eq!(s.chords.map.get("r3").unwrap(), "mdrv:mouse-toggle");
        let e: Settings = toml::from_str("").unwrap();
        assert!(e.chords.map.is_empty());
    }

    #[test]
    fn chords_stream_reader_flag_defaults_on() {
        let d: Settings = toml::from_str("").unwrap();
        assert!(d.chords.stream);
        let s: Settings =
            toml::from_str("[chords]\nstream = false\nr3 = 'mdrv:mouse-toggle'\n").unwrap();
        assert!(!s.chords.stream);
        // The knob is a named field, so it must not leak into the
        // flattened binding map (an entry there would be parsed as a
        // chord button name and silently dropped).
        assert!(!s.chords.map.contains_key("stream"));
        assert_eq!(s.chords.map.len(), 1);
    }

    #[test]
    fn chords_legend_ms_defaults_and_overrides() {
        let d: Settings = toml::from_str("").unwrap();
        assert_eq!(d.chords.legend_ms, 10_000);
        let s: Settings =
            toml::from_str("[chords]\nlegend_ms = 3000\nr3 = 'mdrv:mouse-toggle'\n").unwrap();
        assert_eq!(s.chords.legend_ms, 3000);
        // Named field, so it must not leak into the flattened binding
        // map (an entry there would parse as a chord button name and
        // silently drop).
        assert!(!s.chords.map.contains_key("legend_ms"));
        assert_eq!(s.chords.map.len(), 1);
    }

    #[test]
    fn pads_cfg_parses_per_pad_tables_and_resolves_colors() {
        let s: Settings = toml::from_str(
            "[pads]\np1 = 'abc'\nstyle = 'auto'\n\n[pads.pad.\"abc\"]\nname = 'Couch'\ncolor = 'pink'\n\n[pads.pad.\"def\"]\ncolor = '#102030'\n",
        )
        .unwrap();
        assert_eq!(s.pads.p1, "abc");
        assert_eq!(s.pads.pad["abc"].name, "Couch");
        assert_eq!(s.pads.resolve_color("abc", 1), Some((0x80, 0, 0x80)));
        assert_eq!(s.pads.resolve_color("def", 2), Some((0x10, 0x20, 0x30)));
        // Unknown pad follows the player slot.
        assert_eq!(s.pads.resolve_color("xyz", 2), Some((0xFF, 0, 0)));
        assert_eq!(s.pads.resolve_color("xyz", 9), None);
        let off: Settings = toml::from_str("[pads]\nstyle = 'off'").unwrap();
        assert_eq!(off.pads.resolve_color("abc", 1), None);
        let none: Settings = toml::from_str("[pads.pad.\"abc\"]\ncolor = 'none'").unwrap();
        assert_eq!(none.pads.resolve_color("abc", 1), None);
        assert_eq!(preset_color("blue"), Some((0, 0, 0xFF)));
        assert!(valid_pad_identity("aa:bb cc&dd"));
        assert!(!valid_pad_identity("bad\nid"));
        assert!(valid_pad_name("Couch"));
        assert!(!valid_pad_name("bad\"name"));
        assert!(!valid_pad_name(&"x".repeat(25)));
        assert!(valid_pad_color("auto"));
        assert!(valid_pad_color("#00ffAA"));
        assert!(!valid_pad_color("purple"));
    }

    #[test]
    fn pad_brightness_and_pattern_parse_lax_and_strict() {
        let int: PadPadCfg = toml::from_str("brightness = 1\npattern = 3").unwrap();
        assert_eq!((int.brightness, int.pattern), (1, Some(3)));
        let quoted: PadPadCfg = toml::from_str("brightness = '2'\npattern = 'auto'").unwrap();
        assert_eq!((quoted.brightness, quoted.pattern), (2, None));
        let none: PadPadCfg = toml::from_str("color = 'pink'").unwrap();
        assert_eq!(none.brightness, 2);
        assert_eq!(none.pattern, None);
        assert!(valid_pad_brightness("1"));
        assert!(!valid_pad_brightness("3"));
        assert!(!valid_pad_brightness("x"));
        assert!(valid_pad_pattern("auto"));
        assert!(valid_pad_pattern("7"));
        assert!(!valid_pad_pattern("8"));
        assert!(!valid_pad_pattern(""));
        assert!(!valid_pad_pattern("bright"));
    }

    #[test]
    fn notify_cfg_defaults_and_overrides() {
        let d: Settings = toml::from_str("").unwrap();
        assert!(d.notify.enabled);
        assert!(d.notify.mouse);
        assert!(d.notify.pin);
        assert!(d.notify.launcher);
        assert!(d.notify.dante);
        assert!(d.notify.pad_connect);
        assert!(d.notify.pad_disconnect);
        assert!(d.notify.pad_battery);
        assert_eq!(d.notify.battery_low, 20);
        assert_eq!(d.notify.hold_ms, 2400);
        let s: Settings = toml::from_str(
            "[notify]\nenabled = false\nmouse = false\nbattery_low = 15\nhold_ms = 3000\n",
        )
        .unwrap();
        assert!(!s.notify.enabled);
        assert!(!s.notify.mouse);
        assert!(s.notify.pin);
        assert_eq!(s.notify.battery_low, 15);
        assert_eq!(s.notify.hold_ms, 3000);
    }
}
