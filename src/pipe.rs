//! Named-pipe control/status server (`\\.\pipe\mdrv-ds`), JSON-line
//! protocol v1. The GUI (mdrv-ds-gui) connects as a client.
//!
//! Design notes:
//! - Blocking pipe instances (thread per client session); no tokio.
//! - The daemon pushes a status snapshot on change (version counter);
//!   clients can also ask (`get-status`).
//! - `reload` re-reads config.toml and reports which knobs applied live.
//!   Knobs re-read per cycle by the routing loop / BT sink apply within
//!   ~2 s; structural knobs (devices, buffers, bitrate, chords, touch)
//!   need a daemon restart - the GUI knows that list statically and
//!   marks those fields "restart required".
//! - Log lines land in a global ring (cap 200) via `logln`, so the GUI
//!   shows the same lines daemon.log gets.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub const PIPE_NAME: &str = "\\\\.\\pipe\\mdrv-ds";
pub const PROTO: u32 = 1;
const LOG_CAP: usize = 200;
const INSTANCES: u32 = 8;

// ---------------------------------------------------------------- status

/// Live snapshot of everything the GUI dashboard shows. Serialized as
/// the `status` object of a `status` event.
#[derive(Serialize, Clone, PartialEq)]
pub struct Status {
    pub pad: bool,
    /// "bt" | "usb" | "" (no pad)
    pub transport: String,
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
}

#[derive(Serialize, Clone)]
pub struct ReloadReport {
    pub ok: bool,
    /// knobs that apply live within ~2 s of the reload
    pub applied: Vec<&'static str>,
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
    fn snapshot(&self) -> (Status, u64) {
        (self.status.lock().unwrap().clone(), self.version.load(Ordering::Relaxed))
    }
}

// ------------------------------------------------------------- log ring

static LOG_RING: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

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

// ------------------------------------------------------ status + reload

/// Collects a fresh [`Status`] from live daemon state + a fresh config
/// read. Called every 2 s by the daemon's poller thread.
pub fn collect_status(cfg_path: &std::path::Path) -> Status {
    let (config_valid, config_error, s) = match crate::config::Settings::load(cfg_path) {
        Ok(s) => (true, String::new(), s),
        Err(e) => {
            let mut msg = e.to_string();
            if msg.len() > 160 {
                msg.truncate(160);
            }
            (false, msg, crate::config::Settings::load_or_default(cfg_path))
        }
    };
    let pad = crate::pad::find_pads().into_iter().next();
    let transport = pad
        .as_ref()
        .map(|p| crate::bt::Transport::from_path(&p.path))
        .map(|t| match t {
            crate::bt::Transport::Usb => "usb",
            crate::bt::Transport::Bt => "bt",
        })
        .unwrap_or("")
        .to_owned();
    Status {
        pad: pad.is_some(),
        transport,
        jack: crate::jack::jack_plugged(),
        route: match s.bt.route {
            crate::config::Route::Auto => "auto",
            crate::config::Route::Jack => "jack",
            crate::config::Route::Speaker => "speaker",
        }
        .to_owned(),
        bt_volume: s.bt.volume,
        usb_volume: s.usb.volume,
        forward: s.bt.forward,
        forward_device: s.bt.forward_device.clone(),
        haptics: s.bt.haptics,
        haptic_gain: s.bt.haptic_gain,
        config_valid,
        config_error,
    }
}

/// Re-reads config.toml and reports which knobs applied live. Live =
/// knobs the routing loop / BT sink re-read per cycle (route, volumes +
/// curve, haptic gain, forward-mute); everything structural is the
/// GUI's static "restart required" list, not ours to repeat here.
pub fn do_reload(cfg_path: &std::path::Path) -> ReloadReport {
    match crate::config::Settings::load(cfg_path) {
        Ok(_) => ReloadReport {
            ok: true,
            applied: vec![
                "bt.route",
                "bt.volume",
                "usb.route",
                "usb.volume",
                "bt.haptic_gain",
            ],
            error: String::new(),
        },
        Err(e) => ReloadReport {
            ok: false,
            applied: Vec::new(),
            error: e.to_string(),
        },
    }
}

// ----------------------------------------------------------------- wire

