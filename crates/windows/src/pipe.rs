//! Named-pipe control/status server (`\\.\pipe\mdrv-ds`), JSON-line
//! protocol v1. The GUI (mdrv-ds-gui) connects as a client.
//!
//! Design notes:
//! - Blocking pipe instances (thread per client session); no tokio.
//! - The daemon pushes a status snapshot on change (version counter);
//!   clients can also ask (`get-status`).
//! - `reload` re-reads config.toml, diffs it against the running config
//!   and reports honest `applied` / `pending` key lists: knobs re-read
//!   per cycle by the routing loop / BT sink land within ~2 s; changed
//!   structural knobs (devices, buffers, bitrate, chords, touch) come
//!   back in `pending` and only take effect on a daemon restart.
//! - Log lines land in a global ring (cap 200) via `logln`, so the GUI
//!   shows the same lines daemon.log gets.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

pub const PIPE_NAME: &str = "\\\\.\\pipe\\mdrv-ds";
pub const PROTO: u32 = 2;
const LOG_CAP: usize = 200;
const INSTANCES: u32 = 8;

// ---------------------------------------------------------------- status

/// One connected pad, in player order (P1 first). Part of the status
/// object; additive for older GUIs (serde default on the vector).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PadSnapshot {
    /// Stable pad identity (HID serial, else path instance).
    pub identity: String,
    /// "dualsense" | "dualshock4"
    pub model: String,
    /// "usb" | "bt"
    pub transport: String,
    /// Battery level 0-100, if reported.
    pub battery: Option<u8>,
    /// Charge state string when `battery` is set.
    pub charging: Option<String>,
    /// True for player 1 (the cursor owner).
    pub p1: bool,
    /// Friendly name from `[pads.pad."<id>"] name` ("" = default).
    #[serde(default)]
    pub name: String,
    /// Lightbar preference from config: "" (auto/none), a preset name
    /// (`blue`/`red`/`green`/`pink`), or `#rrggbb`.
    #[serde(default)]
    pub color: String,
    /// True while the pad is in the runtime ignore set (not live).
    #[serde(default)]
    pub ignored: bool,
    /// True while an identify pulse is running.
    #[serde(default)]
    pub identifying: bool,
    /// LED brightness 0-2 from config (DualSense small LEDs); absent on
    /// older daemons.
    #[serde(default)]
    pub brightness: Option<u8>,
    /// Player-LED pattern: -1 = auto (follow the player slot), 0-7 =
    /// explicit; absent on older daemons.
    #[serde(default)]
    pub pattern: Option<i8>,
}

/// Live snapshot of everything the GUI dashboard shows. Serialized as
/// the `status` object of a `status` event. `Deserialize` exists for
/// the compat tests (older daemons push fewer fields); the daemon is
/// the only wire sender.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Status {
    pub pad: bool,
    /// "bt" | "usb" | "" (no pad)
    pub transport: String,
    /// Model of the tracked pad: "dualsense" | "dualshock4" | "" (no
    /// pad). Additive field: older GUIs ignore it (serde default).
    #[serde(default)]
    pub model: String,
    pub jack: bool,
    /// Effective BT route name: "auto" | "jack" | "speaker"
    pub route: String,
    pub bt_volume: u8,
    pub usb_volume: u8,
    pub forward: bool,
    pub forward_device: String,
    pub haptics: bool,
    pub haptic_gain: f32,
    /// true when config.toml parsed cleanly at the last poll
    pub config_valid: bool,
    /// Parse error text when `config_valid` is false, else empty.
    #[serde(default)]
    pub config_error: String,
    /// Battery level 0-100 as last reported by the pad, if any.
    #[serde(default)]
    pub battery: Option<u8>,
    /// Charge state string when `battery` is set ("charging", ...).
    #[serde(default)]
    pub charging: Option<String>,
    /// Touchpad-as-mouse style: "relative" | "absolute" (applies live).
    #[serde(default)]
    pub touch_mode: String,
    /// Sequence number of the last Share-button screenshot (0 = none).
    /// The GUI watches this to pop the PS5-style corner card once.
    #[serde(default)]
    pub shot_seq: u64,
    /// Saved PNG path for that shot, empty on failure.
    #[serde(default)]
    pub shot_path: String,
    /// Error text on failure, empty on success.
    #[serde(default)]
    pub shot_err: String,
    /// Sequence number of the last master-volume change (0 = none yet).
    /// Bumped on every step, including no-op steps at the boundary, so
    /// the GUI's volume card appears even when the percent does not move.
    #[serde(default)]
    pub volume_seq: u64,
    /// Master speaker volume, percent 0-100.
    #[serde(default)]
    pub volume: u8,
    /// Master mute state.
    #[serde(default)]
    pub muted: bool,
    /// Connected pads in player order (P1 first). Additive field:
    /// older GUIs ignore it (serde default).
    #[serde(default)]
    pub pads: Vec<PadSnapshot>,
    /// Runtime-ignored pad identities (soft-disconnected USB pads).
    #[serde(default)]
    pub ignored_pads: Vec<String>,
    /// Daemon capabilities the dashboard can rely on (e.g. "pad").
    #[serde(default)]
    pub caps: Vec<String>,
    /// True while the daemon's logon scheduled task is registered.
    #[serde(default)]
    pub autostart: bool,
    /// True while the GUI's logon scheduled task is registered.
    #[serde(default)]
    pub autostart_gui: bool,
}

#[derive(Serialize, Clone)]
pub struct ReloadReport {
    pub ok: bool,
    /// knobs that changed and apply live within ~2 s of the reload
    pub applied: Vec<&'static str>,
    /// knobs that changed but only take effect on a daemon restart
    #[serde(default)]
    pub pending: Vec<&'static str>,
    /// parse error text when ok == false
    pub error: String,
}

/// Shared between the daemon's pollers and the pipe server threads.
pub struct Shared {
    status: Mutex<Status>,
    version: AtomicU64,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            status: Mutex::new(Status {
                pad: false,
                transport: String::new(),
                model: String::new(),
                jack: false,
                route: String::new(),
                bt_volume: 0,
                usb_volume: 0,
                forward: false,
                forward_device: String::new(),
                haptics: false,
                haptic_gain: 1.0,
                config_valid: true,
                config_error: String::new(),
                battery: None,
                charging: None,
                touch_mode: String::new(),
                shot_seq: 0,
                shot_path: String::new(),
                shot_err: String::new(),
                volume_seq: 0,
                volume: 0,
                muted: false,
                pads: Vec::new(),
                ignored_pads: Vec::new(),
                caps: Vec::new(),
                autostart: false,
                autostart_gui: false,
            }),
            version: AtomicU64::new(0),
        }
    }
}

impl Shared {
    pub fn set_status(&self, s: Status) {
        let mut cur = self.status.lock().unwrap();
        if *cur != s {
            *cur = s;
            self.version.fetch_add(1, Ordering::Relaxed);
        }
    }
    /// Clone of the last snapshot.
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
    fn snapshot(&self) -> (Status, u64) {
        (
            self.status.lock().unwrap().clone(),
            self.version.load(Ordering::Relaxed),
        )
    }
}

// ------------------------------------------------------------- log ring

static LOG_RING: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Sample counter for the pad enumeration (every third status tick,
/// used only when no reader threads have registered pads).
static PAD_TICKS: AtomicUsize = AtomicUsize::new(0);
/// Last enumeration sample `(present, transport, model)` for the
/// fallback path (no live registry - verbs, tests).
static PAD_CACHE: Mutex<Option<(bool, String, String)>> = Mutex::new(None);

// ---------------------------------------------------------- pad registry

/// A live pad as seen by the daemon's per-pad reader threads.
#[derive(Clone)]
pub struct PadLive {
    pub identity: String,
    pub model: &'static str,
    pub transport: &'static str,
    pub battery: Option<(u8, crate::buttons::Charge)>,
    /// Low-battery warning already shown for the current dip.
    pub low_warned: bool,
}

/// Live pads in connection order. The readers register on connect and
/// remove themselves on loss; player order is derived from this list
/// plus [pads].p1 (see [`collect_status`], [`cursor_owner`]).
static PADS: Mutex<Vec<PadLive>> = Mutex::new(Vec::new());

/// Runtime-ignored pad identities (soft-disconnected USB pads). Not
/// persisted: enumeration skips them until `pad-enable` or restart.
static IGNORED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// True when `identity` is in the runtime ignore set.
pub fn is_ignored(identity: &str) -> bool {
    IGNORED.lock().unwrap().iter().any(|x| x == identity)
}

/// Adds an identity to the runtime ignore set.
pub fn add_ignored(identity: &str) {
    let mut r = IGNORED.lock().unwrap();
    if !r.iter().any(|x| x == identity) {
        r.push(identity.to_owned());
    }
}

/// Removes an identity from the runtime ignore set.
pub fn remove_ignored(identity: &str) -> bool {
    let mut r = IGNORED.lock().unwrap();
    let n = r.len();
    r.retain(|x| x != identity);
    r.len() != n
}

/// Snapshot of the runtime ignore set.
pub fn ignored_list() -> Vec<String> {
    IGNORED.lock().unwrap().clone()
}

/// Per-pad control channel (wire `pad-*` commands). The reader thread
/// owns the disconnect action; identify/rumble run on worker threads
/// through the shared writer mutex.
pub struct PadCtl {
    pub identity: String,
    pub model: crate::pad::PadModel,
    pub transport: crate::bt::Transport,
    pub output_len: usize,
    pub feature_len: usize,
    pub writer: Mutex<crate::bt::PadWriter>,
    pub req: Mutex<Vec<PdVerb>>,
    pub disconnect: std::sync::atomic::AtomicBool,
    pub identifying: std::sync::atomic::AtomicBool,
    /// Set when a verb disturbed the lightbar so the reader tick
    /// re-applies the resolved style.
    pub dirty: std::sync::atomic::AtomicBool,
    /// Last RGB applied by the reader (used to zero rumble cleanly).
    pub rgb: Mutex<(u8, u8, u8)>,
}

/// A queued per-pad verb.
#[derive(Debug, Clone, Copy)]
pub enum PdVerb {
    Identify,
    Rumble { weak: u8, strong: u8 },
}

impl PadCtl {
    pub fn open(
        identity: &str,
        model: crate::pad::PadModel,
        transport: crate::bt::Transport,
        path: &str,
        output_len: usize,
        feature_len: usize,
    ) -> std::io::Result<Arc<PadCtl>> {
        let writer = crate::bt::PadWriter::open(path, output_len)?;
        Ok(Arc::new(PadCtl {
            identity: identity.to_owned(),
            model,
            transport,
            output_len,
            feature_len,
            writer: Mutex::new(writer),
            req: Mutex::new(Vec::new()),
            disconnect: std::sync::atomic::AtomicBool::new(false),
            identifying: std::sync::atomic::AtomicBool::new(false),
            dirty: std::sync::atomic::AtomicBool::new(false),
            rgb: Mutex::new((0, 0, 0)),
        }))
    }

    pub fn enqueue(&self, v: PdVerb) {
        if matches!(v, PdVerb::Identify) {
            self.identifying
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.req.lock().unwrap().push(v);
    }

    /// Pops queued identify/rumble verbs (disconnect stays separate).
    pub fn take_verbs(&self) -> Vec<PdVerb> {
        std::mem::take(&mut *self.req.lock().unwrap())
    }

    pub fn take_disconnect(&self) -> bool {
        self.disconnect
            .swap(false, std::sync::atomic::Ordering::Relaxed)
    }
}

/// Registered per-pad controls (beside [`PADS`]).
static PAD_CTLS: Mutex<Vec<Arc<PadCtl>>> = Mutex::new(Vec::new());

pub fn register_pad_ctl(ctl: Arc<PadCtl>) {
    let mut r = PAD_CTLS.lock().unwrap();
    r.retain(|c| c.identity != ctl.identity);
    r.push(ctl);
}

pub fn unregister_pad_ctl(identity: &str) {
    PAD_CTLS.lock().unwrap().retain(|c| c.identity != identity);
}

pub fn pad_ctl(identity: &str) -> Option<Arc<PadCtl>> {
    PAD_CTLS
        .lock()
        .unwrap()
        .iter()
        .find(|c| c.identity == identity)
        .cloned()
}

/// True while an identify pulse is active on `identity`.
pub fn pad_identifying(identity: &str) -> bool {
    pad_ctl(identity)
        .map(|c| c.identifying.load(std::sync::atomic::Ordering::Relaxed))
        .unwrap_or(false)
}

/// Runs an identify or rumble verb on a worker thread. Disconnect is
/// handled by the pad's reader thread.
pub fn run_pad_verb(ctl: Arc<PadCtl>, verb: PdVerb) {
    match verb {
        PdVerb::Identify => {
            let rgb = *ctl.rgb.lock().unwrap();
            let rgb = if rgb == (0, 0, 0) {
                (255, 255, 255)
            } else {
                rgb
            };
            let frames = crate::bt::identify_pulse_frames(rgb, 63);
            for (r, g, b) in frames {
                let res = match ctl.model {
                    crate::pad::PadModel::DualSense => {
                        let mut st = crate::bt::StateBlock::new();
                        st.color_only(r, g, b);
                        ctl.writer.lock().unwrap().write_state(&st)
                    }
                    crate::pad::PadModel::DualShock4 => {
                        let rep = crate::bt::ds4_report(
                            ctl.transport,
                            ctl.output_len,
                            0,
                            0,
                            (r, g, b),
                            None,
                        );
                        ctl.writer.lock().unwrap().write_raw(&rep)
                    }
                };
                if res.is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            ctl.identifying
                .store(false, std::sync::atomic::Ordering::Relaxed);
            ctl.dirty.store(true, std::sync::atomic::Ordering::Relaxed);
            poke_status();
        }
        PdVerb::Rumble { weak, strong } => {
            let rgb = *ctl.rgb.lock().unwrap();
            let _ = match ctl.model {
                crate::pad::PadModel::DualSense => {
                    let mut w = ctl.writer.lock().unwrap();
                    let mut on = crate::bt::StateBlock::new();
                    on.rumble(strong, weak);
                    let a = w.write_state(&on);
                    std::thread::sleep(Duration::from_millis(300));
                    let mut off = crate::bt::StateBlock::new();
                    off.rumble(0, 0);
                    let _ = w.write_state(&off);
                    a
                }
                crate::pad::PadModel::DualShock4 => {
                    let mut w = ctl.writer.lock().unwrap();
                    let on = crate::bt::ds4_report(
                        ctl.transport,
                        ctl.output_len,
                        weak,
                        strong,
                        rgb,
                        None,
                    );
                    let a = w.write_raw(&on);
                    std::thread::sleep(Duration::from_millis(300));
                    let off = crate::bt::ds4_report(ctl.transport, ctl.output_len, 0, 0, rgb, None);
                    let _ = w.write_raw(&off);
                    a
                }
            };
        }
    }
}

fn model_title(model: &str) -> &'static str {
    match model {
        "dualsense" => "DualSense",
        "dualshock4" => "DualShock 4",
        _ => "Pad",
    }
}

fn transport_title(transport: &str) -> &'static str {
    match transport {
        "usb" => "USB",
        "bt" => "Bluetooth",
        _ => "",
    }
}

/// Registers a connected pad (no-op when already present).
pub fn pad_connected(identity: &str, model: &'static str, transport: &'static str) {
    let added = {
        let mut r = PADS.lock().unwrap();
        if r.iter().any(|p| p.identity == identity) {
            false
        } else {
            r.push(PadLive {
                identity: identity.to_owned(),
                model,
                transport,
                battery: None,
                low_warned: false,
            });
            true
        }
    };
    if added {
        let detail = match transport_title(transport) {
            "" => format!("{} connected", model_title(model)),
            t => format!("{} over {t}", model_title(model)),
        };
        notify(NotifyTopic::PadConnect, "Pad connected", &detail, "ok");
    }
}

/// Removes a lost pad from the registry.
pub fn pad_disconnected(identity: &str) {
    let removed = {
        let mut r = PADS.lock().unwrap();
        let found = r.iter().find(|p| p.identity == identity).cloned();
        r.retain(|p| p.identity != identity);
        found
    };
    let ignored = is_ignored(identity);
    let detail = match (removed, ignored) {
        (Some(p), true) => {
            let base = match transport_title(p.transport) {
                "" => model_title(p.model).to_owned(),
                t => format!("{} over {t}", model_title(p.model)),
            };
            format!("{base} ignored until enabled")
        }
        (Some(p), false) => match transport_title(p.transport) {
            "" => format!("{} disconnected", model_title(p.model)),
            t => format!("{} over {t} disconnected", model_title(p.model)),
        },
        (None, true) => "Ignored until enabled".to_owned(),
        (None, false) => format!("{identity} disconnected"),
    };
    let kind = if ignored { "warn" } else { "info" };
    notify(
        NotifyTopic::PadDisconnect,
        "Pad disconnected",
        &detail,
        kind,
    );
}

/// Records a pad's newest battery reading (cheap mutex on purpose -
/// called from the read loop many times per second). Also refreshes the
/// legacy [`BATTERY`] sample so the no-registry fallback stays fresh.
/// Crossing below `[notify].battery_low` (while not charging) pushes one
/// low-battery notice; it re-arms after charging or a 5 % recovery.
pub fn pad_battery(identity: &str, b: crate::buttons::Battery) {
    let cfg = RUNNING_CFG
        .lock()
        .unwrap()
        .as_ref()
        .map(|c| c.notify.clone())
        .unwrap_or_default();
    let threshold = cfg.battery_low.clamp(1, 100);
    let mut warn: Option<(u8, &'static str, &'static str)> = None;
    {
        let mut r = PADS.lock().unwrap();
        if let Some(p) = r.iter_mut().find(|p| p.identity == identity) {
            p.battery = Some((b.percent, b.charge));
            let charging = matches!(
                b.charge,
                crate::buttons::Charge::Charging | crate::buttons::Charge::Full
            );
            if charging || b.percent > threshold.saturating_add(5) {
                p.low_warned = false;
            } else if b.percent <= threshold && !p.low_warned {
                p.low_warned = true;
                warn = Some((b.percent, p.model, p.transport));
            }
        }
    }
    *BATTERY.lock().unwrap() = Some((b.percent, b.charge));
    if let Some((pct, model, transport)) = warn {
        let detail = match transport_title(transport) {
            "" => format!("{} at {pct}%: charge it soon", model_title(model)),
            t => format!("{} over {t} at {pct}%: charge it soon", model_title(model)),
        };
        notify(NotifyTopic::PadBattery, "Pad battery low", &detail, "warn");
    }
}

/// The configured P1 identity ([pads].p1 from the running config).
fn configured_p1() -> String {
    RUNNING_CFG
        .lock()
        .unwrap()
        .as_ref()
        .map(|c| c.pads.p1.clone())
        .unwrap_or_default()
}

/// Which pad owns the cursor right now: [pads].p1 when it matches a
/// live pad, else the first live pad (first-connected). Evaluated per
/// tick by the readers, so a Make-P1 rewrite lands without a reconnect.
pub fn cursor_owner() -> Option<String> {
    let r = PADS.lock().unwrap();
    let want = configured_p1();
    if r.iter().any(|p| p.identity == want) {
        return Some(want);
    }
    r.first().map(|p| p.identity.clone())
}

/// 1-based player slot for `identity` in the current player order
/// (configured P1 first, then connection order). 0 when not live.
pub fn player_slot(identity: &str) -> usize {
    let r = PADS.lock().unwrap();
    let want = configured_p1();
    let mut ids: Vec<&str> = r.iter().map(|p| p.identity.as_str()).collect();
    if let Some(i) = ids.iter().position(|x| *x == want) {
        let e = ids.remove(i);
        ids.insert(0, e);
    }
    ids.iter()
        .position(|x| *x == identity)
        .map(|i| i + 1)
        .unwrap_or(0)
}

/// True when this pad is the USB audio pad (the first live DualSense
/// over USB): it alone routes audio and feeds the jack latch. BT pads
/// never route (their audio path is the BT sink); DS4 never routes.
pub fn is_audio_pad(identity: &str) -> bool {
    let r = PADS.lock().unwrap();
    r.iter()
        .find(|p| p.model == "dualsense" && p.transport == "usb")
        .map(|p| p.identity == identity)
        .unwrap_or(false)
}

/// Appends one fully-formatted line (called from `logln`); keeps the
/// newest [`LOG_CAP`] lines.
pub fn capture_log(line: &str) {
    let mut r = LOG_RING.lock().unwrap();
    r.push_back(line.to_owned());
    while r.len() > LOG_CAP {
        r.pop_front();
    }
}

fn log_snapshot() -> Vec<String> {
    LOG_RING.lock().unwrap().iter().cloned().collect()
}

/// Last battery sample from the input loop.
static BATTERY: Mutex<Option<(u8, crate::buttons::Charge)>> = Mutex::new(None);

/// Records the newest battery reading (called from the daemon's read
/// loop, i.e. many times per second — cheap mutex on purpose).
pub fn set_battery(b: crate::buttons::Battery) {
    *BATTERY.lock().unwrap() = Some((b.percent, b.charge));
}

/// Clone of the newest [`LOG_CAP`] captured lines (oldest first), for
/// the GUI's log export.
pub fn log_ring() -> Vec<String> {
    log_snapshot()
}

/// Last Share-button screenshot result: `(seq, path, err)`. Written by
/// the daemon's capture thread; the next status tick publishes it and
/// the GUI pops its corner card when `shot_seq` moves.
static LAST_SHOT: Mutex<Option<(u64, String, String)>> = Mutex::new(None);
static SHOT_SEQ: AtomicU64 = AtomicU64::new(0);

/// Last master-volume state + sequence. Bumped on every chord step
/// (even at the 0/100 boundary) so the GUI card can re-show.
static VOLUME: Mutex<(u8, bool)> = Mutex::new((0, false));
static VOLUME_SEQ: AtomicU64 = AtomicU64::new(0);

/// Wake-up signal for the daemon's status poller: shot/volume changes
/// must reach the GUI in milliseconds, not on the next 500 ms tick.
static STATUS_POKE: Mutex<bool> = Mutex::new(false);
static STATUS_CV: Condvar = Condvar::new();

pub fn set_volume(percent: u8, muted: bool) {
    VOLUME_SEQ.fetch_add(1, Ordering::Relaxed);
    *VOLUME.lock().unwrap() = (percent, muted);
    poke_status();
}

/// Wakes the status poller so it collects + pushes immediately.
pub fn poke_status() {
    *STATUS_POKE.lock().unwrap() = true;
    STATUS_CV.notify_all();
}

/// The status poller's wait: returns early when poked, otherwise after
/// the regular tick.
pub fn status_wait(dur: Duration) {
    let mut flag = STATUS_POKE.lock().unwrap();
    if !*flag {
        let (g, _) = STATUS_CV.wait_timeout(flag, dur).unwrap();
        flag = g;
    }
    *flag = false;
}

fn volume_state() -> (u64, u8, bool) {
    let v = *VOLUME.lock().unwrap();
    (VOLUME_SEQ.load(Ordering::Relaxed), v.0, v.1)
}

/// Records a finished screenshot attempt (empty `err` = success).
pub fn set_last_shot(path: &str, err: &str) {
    let seq = SHOT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    *LAST_SHOT.lock().unwrap() = Some((seq, path.to_owned(), err.to_owned()));
    poke_status();
}

fn last_shot() -> (u64, String, String) {
    LAST_SHOT
        .lock()
        .unwrap()
        .clone()
        .unwrap_or((0, String::new(), String::new()))
}

// ------------------------------------------------------ status + reload

/// Collects a fresh [`Status`] from live daemon state + a fresh config
/// Bare device sample `(present, transport, model)` with DualSense
/// preference - the no-registry fallback for verbs and tests (the real
/// status comes from the reader threads' registry).
fn sample_pad() -> (bool, String, String) {
    if PAD_TICKS.fetch_add(1, Ordering::Relaxed) % 3 != 0 {
        return PAD_CACHE
            .lock()
            .unwrap()
            .clone()
            .unwrap_or((false, String::new(), String::new()));
    }
    let mut pads = crate::pad::find_pads();
    pads.sort_by_key(|p| p.model != crate::pad::PadModel::DualSense);
    let found = pads.into_iter().next();
    let t = found
        .as_ref()
        .map(|p| crate::bt::Transport::from_path(&p.path))
        .map(|t| match t {
            crate::bt::Transport::Usb => "usb",
            crate::bt::Transport::Bt => "bt",
        })
        .unwrap_or("")
        .to_owned();
    let m = found
        .as_ref()
        .map(|p| p.model.name())
        .unwrap_or("")
        .to_owned();
    let v = (found.is_some(), t, m);
    *PAD_CACHE.lock().unwrap() = Some(v.clone());
    v
}

/// read. Called by the daemon's poller thread on its 500 ms tick and
/// immediately after every poke (shot/volume change); the heavy device
/// Per-pad chord engines. Chord edge state (`held`, repeat timers)
/// belongs to ONE pad's frame stream: two readers feeding a single
/// engine overwrite each other's held bits, so combos fire
/// machine-gun style (a chord toggling on and off several times a
/// second). Readers register their engine here; a reload rebuilds
/// every registered engine.
static CHORD_ENGINES: Mutex<Vec<Arc<Mutex<crate::chords::Engine>>>> = Mutex::new(Vec::new());

/// Registers a pad reader's chord engine for reload rebuilds (no-op
/// when already present).
pub fn register_chord_engine(e: Arc<Mutex<crate::chords::Engine>>) {
    let mut all = CHORD_ENGINES.lock().unwrap();
    if !all.iter().any(|x| Arc::ptr_eq(x, &e)) {
        all.push(e);
    }
}

/// Removes a chord engine (the pad reader dropped its connection).
pub fn unregister_chord_engine(e: &Arc<Mutex<crate::chords::Engine>>) {
    CHORD_ENGINES.lock().unwrap().retain(|x| !Arc::ptr_eq(x, e));
}

/// enumeration runs only every third tick (the pad presence /
/// transport barely moves at that timescale).
pub fn collect_status(cfg_path: &std::path::Path) -> Status {
    let (config_valid, config_error, s) = match crate::config::Settings::load(cfg_path) {
        Ok(s) => (true, String::new(), s),
        Err(e) => (
            false,
            e.to_string(),
            crate::config::Settings::load_or_default(cfg_path),
        ),
    };
    let pads = {
        let r = PADS.lock().unwrap();
        let mut v: Vec<PadSnapshot> = r
            .iter()
            .map(|p| {
                let pc = s.pads.pad.get(&p.identity);
                PadSnapshot {
                    identity: p.identity.clone(),
                    model: p.model.to_owned(),
                    transport: p.transport.to_owned(),
                    battery: p.battery.map(|(b, _)| b),
                    charging: p.battery.map(|(_, c)| c.as_str().to_owned()),
                    p1: false,
                    name: pc.map(|x| x.name.clone()).unwrap_or_default(),
                    color: snapshot_color(pc.map(|x| x.color.as_str()).unwrap_or("auto")),
                    ignored: false,
                    identifying: pad_identifying(&p.identity),
                    brightness: Some(pc.map_or(2, |x| x.brightness)),
                    pattern: Some(pc.and_then(|x| x.pattern).map_or(-1, |p| p as i8)),
                }
            })
            .collect();
        drop(r);
        if v.is_empty() {
            // No reader threads have registered (verbs, tests): fall
            // back to a bare device sample so callers still see what
            // is plugged in.
            let (present, transport, model) = sample_pad();
            let bat = *BATTERY.lock().unwrap();
            if present {
                v.push(PadSnapshot {
                    identity: String::new(),
                    model,
                    transport,
                    battery: bat.map(|(b, _)| b),
                    charging: bat.map(|(_, c)| c.as_str().to_owned()),
                    p1: true,
                    name: String::new(),
                    color: String::new(),
                    ignored: false,
                    identifying: false,
                    brightness: None,
                    pattern: None,
                });
            }
        }
        // Player order: P1 first, others in connection order.
        let want = configured_p1();
        if let Some(idx) = v.iter().position(|p| p.identity == want) {
            let e = v.remove(idx);
            v.insert(0, e);
        }
        for (i, e) in v.iter_mut().enumerate() {
            e.p1 = i == 0;
        }
        v
    };
    let first = pads.first();
    let pad = !pads.is_empty();
    let transport = first.map(|p| p.transport.clone()).unwrap_or_default();
    let model = first.map(|p| p.model.clone()).unwrap_or_default();
    let battery = first.and_then(|p| p.battery);
    let charging = first.and_then(|p| p.charging.clone());
    let shot = last_shot();
    let vol = volume_state();
    let auto = crate::autostart::cached();
    Status {
        pad,
        transport,
        model,
        jack: crate::jack::jack_plugged(),
        route: route_name(s.bt.route).to_owned(),
        bt_volume: s.bt.volume,
        usb_volume: s.usb.volume,
        forward: s.bt.forward,
        forward_device: s.bt.forward_device.clone(),
        haptics: s.bt.haptics,
        haptic_gain: s.bt.haptic_gain,
        config_valid,
        config_error,
        battery,
        charging,
        touch_mode: match s.daemon.touch_mode {
            crate::config::TouchMode::Relative => "relative",
            crate::config::TouchMode::Absolute => "absolute",
        }
        .to_owned(),
        shot_seq: shot.0,
        shot_path: shot.1,
        shot_err: shot.2,
        volume_seq: vol.0,
        volume: vol.1,
        muted: vol.2,
        pads,
        ignored_pads: ignored_list(),
        caps: vec!["pad".to_owned()],
        autostart: auto.daemon,
        autostart_gui: auto.gui,
    }
}

/// Snapshot color: "" for auto/none, `off`, the preset name, or
/// lowercase `#rrggbb`.
fn snapshot_color(raw: &str) -> String {
    let c = raw.trim().to_ascii_lowercase();
    match c.as_str() {
        "" | "auto" | "none" => String::new(),
        "off" => "off".to_owned(),
        other => {
            if crate::config::preset_color(other).is_some()
                || crate::config::parse_hex_color(other).is_some()
            {
                other.to_owned()
            } else {
                String::new()
            }
        }
    }
}

fn route_name(r: crate::config::Route) -> &'static str {
    match r {
        crate::config::Route::Auto => "auto",
        crate::config::Route::Jack => "jack",
        crate::config::Route::Speaker => "speaker",
    }
}