#[derive(Deserialize)]
struct In {
    v: u32,
    cmd: String,
}

fn out_hello() -> serde_json::Value {
    serde_json::json!({ "event": "hello", "proto": PROTO })
}
fn out_status(s: &Status) -> serde_json::Value {
    serde_json::json!({ "event": "status", "status": s, "log": log_snapshot() })
}
fn out_reload(r: &ReloadReport) -> serde_json::Value {
    serde_json::json!({ "event": "reload", "ok": r.ok, "applied": r.applied, "error": r.error })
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
}

impl Client {
    /// One JSON message + '\n'; false on write failure (client gone).
    fn write(&self, v: &serde_json::Value) -> bool {
        let mut line = v.to_string();
        line.push('\n');
        let b = line.as_bytes();
        let mut n = 0u32;
        let ok = unsafe {
            WriteFile(self.h, b.as_ptr(), b.len() as u32, &mut n, std::ptr::null()) == 1
        };
        ok && n as usize == b.len()
    }
}

struct Srv {
    shared: Arc<Shared>,
    clients: Mutex<Vec<Arc<Client>>>,
    reload: Mutex<Box<dyn Fn() -> ReloadReport + Send>>,
}

/// Spawns the accept loop + status pusher; returns immediately.
pub fn spawn(shared: Arc<Shared>, reload: Box<dyn Fn() -> ReloadReport + Send>) {
    let srv = Arc::new(Srv {
        shared,
        clients: Mutex::new(Vec::new()),
        reload: Mutex::new(reload),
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
        let connected =
            unsafe { ConnectNamedPipe(h, std::ptr::null()) } == 1
                || unsafe { crate::ffi::GetLastError() } == ERROR_PIPE_CONNECTED;
        if !connected {
            unsafe { crate::ffi::CloseHandle(h) };
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        }
        let c = Arc::new(Client {
            h,
            out: Mutex::new(VecDeque::new()),
        });
        srv.clients.lock().unwrap().push(c.clone());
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
                        return cleanup(&srv, &c);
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
                std::thread::sleep(std::time::Duration::from_millis(50));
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
                    Ok(m) => dispatch(&srv, &m.cmd),
                    Err(e) => out_error(&format!("bad json: {e}")),
                };
                if !c.write(&reply) {
                    return cleanup(&srv, &c);
                }
            }
            if acc.len() > 64 * 1024 {
                return cleanup(&srv, &c); // runaway line, drop the client
            }
        }
        cleanup(&srv, &c);
    }
}

fn dispatch(srv: &Srv, cmd: &str) -> serde_json::Value {
    match cmd {
        "get-status" => out_status(&srv.shared.status.lock().unwrap()),
        "reload" => out_reload(&(srv.reload.lock().unwrap())()),
        "ping" => serde_json::json!({ "event": "pong" }),
        other => out_error(&format!("unknown cmd: {other}")),
    }
}

fn cleanup(srv: &Srv, c: &Arc<Client>) {
    srv.clients
        .lock()
        .unwrap()
        .retain(|x| Arc::ptr_eq(x, c) == false);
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
            let n = srv.clients.lock().unwrap().len();
            for c in srv.clients.lock().unwrap().iter() {
                c.out.lock().unwrap().push_back(msg.clone());
            }
            crate::logln(&format!("[pipe] push v{v} enqueued for {n} client(s)"));
        }
    }
}

// --------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_client_msg() {
        let m: In = serde_json::from_str(r#"{"v":1,"cmd":"get-status"}"#).unwrap();
        assert_eq!(m.cmd, "get-status");
        assert!(serde_json::from_str::<In>(r#"{"v":2,"cmd":"x"}"#).is_ok()); // version checked at dispatch
        assert!(serde_json::from_str::<In>(r#"{"cmd":"x"}"#).is_err()); // missing v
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
        };
        let v = serde_json::to_value(&s).unwrap();
        assert_eq!(v["transport"], "bt");
        assert_eq!(v["forward_device"], "Q15");
        assert_eq!(v["config_valid"], true);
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
            error: String::new(),
        };
        let v = serde_json::to_value(&r).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["applied"][0], "bt.volume");
    }
}