/// The config the daemon is running with: the reload baseline. Seeded at
/// daemon start, replaced after each successful reload.
static RUNNING_CFG: Mutex<Option<crate::config::Settings>> = Mutex::new(None);

/// Records the config the daemon started with (reload baseline).
pub fn seed_baseline(s: &crate::config::Settings) {
    *RUNNING_CFG.lock().unwrap() = Some(s.clone());
}

/// The touch settings the daemon is running with, for the pad loop's
/// mode tick: a reload flips the touchpad mode without a restart.
pub fn touch_settings() -> Option<crate::config::Settings> {
    RUNNING_CFG.lock().unwrap().clone()
}

/// Re-reads config.toml, diffs it against the config the daemon is
/// running with and reports honestly.
///
/// `applied` = keys the BT sink / USB routing loop re-read on their own
/// within ~2 s, plus chords (rebuilt right here), the touch settings
/// and the player order (the pad loop re-reads both on its mode tick).
/// `pending` = keys that changed in the file but are read once at start
/// and need a daemon restart. Every report entry comes from a real
/// comparison, never a fixed list.
pub fn do_reload(
    shared: &Shared,
    cfg_path: &std::path::Path,
    chords: &Arc<Mutex<crate::chords::Engine>>,
) -> ReloadReport {
    let fresh = match crate::config::Settings::load(cfg_path) {
        Ok(s) => s,
        Err(e) => {
            return ReloadReport {
                ok: false,
                applied: Vec::new(),
                pending: Vec::new(),
                error: e.to_string(),
            };
        }
    };
    let base = RUNNING_CFG
        .lock()
        .unwrap()
        .clone()
        .unwrap_or_else(|| crate::config::Settings::load_or_default(cfg_path));
    let mut applied = Vec::new();
    let mut pending = Vec::new();
    if fresh.bt.volume != base.bt.volume {
        applied.push("bt.volume");
    }
    if fresh.usb.volume != base.usb.volume {
        applied.push("usb.volume");
    }
    if fresh.bt.haptic_gain != base.bt.haptic_gain {
        applied.push("bt.haptic_gain");
    }
    if fresh.usb.route != base.usb.route {
        applied.push("usb.route");
    }
    // Structural values: read once at start, restart required.
    if fresh.bt.route != base.bt.route {
        pending.push("bt.route");
    }
    if fresh.bt.haptics != base.bt.haptics {
        pending.push("bt.haptics");
    }
    if fresh.bt.forward != base.bt.forward {
        pending.push("bt.forward");
    }
    if fresh.bt.forward_device != base.bt.forward_device {
        pending.push("bt.forward_device");
    }
    if fresh.bt.bitrate != base.bt.bitrate {
        pending.push("bt.bitrate");
    }
    if fresh.bt.no_mic != base.bt.no_mic {
        pending.push("bt.no_mic");
    }
    if fresh.bt.forward_buffer_ms != base.bt.forward_buffer_ms {
        pending.push("bt.forward_buffer_ms");
    }
    if fresh.usb.curve != base.usb.curve {
        pending.push("usb.curve");
    }
    if fresh.usb.forward_buffer_ms != base.usb.forward_buffer_ms {
        pending.push("usb.forward_buffer_ms");
    }
    if fresh.daemon.margin != base.daemon.margin {
        pending.push("daemon.margin");
    }
    if fresh.daemon.touch_mode != base.daemon.touch_mode
        || fresh.daemon.touch_sens != base.daemon.touch_sens
        || fresh.daemon.tap_ms != base.daemon.tap_ms
        || fresh.daemon.long_ms != base.daemon.long_ms
    {
        applied.push("daemon.touch");
    }
    if fresh.pads.p1 != base.pads.p1 {
        applied.push("pads.p1");
    }
    if fresh.pads.pad != base.pads.pad {
        applied.push("pads.pad");
    }
    if fresh.pads.style != base.pads.style {
        applied.push("pads.style");
    }
    if fresh.notify != base.notify {
        applied.push("notify");
    }
    if fresh.ps.mode != base.ps.mode {
        pending.push("ps.mode");
    }
    if fresh.input.enabled != base.input.enabled
        || fresh.input.inner_dz != base.input.inner_dz
        || fresh.input.outer_dz != base.input.outer_dz
        || fresh.input.curve != base.input.curve
    {
        pending.push("input");
    }
    if fresh.chords.map != base.chords.map {
        // Rebuild every pad reader's engine: chord edge state is
        // per-pad (see CHORD_ENGINES).
        *chords.lock().unwrap() = crate::chords::Engine::new(&fresh.chords);
        for e in CHORD_ENGINES.lock().unwrap().iter() {
            *e.lock().unwrap() = crate::chords::Engine::new(&fresh.chords);
        }
        applied.push("chords");
    }
    *RUNNING_CFG.lock().unwrap() = Some(fresh);
    // Refresh the dashboard right away so the GUI sees the same file.
    shared.set_status(collect_status(cfg_path));
    ReloadReport {
        ok: true,
        applied,
        pending,
        error: String::new(),
    }
}

// ----------------------------------------------------------------- wire

#[derive(Deserialize)]
struct In {
    v: u32,
    cmd: String,
    #[serde(default)]
    pad: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    weak: Option<u8>,
    #[serde(default)]
    strong: Option<u8>,
    #[serde(default)]
    spec: String,
}

fn out_hello() -> serde_json::Value {
    serde_json::json!({ "event": "hello", "proto": PROTO })
}
fn out_status(s: &Status) -> serde_json::Value {
    serde_json::json!({ "event": "status", "status": s, "log": log_snapshot() })
}
fn out_reload(r: &ReloadReport) -> serde_json::Value {
    serde_json::json!({
        "event": "reload",
        "ok": r.ok,
        "applied": r.applied,
        "pending": r.pending,
        "error": r.error
    })
}
fn out_error(msg: &str) -> serde_json::Value {
    serde_json::json!({ "event": "error", "msg": msg })
}

// ------------------------------------------------------------------ FFI

const PIPE_ACCESS_DUPLEX: u32 = 0x3;
const PIPE_TYPE_BYTE: u32 = 0x4;
const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x8;
const ERROR_PIPE_CONNECTED: u32 = 535;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        instances: u32,
        out_buf: u32,
        in_buf: u32,
        default_timeout: u32,
        security: *const core::ffi::c_void,
    ) -> isize;
    fn ConnectNamedPipe(handle: isize, overlapped: *const core::ffi::c_void) -> i32;
    fn DisconnectNamedPipe(handle: isize) -> i32;
    fn ReadFile(
        handle: isize,
        buf: *mut u8,
        len: u32,
        read: *mut u32,
        overlapped: *const core::ffi::c_void,
    ) -> i32;
    fn WriteFile(
        handle: isize,
        buf: *const u8,
        len: u32,
        written: *mut u32,
        overlapped: *const core::ffi::c_void,
    ) -> i32;
    fn PeekNamedPipe(
        handle: isize,
        buf: *mut u8,
        len: u32,
        read: *mut u32,
        available: *mut u32,
        left: *mut u32,
    ) -> i32;
}

// ---------------------------------------------------------------- server

struct Client {
    h: isize,
    /// Status pushes waiting for the session pump to write them. The
    /// session thread is the sole writer, so handle I/O never overlaps.
    out: Mutex<VecDeque<serde_json::Value>>,
    /// Wakes the pump the moment something lands in `out`: a nav event
    /// must reach the GUI in the same millisecond as the pad report
    /// that produced it, not after the 50 ms poll.
    wake: Condvar,
}

impl Client {
    /// Queues a message for the pump and wakes it.
    fn enqueue(&self, v: serde_json::Value) {
        let mut q = self.out.lock().unwrap();
        q.push_back(v);
        drop(q);
        self.wake.notify_one();
    }

    /// One JSON message + '\n'; false on write failure (client gone).
    fn write(&self, v: &serde_json::Value) -> bool {
        let mut line = v.to_string();
        line.push('\n');
        let b = line.as_bytes();
        let mut n = 0u32;
        let ok =
            unsafe { WriteFile(self.h, b.as_ptr(), b.len() as u32, &mut n, std::ptr::null()) == 1 };
        ok && n as usize == b.len()
    }
}

/// Every connected GUI: pushes come from any thread (the pad readers'
/// nav events, the dashboard chord), the session threads own the
/// handles and write.
static CLIENTS: Mutex<Vec<Arc<Client>>> = Mutex::new(Vec::new());

/// Whether the dashboard has the focus and takes P1's buttons as nav
/// (`nav-on` / `nav-off` from the GUI). Cleared with the last client, so
/// a GUI that dies focused never leaves the pad navigating a ghost.
static NAV_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether P1's buttons currently drive the dashboard (`dashnav`).
pub fn nav_on() -> bool {
    NAV_ON.load(Ordering::Relaxed)
}

/// Whether the GUI's on-screen keyboard window is open (`osk-on` /
/// `osk-off`). Cleared with the last client like [`NAV_ON`], so a GUI
/// that dies with the keyboard up never leaves the pad driving a
/// ghost window.
static OSK_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the on-screen keyboard is open: nav keys flow even though
/// the dashboard lacks the focus, and the right stick stops driving
/// the cursor.
pub fn osk_on() -> bool {
    OSK_ON.load(Ordering::Relaxed)
}

/// Queues one message on every connected GUI; returns how many.
pub fn push_event(v: serde_json::Value) -> usize {
    let clients = CLIENTS.lock().unwrap();
    for c in clients.iter() {
        c.enqueue(v.clone());
    }
    clients.len()
}

/// One dashboard nav event from P1 (see [`crate::dashnav`]).
pub fn push_nav(k: crate::dashnav::NavKey) {
    push_event(serde_json::json!({ "event": "nav", "k": k.code() }));
}

/// The event a notice belongs to; `[notify]` has one switch per topic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotifyTopic {
    Mouse,
    Pin,
    Launcher,
    Dante,
    PadConnect,
    PadDisconnect,
    PadBattery,
}

impl NotifyTopic {
    fn enabled(self, n: &crate::config::NotifyCfg) -> bool {
        n.enabled
            && match self {
                NotifyTopic::Mouse => n.mouse,
                NotifyTopic::Pin => n.pin,
                NotifyTopic::Launcher => n.launcher,
                NotifyTopic::Dante => n.dante,
                NotifyTopic::PadConnect => n.pad_connect,
                NotifyTopic::PadDisconnect => n.pad_disconnect,
                NotifyTopic::PadBattery => n.pad_battery,
            }
    }
}

/// A state-change popup for every connected GUI ("ok", "warn" or
/// "info"), filtered by `[notify]` preferences. Returns how many GUIs
/// received it (0 when disabled or none connected).
pub fn notify(topic: NotifyTopic, title: &str, detail: &str, kind: &str) -> usize {
    let cfg = RUNNING_CFG
        .lock()
        .unwrap()
        .as_ref()
        .map(|c| c.notify.clone())
        .unwrap_or_default();
    if !topic.enabled(&cfg) {
        return 0;
    }
    let hold_ms = cfg.hold_ms.clamp(600, 10_000);
    push_event(serde_json::json!({
        "event": "notify",
        "title": title,
        "detail": detail,
        "kind": kind,
        "hold_ms": hold_ms,
    }))
}

/// The dashboard chord (`mdrv:dashboard`): toggles the window. The GUI
/// decides what a toggle means where it is (shown, hidden, minimized);
/// with none running, one is started.
pub fn toggle_gui() -> String {
    let n = push_event(serde_json::json!({ "event": "toggle" }));
    if n > 0 {
        return format!("dashboard: toggle sent to {n} gui");
    }
    match start_gui(&[]) {
        Ok(()) => "dashboard: gui started".to_string(),
        Err(e) => format!("dashboard: gui FAILED: {e}"),
    }
}

/// The on-screen keyboard chord (`mdrv:keyboard`): toggles the
/// keyboard window. With no GUI running, one is started showing only
/// the keyboard (`--keyboard`).
pub fn toggle_keyboard() -> String {
    let n = push_event(serde_json::json!({ "event": "keyboard" }));
    if n > 0 {
        return format!("keyboard: toggle sent to {n} gui");
    }
    match start_gui(&["--keyboard"]) {
        Ok(()) => "keyboard: gui started".to_string(),
        Err(e) => format!("keyboard: gui FAILED: {e}"),
    }
}

// ---------------------------------------------------------- chord legend

/// The chord legend popup's live state: the held-bit snapshot it
/// appeared with (a press of any button that was UP then closes it)
/// and the generation it belongs to, so a newer show invalidates an
/// older timeout thread.
struct LegendState {
    held: u64,
    gen: u64,
}

static LEGEND: Mutex<Option<LegendState>> = Mutex::new(None);
static LEGEND_GEN: AtomicU64 = AtomicU64::new(0);

/// Shows the chord legend (a topmost GUI popup listing every
/// `[chords]` binding): pushes the rows plus how long to keep them,
/// then arms the timeout that closes it. A press of a button that was
/// not down when it appeared ([`legend_activity`]) closes it early.
/// Returns how many GUIs received the push.
pub fn show_legend(cfg: &crate::config::ChordsCfg, held_bits: u64) -> usize {
    let rows = crate::chords::legend_rows(cfg);
    let hold_ms = cfg.legend_ms.clamp(2_000, 60_000);
    let gen = LEGEND_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    *LEGEND.lock().unwrap() = Some(LegendState {
        held: held_bits,
        gen,
    });
    let n = push_event(serde_json::json!({
        "event": "legend",
        "rows": rows,
        "hold_ms": hold_ms,
    }));
    let hold_ms = u64::from(hold_ms);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(hold_ms));
        // Close only if nothing newer (another show or a press) took
        // the legend over in the meantime.
        let mut st = LEGEND.lock().unwrap();
        if st.as_ref().is_some_and(|s| s.gen == gen) {
            *st = None;
            LEGEND_GEN.fetch_add(1, Ordering::Relaxed);
            drop(st);
            push_event(serde_json::json!({ "event": "legend-close" }));
        }
    });
    n
}

/// Pad report held bits while the legend is up: the first press of a
/// button that was UP when the legend appeared closes it — the popup
/// lists bindings, so the next press is the user acting on one.
pub fn legend_activity(bits: u64) {
    let closed = {
        let mut st = LEGEND.lock().unwrap();
        legend_press(&mut st, bits)
    };
    if closed {
        push_event(serde_json::json!({ "event": "legend-close" }));
    }
}

/// Pure state transition behind [`legend_activity`]: true when this
/// press closes the legend (one showing, and `bits` holds a button the
/// legend did not open with). Clears the state and invalidates the
/// generation so the timeout thread stays quiet.
fn legend_press(state: &mut Option<LegendState>, bits: u64) -> bool {
    let Some(s) = state else {
        return false;
    };
    if bits & !s.held == 0 {
        return false;
    }
    *state = None;
    LEGEND_GEN.fetch_add(1, Ordering::Relaxed);
    true
}

/// Starts the GUI with `args` (`&[]` for the plain dashboard,
/// `--keyboard` shows only the keyboard): next to this executable
/// (where the installer puts both), then the two install directories a
/// self-deployed daemon may sit apart from it.
fn start_gui(args: &[&str]) -> Result<(), String> {
    let mut candidates = Vec::new();
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
    {
        candidates.push(dir.join("mdrv-ds-gui.exe"));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let local = std::path::PathBuf::from(local);
        candidates.push(local.join("mdrv-ds").join("mdrv-ds-gui.exe"));
        candidates.push(
            local
                .join("Programs")
                .join("mdrv-ds")
                .join("mdrv-ds-gui.exe"),
        );
    }
    let exe = candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or("mdrv-ds-gui.exe not found")?;
    let dir = exe
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| ".".into());
    std::process::Command::new(&exe)
        .current_dir(dir)
        .args(args)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// A `[chords]` binding fired via the pipe `action` verb (the GUI's
/// chord-legend button rides it).
type ActionCb = Box<dyn Fn(&crate::chords::Action) + Send>;

struct Srv {
    shared: Arc<Shared>,
    reload: Mutex<Box<dyn Fn() -> ReloadReport + Send>>,
    shot: Mutex<Box<dyn Fn() + Send>>,
    action: Mutex<ActionCb>,
}

/// Spawns the accept loop + status pusher; returns immediately.
pub fn spawn(
    shared: Arc<Shared>,
    reload: Box<dyn Fn() -> ReloadReport + Send>,
    shot: Box<dyn Fn() + Send>,
    action: ActionCb,
) {
    // One-time autostart query so the first status carries real flags
    // (a schtasks spawn is fine here, never in the push loop).
    crate::autostart::refresh();
    let srv = Arc::new(Srv {
        shared,
        reload: Mutex::new(reload),
        shot: Mutex::new(shot),
        action: Mutex::new(action),
    });
    std::thread::spawn(accept_loop(srv.clone()));
    std::thread::spawn(pusher_loop(srv));
}

fn accept_loop(srv: Arc<Srv>) -> impl FnOnce() {
    move || loop {
        let name = wide(PIPE_NAME);
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS,
                INSTANCES,
                64 * 1024,
                64 * 1024,
                0,
                std::ptr::null(),
            )
        };
        if h == -1 {
            // another daemon holds the pipe or a transient failure
            std::thread::sleep(std::time::Duration::from_secs(2));
            continue;
        }
        let connected = unsafe { ConnectNamedPipe(h, std::ptr::null()) } == 1
            || unsafe { crate::ffi::GetLastError() } == ERROR_PIPE_CONNECTED;
        if !connected {
            unsafe { crate::ffi::CloseHandle(h) };
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        }
        let c = Arc::new(Client {
            h,
            out: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
        });
        CLIENTS.lock().unwrap().push(c.clone());
        crate::logln("[pipe] client connected");
        std::thread::spawn(session_loop(srv.clone(), c));
    }
}

fn session_loop(srv: Arc<Srv>, c: Arc<Client>) -> impl FnOnce() {
    move || {
        c.write(&out_hello());
        // Late joiners need the current status immediately: pushes only
        // flow on version bumps, so a fresh client would otherwise sit
        // on defaults (config_valid=false -> "Config invalid") until
        // the next state change.
        {
            let st = srv.shared.status.lock().unwrap();
            c.write(&out_status(&st));
        }
        let mut buf = [0u8; 4096];
        let mut acc: Vec<u8> = Vec::new();
        loop {
            // 1) Pump outgoing pushes queued by the pusher thread.
            let msgs: Vec<serde_json::Value> = {
                let mut q = c.out.lock().unwrap();
                q.drain(..).collect()
            };
            if !msgs.is_empty() {
                for m in msgs {
                    if !c.write(&m) {
                        crate::logln("[pipe] pump write failed");
                        return cleanup(&c);
                    }
                }
            }
            // 2) Poll for incoming bytes without blocking: a
            //    blocking-mode pipe handle serializes its I/O, so a
            //    concurrent blocking ReadFile here would stall the
            //    writes above (deadlock). Peek first, read only data
            //    that exists.
            let mut avail = 0u32;
            let ok = unsafe {
                PeekNamedPipe(
                    c.h,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    &mut avail,
                    std::ptr::null_mut(),
                )
            } == 1;
            if !ok {
                break; // client gone / broken pipe
            }
            if avail == 0 {
                // Nothing to read: wait for a push instead of a blind
                // sleep, so a nav event reaches the GUI within a
                // millisecond of the pad report that produced it. The
                // timeout keeps the poll alive for the read side.
                let q = c.out.lock().unwrap();
                if q.is_empty() {
                    let _ = c.wake.wait_timeout(q, std::time::Duration::from_millis(50));
                }
                continue;
            }
            let want = avail.min(buf.len() as u32);
            let mut n = 0u32;
            let ok =
                unsafe { ReadFile(c.h, buf.as_mut_ptr(), want, &mut n, std::ptr::null()) } == 1;
            if !ok || n == 0 {
                break;
            }
            acc.extend_from_slice(&buf[..n as usize]);
            while let Some(pos) = acc.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = acc.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line[..line.len() - 1]);
                if line.trim().is_empty() {
                    continue;
                }
                let reply = match serde_json::from_str::<In>(&line) {
                    Ok(m) if m.v != PROTO => out_error(&format!(
                        "protocol mismatch: client v{}, daemon v{}",
                        m.v, PROTO
                    )),
                    Ok(m) => dispatch(&srv, &m),
                    Err(e) => out_error(&format!("bad json: {e}")),
                };
                if !c.write(&reply) {
                    return cleanup(&c);
                }
            }
            if acc.len() > 64 * 1024 {
                return cleanup(&c); // runaway line, drop the client
            }
        }
        cleanup(&c);
    }
}

fn pad_reply(cmd: &str, pad: &str) -> serde_json::Value {
    serde_json::json!({ "event": cmd, "ok": true, "pad": pad })
}

fn pad_error(cmd: &str, what: &str, msg: &str) -> serde_json::Value {
    serde_json::json!({ "event": "error", "cmd": cmd, "what": what, "msg": msg })
}

fn dispatch(srv: &Srv, m: &In) -> serde_json::Value {
    let cmd = m.cmd.as_str();
    match cmd {
        "get-status" => {
            // Connect-time refresh: cheap enough here, and the reply
            // carries live flags. The periodic push path keeps
            // serving the cache spawn-free.
            crate::autostart::refresh();
            out_status(&srv.shared.status.lock().unwrap())
        }
        "reload" => out_reload(&(srv.reload.lock().unwrap())()),
        "shot" => {
            // Same path the PS+Share chord takes (run_action's Capture
            // arm): capture, save, shutter, set_last_shot -> status push.
            (srv.shot.lock().unwrap())();
            serde_json::json!({ "event": "shot" })
        }
        // `{"v":2,"cmd":"action","spec":"mdrv:legend"}`: fire any
        // `[chords]` binding through the daemon (the GUI's chord-legend
        // button rides this). Unknown spec -> error reply.
        "action" => {
            let Some((a, rep)) = crate::chords::parse_binding(&m.spec) else {
                return pad_error(cmd, "bad-value", &format!("unknown binding: {}", m.spec));
            };
            (srv.action.lock().unwrap())(&a);
            serde_json::json!({
                "event": "action",
                "ok": true,
                "spec": crate::chords::binding_spec(&a, rep)
            })
        }
        // `{"v":2,"cmd":"autostart","value":"on"|"off"|"status"}`:
        // register/remove the logon tasks or report them. A change
        // rebuilds + pushes the status through the same path the
        // `reload` arm uses, so every connected GUI sees the new flags.
        "autostart" => {
            let r = match m.value.as_str() {
                "on" => crate::autostart::enable().map(|_| ()),
                "off" => crate::autostart::disable(),
                "" | "status" => Ok(()),
                _ => return pad_error(cmd, "bad-value", "usage: autostart on|off"),
            };
            match r {
                Ok(()) => {
                    let t = crate::autostart::refresh();
                    (srv.reload.lock().unwrap())();
                    serde_json::json!({
                        "event": "autostart",
                        "ok": true,
                        "on": t.daemon,
                        "gui": t.gui
                    })
                }
                Err(e) => pad_error(cmd, "schtasks", &e),
            }
        }
        "ping" => serde_json::json!({ "event": "pong" }),
        "nav-on" | "nav-off" => {
            // The dashboard took or lost the focus (see `dashnav`).
            let on = cmd == "nav-on";
            NAV_ON.store(on, Ordering::Relaxed);
            serde_json::json!({ "event": "nav-state", "on": on })
        }
        "osk-on" | "osk-off" => {
            // The on-screen keyboard opened or closed (see `dashnav`).
            let on = cmd == "osk-on";
            OSK_ON.store(on, Ordering::Relaxed);
            serde_json::json!({ "event": "osk-state", "on": on })
        }
        "pad-disconnect" | "pad-identify" | "pad-rumble" => {
            let Some(ctl) = pad_ctl(&m.pad) else {
                return pad_error(cmd, "pad-not-live", "pad not live");
            };
            match cmd {
                "pad-disconnect" => ctl
                    .disconnect
                    .store(true, std::sync::atomic::Ordering::Relaxed),
                "pad-identify" => ctl.enqueue(PdVerb::Identify),
                "pad-rumble" => ctl.enqueue(PdVerb::Rumble {
                    weak: m.weak.unwrap_or(160),
                    strong: m.strong.unwrap_or(160),
                }),
                _ => unreachable!(),
            }
            poke_status();
            pad_reply(cmd, &m.pad)
        }
        "pad-enable" => {
            let was_ignored = remove_ignored(&m.pad);
            if was_ignored {
                notify(
                    NotifyTopic::PadConnect,
                    "Pad enabled",
                    "The pad is no longer ignored; it will reconnect",
                    "ok",
                );
            }
            poke_status();
            pad_reply(cmd, &m.pad)
        }
        "pad-color" | "pad-name" | "pad-brightness" | "pad-pattern" => {
            if !crate::config::valid_pad_identity(&m.pad) {
                return pad_error(cmd, "bad-pad", "invalid pad identity");
            }
            let (key, value) = match cmd {
                "pad-color" => {
                    // The wire sends "" for auto (snapshot_color's
                    // convention); store the config file's own spelling.
                    let v = if m.value.trim().is_empty() {
                        "auto"
                    } else {
                        m.value.as_str()
                    };
                    if !crate::config::valid_pad_color(v) {
                        return pad_error(cmd, "bad-value", "invalid color");
                    }
                    ("color", v)
                }
                "pad-name" => {
                    if !crate::config::valid_pad_name(&m.value) {
                        return pad_error(cmd, "bad-value", "invalid name");
                    }
                    ("name", m.value.as_str())
                }
                "pad-brightness" => {
                    if !crate::config::valid_pad_brightness(&m.value) {
                        return pad_error(cmd, "bad-value", "invalid brightness");
                    }
                    ("brightness", m.value.as_str())
                }
                _ => {
                    if !crate::config::valid_pad_pattern(&m.value) {
                        return pad_error(cmd, "bad-value", "invalid pattern");
                    }
                    ("pattern", m.value.as_str())
                }
            };
            if let Err(e) = update_pad_config(&m.pad, key, value) {
                return pad_error(cmd, "config", &e);
            }
            let r = (srv.reload.lock().unwrap())();
            if !r.ok {
                return pad_error(cmd, "config", &r.error);
            }
            pad_reply(cmd, &m.pad)
        }
        other => out_error(&format!("unknown cmd: {other}")),
    }
}

// ----------------------------------------------------- pad config edits

/// Path of the running config.toml (set once by the daemon).
static CFG_PATH: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

pub fn set_config_path(path: &std::path::Path) {
    *CFG_PATH.lock().unwrap() = Some(path.to_path_buf());
}

/// Format-preserving update of `[pads.pad."<identity>"] <key> = "<value>"`
/// (appends the table when absent). The daemon has no toml_edit; this
/// only touches the one line.
pub fn upsert_pad_cfg_text(text: &str, identity: &str, key: &str, value: &str) -> String {
    let header = format!("[pads.pad.\"{}\"]", identity);
    let line = format!("{} = \"{}\"", key, value);
    let mut lines: Vec<String> = text.lines().map(|s| s.to_string()).collect();
    let found = lines.iter().position(|l| l.trim() == header);
    if let Some(h) = found {
        let mut end = lines.len();
        for (i, l) in lines.iter().enumerate().skip(h + 1) {
            if l.trim_start().starts_with('[') {
                end = i;
                break;
            }
        }
        let mut replaced = false;
        for l in lines.iter_mut().take(end).skip(h + 1) {
            let t = l.trim_start();
            if let Some(rest) = t.strip_prefix(key) {
                if rest.trim_start().starts_with('=') {
                    *l = line.clone();
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            let mut ins = h + 1;
            for i in (h + 1)..end {
                if !lines[i].trim().is_empty() {
                    ins = i + 1;
                }
            }
            lines.insert(ins, line);
        }
    } else {
        if lines.last().map(|l| !l.trim().is_empty()).unwrap_or(false) {
            lines.push(String::new());
        }
        lines.push(header);
        lines.push(line);
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn update_pad_config(identity: &str, key: &str, value: &str) -> Result<(), String> {
    let path = CFG_PATH
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "config path unknown".to_string())?;
    let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    let next = upsert_pad_cfg_text(&text, identity, key, value);
    std::fs::write(&path, next).map_err(|e| e.to_string())
}

fn cleanup(c: &Arc<Client>) {
    let last = {
        let mut clients = CLIENTS.lock().unwrap();
        clients.retain(|x| !Arc::ptr_eq(x, c));
        clients.is_empty()
    };
    if last {
        // No GUI left to navigate; the keyboard died with it.
        NAV_ON.store(false, Ordering::Relaxed);
        OSK_ON.store(false, Ordering::Relaxed);
    }
    crate::logln("[pipe] client disconnected");
    unsafe {
        DisconnectNamedPipe(c.h);
        crate::ffi::CloseHandle(c.h);
    }
}

fn pusher_loop(srv: Arc<Srv>) -> impl FnOnce() {
    move || {
        let mut last = 0u64;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let (s, v) = srv.shared.snapshot();
            if v == last {
                continue;
            }
            last = v;
            let msg = out_status(&s);
            // Enqueue only: the session pump is the sole handle writer.
            let n = CLIENTS.lock().unwrap().len();
            for c in CLIENTS.lock().unwrap().iter() {
                c.enqueue(msg.clone());
            }
            crate::logln(&format!("[pipe] push v{v} enqueued for {n} client(s)"));
        }
    }
}

// --------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    #[test]
    fn notify_topics_follow_the_switches() {
        let mut n = crate::config::NotifyCfg::default();
        let topics = [
            super::NotifyTopic::Mouse,
            super::NotifyTopic::Pin,
            super::NotifyTopic::Launcher,
            super::NotifyTopic::Dante,
            super::NotifyTopic::PadConnect,
            super::NotifyTopic::PadDisconnect,
            super::NotifyTopic::PadBattery,
        ];
        for t in topics {
            assert!(t.enabled(&n), "{t:?}");
        }
        n.enabled = false;
        for t in topics {
            assert!(!t.enabled(&n), "master switch off: {t:?}");
        }
        n.enabled = true;
        n.mouse = false;
        assert!(!super::NotifyTopic::Mouse.enabled(&n));
        assert!(super::NotifyTopic::Pin.enabled(&n));
    }

    use super::*;

    /// Serializes tests that touch the process-global RUNNING_CFG
    /// baseline (reload diffing vs player order) - they run in parallel
    /// threads and would otherwise race each other's baseline writes.
    static TEST_CFG_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn parse_client_msg() {
        let m: In = serde_json::from_str(r#"{"v":1,"cmd":"get-status"}"#).unwrap();
        assert_eq!(m.cmd, "get-status");
        assert!(serde_json::from_str::<In>(r#"{"v":2,"cmd":"x"}"#).is_ok()); // version checked at dispatch
        assert!(serde_json::from_str::<In>(r#"{"cmd":"x"}"#).is_err()); // missing v
    }

    #[test]
    fn legend_press_transition() {
        // Press of a button the legend opened with: stays up.
        let mut st = Some(LegendState {
            held: 1 << 12,
            gen: 1,
        });
        assert!(!legend_press(&mut st, 1 << 12));
        assert!(st.is_some());
        // A NEW button (up when the legend appeared): closes it.
        assert!(legend_press(&mut st, (1 << 12) | (1 << 1)));
        assert!(st.is_none());
        // Nothing showing: no-op, never "closes".
        let mut none = None;
        assert!(!legend_press(&mut none, u64::MAX));
        assert!(none.is_none());
    }

    #[test]
    fn out_shapes() {
        let h = out_hello();
        assert_eq!(h["event"], "hello");
        assert_eq!(h["proto"], PROTO);
        let p = out_error("boom");
        assert_eq!(p["msg"], "boom");
        let g = serde_json::json!({ "event": "pong" });
        assert_eq!(g["event"], "pong");
    }

    #[test]
    fn status_serializes_full_shape() {
        let s = Status {
            pad: true,
            transport: "bt".into(),
            model: "dualsense".into(),
            jack: false,
            route: "auto".into(),
            bt_volume: 30,
            usb_volume: 100,
            forward: true,
            forward_device: "Q15".into(),
            haptics: true,
            haptic_gain: 1.0,
            config_valid: true,
            config_error: String::new(),
            battery: Some(75),
            charging: Some("charging".into()),
            touch_mode: "relative".into(),
            shot_seq: 1,
            shot_path: "C:\\Users\\me\\Pictures\\Screenshots\\shot.png".into(),
            shot_err: String::new(),
            volume_seq: 3,
            volume: 64,
            muted: false,
            pads: Vec::new(),
            ignored_pads: Vec::new(),
            caps: Vec::new(),
            autostart: true,
            autostart_gui: false,
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["transport"], "bt");
        assert_eq!(v["forward_device"], "Q15");
        assert_eq!(v["config_valid"], true);
        assert_eq!(v["battery"], 75);
        assert_eq!(v["charging"], "charging");
        assert_eq!(v["touch_mode"], "relative");
        assert_eq!(v["volume_seq"], 3);
        assert_eq!(v["volume"], 64);
        assert_eq!(v["muted"], false);
        assert_eq!(v["shot_seq"], 1);
        assert!(v["pads"].as_array().unwrap().is_empty());
        assert_eq!(v["autostart"], true);
        assert_eq!(v["autostart_gui"], false);
        // Battery is absent (null) until the pad reports one.
        let empty = Status {
            battery: None,
            charging: None,
            ..s
        };
        let e = serde_json::to_value(&empty).unwrap();
        assert!(e["battery"].is_null() && e["charging"].is_null());
    }

    /// Autostart flags round-trip: an older daemon's status JSON
    /// without the two keys deserializes with both false, and
    /// collect_status always serializes both keys with the machine's
    /// real (refreshed) registration state.
    #[test]
    fn status_autostart_round_trips() {
        let s = Status {
            pad: false,
            transport: String::new(),
            model: String::new(),
            jack: false,
            route: String::new(),
            bt_volume: 0,
            usb_volume: 0,
            forward: false,
            forward_device: String::new(),
            haptics: false,
            haptic_gain: 1.0,
            config_valid: true,
            config_error: String::new(),
            battery: None,
            charging: None,
            touch_mode: String::new(),
            shot_seq: 0,
            shot_path: String::new(),
            shot_err: String::new(),
            volume_seq: 0,
            volume: 0,
            muted: false,
            pads: Vec::new(),
            ignored_pads: Vec::new(),
            caps: Vec::new(),
            autostart: true,
            autostart_gui: true,
        };
        let mut v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["autostart"], true);
        assert_eq!(v["autostart_gui"], true);
        // An older daemon pushes neither key: serde defaults keep both
        // false so updated GUIs stay whole.
        v.as_object_mut().unwrap().remove("autostart");
        v.as_object_mut().unwrap().remove("autostart_gui");
        let back: Status = serde_json::from_value(v).unwrap();
        assert!(!back.autostart);
        assert!(!back.autostart_gui);

        // collect_status carries the machine's real flags: a schtasks
        // query is fine at connect time (get-status), never in the
        // periodic push path, which reads the same cache.
        crate::autostart::refresh();
        let st = collect_status(std::path::Path::new("Z:\\nonexistent-mdrv-ds.toml"));
        let sv = serde_json::to_value(&st).unwrap();
        let t = crate::autostart::cached();
        assert_eq!(sv["autostart"], t.daemon);
        assert_eq!(sv["autostart_gui"], t.gui);
    }

    #[test]
    fn pad_snapshot_carries_light_settings() {
        let p = PadSnapshot {
            identity: "a".into(),
            model: "dualsense".into(),
            transport: "usb".into(),
            brightness: Some(1),
            pattern: Some(-1),
            ..Default::default()
        };
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["brightness"], 1);
        assert_eq!(v["pattern"], -1);
        // Older daemons send neither field: defaults keep old GUIs whole.
        let old: PadSnapshot = serde_json::from_str(
            r#"{"identity":"a","model":"dualsense","transport":"usb","p1":true}"#,
        )
        .unwrap();
        assert_eq!(old.brightness, None);
        assert_eq!(old.pattern, None);
    }

    #[test]
    fn snapshot_color_keeps_off_distinct() {
        assert_eq!(snapshot_color(""), "");
        assert_eq!(snapshot_color("auto"), "");
        assert_eq!(snapshot_color("none"), "");
        assert_eq!(snapshot_color("off"), "off");
        assert_eq!(snapshot_color("Blue"), "blue");
        assert_eq!(snapshot_color("#00FFAA"), "#00ffaa");
        assert_eq!(snapshot_color("purple"), "");
    }

    #[test]
    fn log_ring_caps() {
        for i in 0..(LOG_CAP + 10) {
            capture_log(&format!("line {i}"));
        }
        let snap = log_snapshot();
        assert_eq!(snap.len(), LOG_CAP);
        assert_eq!(snap.last().unwrap(), &format!("line {}", LOG_CAP + 9));
    }

    #[test]
    fn reload_report_serializes() {
        let r = ReloadReport {
            ok: true,
            applied: vec!["bt.volume"],
            pending: vec!["bt.bitrate"],
            error: String::new(),
        };
        let v = out_reload(&r);
        assert_eq!(v["ok"], true);
        assert_eq!(v["applied"][0], "bt.volume");
        assert_eq!(v["pending"][0], "bt.bitrate");
    }

    /// Reload must report only keys that actually changed, split into
    /// live vs restart-only, and must not mutate the file.
    #[test]
    fn do_reload_diffs_against_running_config() {
        let _cfg_guard = TEST_CFG_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "mdrv-ds-reload-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[bt]\nvolume = 50\nbitrate = 160000\n").unwrap();
        seed_baseline(&crate::config::Settings::load(&path).unwrap());
        let shared = Shared::default();
        let engine = Arc::new(Mutex::new(crate::chords::Engine::new(&Default::default())));

        // Unchanged file -> nothing to report either way.
        let r = do_reload(&shared, &path, &engine);
        assert!(r.ok);
        assert!(r.applied.is_empty(), "applied: {:?}", r.applied);
        assert!(r.pending.is_empty(), "pending: {:?}", r.pending);

        // A live knob and a structural knob change.
        std::fs::write(&path, "[bt]\nvolume = 70\nbitrate = 192000\n").unwrap();
        let r = do_reload(&shared, &path, &engine);
        assert!(r.ok);
        assert_eq!(r.applied, vec!["bt.volume"]);
        assert_eq!(r.pending, vec!["bt.bitrate"]);
        // The dashboard was refreshed from the same file.
        assert_eq!(shared.status().bt_volume, 70);

        // Chords are rebuilt in place instead of needing a restart.
        assert!(engine.lock().unwrap().is_empty());
        std::fs::write(
            &path,
            "[bt]\nvolume = 70\nbitrate = 192000\n\n[chords]\nps = \"mouse:toggle\"\n",
        )
        .unwrap();
        let r = do_reload(&shared, &path, &engine);
        assert!(r.ok);
        assert!(r.applied.contains(&"chords"), "applied: {:?}", r.applied);
        assert!(!engine.lock().unwrap().is_empty());

        // Touch settings follow reloads too: the pad loop re-reads them
        // on its mode tick, so the report lists them under `applied`.
        std::fs::write(
            &path,
            "[bt]\nvolume = 70\nbitrate = 192000\n\n[chords]\nps = \"mouse:toggle\"\n\n[daemon]\ntouch_mode = \"absolute\"\n",
        )
        .unwrap();
        let r = do_reload(&shared, &path, &engine);
        assert!(r.ok);
        assert!(
            r.applied.iter().any(|s| *s == "daemon.touch"),
            "applied: {:?}",
            r.applied
        );
        assert!(r.pending.is_empty(), "pending: {:?}", r.pending);

        // Player order follows reloads too: [pads].p1 is re-evaluated
        // by the pad readers every tick, so the report lists it under
        // `applied`.
        std::fs::write(
            &path,
            "[bt]\nvolume = 70\nbitrate = 192000\n\n[chords]\nps = \"mouse:toggle\"\n\n[daemon]\ntouch_mode = \"absolute\"\n\n[pads]\np1 = \"pad-a\"\n",
        )
        .unwrap();
        let r = do_reload(&shared, &path, &engine);
        assert!(r.ok);
        assert!(
            r.applied.iter().any(|s| *s == "pads.p1"),
            "applied: {:?}",
            r.applied
        );
        assert!(r.pending.is_empty(), "pending: {:?}", r.pending);

        // The new values are the baseline now: nothing changed since.
        let r = do_reload(&shared, &path, &engine);
        assert!(r.applied.is_empty() && r.pending.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Player order: the registry keeps connection order, the status
    /// vec puts P1 first, cursor_owner resolves [pads].p1 against live
    /// identities (unknown identities fall back to first-connected),
    /// and the USB audio pad is the first DualSense over USB. Registry
    /// state is process-global, so the test cleans up after itself.
    #[test]
    fn player_order_follows_p1_config() {
        let _cfg_guard = TEST_CFG_LOCK.lock().unwrap();
        *RUNNING_CFG.lock().unwrap() = None;
        pad_connected("ds4usb", "dualshock4", "usb");
        pad_connected("dsbt", "dualsense", "bt");
        pad_connected("dsusb", "dualsense", "usb");

        // Default: first-connected owns the cursor.
        assert_eq!(cursor_owner().as_deref(), Some("ds4usb"));
        // Audio pad: the first DualSense over USB, never BT or DS4.
        assert!(!is_audio_pad("ds4usb"));
        assert!(!is_audio_pad("dsbt"));
        assert!(is_audio_pad("dsusb"));

        // A configured P1 that is connected: it owns the cursor.
        *RUNNING_CFG.lock().unwrap() = Some(crate::config::Settings {
            pads: crate::config::PadsCfg {
                p1: "dsusb".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(cursor_owner().as_deref(), Some("dsusb"));

        // An unknown P1 identity falls back to first-connected.
        *RUNNING_CFG.lock().unwrap() = Some(crate::config::Settings {
            pads: crate::config::PadsCfg {
                p1: "ghost".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        assert_eq!(cursor_owner().as_deref(), Some("ds4usb"));

        // The status listing puts P1 first and flags it.
        let st = collect_status(std::path::Path::new("Z:\\nonexistent-mdrv-ds.toml"));
        let ids: Vec<&str> = st.pads.iter().map(|p| p.identity.as_str()).collect();
        assert_eq!(ids, vec!["ds4usb", "dsbt", "dsusb"]);
        assert!(st.pads[0].p1);
        assert!(!st.pads[1].p1);
        assert!(!st.pads[2].p1);

        // A Make-P1 flip lands without reconnecting: config only.
        *RUNNING_CFG.lock().unwrap() = Some(crate::config::Settings {
            pads: crate::config::PadsCfg {
                p1: "dsusb".into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let st = collect_status(std::path::Path::new("Z:\\nonexistent-mdrv-ds.toml"));
        assert_eq!(st.pads[0].identity, "dsusb");
        assert_eq!(cursor_owner().as_deref(), Some("dsusb"));

        // Cleanup for the rest of the suite.
        *RUNNING_CFG.lock().unwrap() = None;
        pad_disconnected("ds4usb");
        pad_disconnected("dsbt");
        pad_disconnected("dsusb");
    }

    #[test]
    fn pad_cfg_text_upsert_updates_or_appends_the_table() {
        let base = "[pads]\np1 = ''\n\n[gui]\ncircle_confirm = true\n";
        let a = upsert_pad_cfg_text(base, "abc", "name", "Couch");
        assert!(a.contains("[pads.pad.\"abc\"]\nname = \"Couch\""));
        let b = upsert_pad_cfg_text(&a, "abc", "color", "blue");
        assert!(b.contains("[pads.pad.\"abc\"]\nname = \"Couch\"\ncolor = \"blue\""));
        let c = upsert_pad_cfg_text(&b, "abc", "name", "Desk");
        assert!(c.contains("name = \"Desk\""));
        assert!(!c.contains("name = \"Couch\""));
        // The result still parses as a full config.
        let s: crate::config::Settings = toml::from_str(&c).unwrap();
        assert_eq!(s.pads.pad["abc"].name, "Desk");
        assert_eq!(s.pads.pad["abc"].color, "blue");
        assert!(s.gui.circle_confirm);
    }

    #[test]
    fn ignore_set_round_trips() {
        add_ignored("pad-x");
        assert!(is_ignored("pad-x"));
        assert!(ignored_list().contains(&"pad-x".to_owned()));
        assert!(remove_ignored("pad-x"));
        assert!(!is_ignored("pad-x"));
    }
}
