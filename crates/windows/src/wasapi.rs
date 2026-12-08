//! WASAPI capture via the `wasapi` crate (replaces the hand-rolled COM
//! FFI, which tripped over ReleaseBuffer ABI quirks). Prefers the
//! VB-CABLE "CABLE Output" capture endpoint (the canonical consumption
//! side; loopback of the virtual render endpoint does not deliver
//! packets), falls back to the default capture device. The stream is
//! initialized as 48 kHz stereo f32 with format conversion, so consumers
//! always see that shape.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use wasapi::{DeviceCollection, Direction, SampleType, ShareMode, WaveFormat};

pub struct LoopbackCapture {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    pub rx: std::sync::mpsc::Receiver<Vec<f32>>,
    pub sample_rate: u32,
}

impl LoopbackCapture {
    pub fn start() -> std::io::Result<LoopbackCapture> {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let (rate_tx, rate_rx) = std::sync::mpsc::channel::<u32>();
        let stop = Arc::new(AtomicBool::new(false));
        let thr_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            if let Err(e) = capture_thread(tx, rate_tx, thr_stop) {
                eprintln!("wasapi: capture thread error: {e}");
            }
        });
        let sample_rate = rate_rx.recv_timeout(Duration::from_secs(3)).map_err(|e| {
            std::io::Error::new(std::io::ErrorKind::Other, format!("capture start: {e}"))
        })?;
        Ok(LoopbackCapture {
            stop,
            handle: Some(handle),
            rx,
            sample_rate,
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for LoopbackCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn capture_thread(
    tx: std::sync::mpsc::Sender<Vec<f32>>,
    rate_tx: std::sync::mpsc::Sender<u32>,
    stop: Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error>> {
    wasapi::initialize_mta().ok();
    let collection = DeviceCollection::new(&Direction::Capture)?;
    let mut device = None;
    let mut n = collection.get_nbr_devices()?;
    for i in 0..n {
        let d = collection.get_device_at_index(i)?;
        if d.get_friendlyname()?
            .to_ascii_lowercase()
            .contains("cable output")
        {
            device = Some(d);
            break;
        }
    }
    let device = match device {
        Some(d) => {
            eprintln!("wasapi: capturing from {}", d.get_friendlyname()?);
            d
        }
        None => {
            let d = wasapi::get_default_device(&Direction::Capture)?;
            eprintln!(
                "wasapi: capturing from default capture device {}",
                d.get_friendlyname()?
            );
            d
        }
    };
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| format!("get_iaudioclient: {e}"))?;
    let fmt = client
        .get_mixformat()
        .map_err(|e| format!("get_mixformat: {e}"))?;
    let rate = fmt.get_samplespersec();
    let channels = fmt.get_nchannels() as usize;
    eprintln!(
        "wasapi: mix format {rate} Hz, {channels} ch, {} bits",
        fmt.get_bitspersample()
    );
    if fmt.get_subformat().map_err(|e| format!("subformat: {e}"))? != SampleType::Float {
        return Err("capture endpoint mix format is not IEEE float".into());
    }
    let _ = rate_tx.send(rate);
    client
        .initialize_client(&fmt, 0, &Direction::Capture, &ShareMode::Shared, true)
        .map_err(|e| format!("initialize_client: {e}"))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| format!("set_get_eventhandle: {e}"))?;
    client
        .start_stream()
        .map_err(|e| format!("start_stream: {e}"))?;
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| format!("get_audiocaptureclient: {e}"))?;
    let blockalign = fmt.get_blockalign() as usize;
    let mut buf = vec![0u8; blockalign * 4800]; // 100 ms headroom
    while !stop.load(Ordering::Relaxed) {
        let frames_next = capture.get_next_nbr_frames()?;
        match frames_next {
            Some(nf) if nf > 0 => {
                let need = blockalign * nf as usize;
                if buf.len() < need {
                    buf.resize(need, 0);
                }
                let (got, flags) = capture
                    .read_from_device(&mut buf)
                    .map_err(|e| format!("read_from_device: {e}"))?;
                if got > 0 {
                    let bytes = &buf[..got as usize * blockalign];
                    let float_bytes = channels * 4;
                    let mut block = Vec::with_capacity(got as usize * 2);
                    if flags.silent {
                        block.resize(got as usize * 2, 0.0);
                    } else {
                        for pair in bytes.chunks_exact(float_bytes) {
                            let ch: Vec<f32> = pair
                                .chunks_exact(4)
                                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                                .collect();
                            let l = ch[0];
                            let r = if channels >= 2 { ch[1] } else { l };
                            block.push(l);
                            block.push(r);
                        }
                    }
                    if tx.send(block).is_err() {
                        break;
                    }
                }
            }
            _ => {
                // The event fires when a packet is ready; poll fallback.
                let _ = event.wait_for_event(20);
            }
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Per-channel statistics from one process's audio (process loopback).
pub struct LoopbackStats {
    pub channels: usize,
    pub sample_rate: u32,
    pub frames: u64,
    /// Peak absolute sample value per channel.
    pub peak: Vec<f32>,
    /// Frames per channel where |sample| exceeded -80 dBFS.
    pub active: Vec<u64>,
}

/// Capture a process's audio via WASAPI process loopback (virtual
/// endpoint, independent of any real device) and report per-channel
/// activity. The caller REQUESTS the format — the engine converts — so
/// channel count here is what we asked for, and energy in the extra
/// channels is the signal (e.g. FF16's RL/RR haptic intent at ch3/4).
pub fn probe_process(
    pid: u32,
    seconds: u64,
    channels: usize,
) -> Result<LoopbackStats, Box<dyn std::error::Error>> {
    wasapi::initialize_mta().ok();
    // NOTE: the crate's `include_tree` docs are INVERTED relative to its
    // code — false selects EXCLUDE_TARGET_PROCESS_TREE (everything EXCEPT
    // the target: guaranteed silence). true = INCLUDE_TARGET_PROCESS_TREE
    // (the process + children), which is what we want.
    let mut client = wasapi::AudioClient::new_application_loopback_client(pid, true)
        .map_err(|e| format!("process loopback activation: {e} (pid {pid} alive?)"))?;
    let fmt = WaveFormat::new(32, 32, &SampleType::Float, 48_000, channels, None);
    client
        .initialize_client(&fmt, 0, &Direction::Capture, &ShareMode::Shared, true)
        .map_err(|e| format!("initialize_client: {e}"))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| format!("set_get_eventhandle: {e}"))?;
    client
        .start_stream()
        .map_err(|e| format!("start_stream: {e}"))?;
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| format!("get_audiocaptureclient: {e}"))?;
    let blockalign = fmt.get_blockalign() as usize;
    let mut buf = vec![0u8; blockalign * 4800];
    let mut stats = LoopbackStats {
        channels: channels as usize,
        sample_rate: 48_000,
        frames: 0,
        peak: vec![0.0; channels as usize],
        active: vec![0; channels as usize],
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(seconds);
    while std::time::Instant::now() < deadline {
        let frames_next = capture.get_next_nbr_frames()?;
        match frames_next {
            Some(nf) if nf > 0 => {
                let need = blockalign * nf as usize;
                if buf.len() < need {
                    buf.resize(need, 0);
                }
                let (got, flags) = capture
                    .read_from_device(&mut buf)
                    .map_err(|e| format!("read_from_device: {e}"))?;
                let n = got as usize;
                if n > 0 && !flags.silent {
                    let bytes = &buf[..n * blockalign];
                    for frame in bytes.chunks_exact(blockalign) {
                        stats.frames += 1;
                        for (c, smp) in frame.chunks_exact(4).enumerate() {
                            let v = f32::from_le_bytes([smp[0], smp[1], smp[2], smp[3]]).abs();
                            if v > stats.peak[c] {
                                stats.peak[c] = v;
                            }
                            if v > 1e-4 {
                                stats.active[c] += 1;
                            }
                        }
                    }
                }
            }
            _ => {
                let _ = event.wait_for_event(100);
            }
        }
    }
    let _ = client.stop_stream();
    Ok(stats)
}

/// Continuous process-loopback capture (4 ch f32 interleaved @ 48 kHz):
/// the game's own render mix, pre-endpoint, independent of the default
/// device. Channels 3/4 carry FF16's RL/RR haptic intent when the game
/// opened its quad stream — this is the ONLY real (non-synthesized)
/// haptics source on Windows Bluetooth.
pub struct ProcessCapture {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    pub rx: std::sync::mpsc::Receiver<Vec<f32>>,
    pub sample_rate: u32,
    pub channels: usize,
}

impl ProcessCapture {
    /// Request 4 channels (extra channels stay silent if the source is
    /// narrower — no fake upmix, so silence in ch3/4 is meaningful).
    pub fn start(pid: u32, channels: usize) -> std::io::Result<ProcessCapture> {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let stop = Arc::new(AtomicBool::new(false));
        let thr_stop = stop.clone();
        let handle = std::thread::spawn(move || {
            if let Err(e) = process_capture_thread(pid, channels, tx, thr_stop) {
                eprintln!("wasapi: process capture thread error: {e}");
            }
        });
        Ok(ProcessCapture {
            stop,
            handle: Some(handle),
            rx,
            sample_rate: 48_000,
            channels,
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn process_capture_thread(
    pid: u32,
    channels: usize,
    tx: std::sync::mpsc::Sender<Vec<f32>>,
    stop: Arc<AtomicBool>,
) -> Result<(), Box<dyn std::error::Error>> {
    wasapi::initialize_mta().ok();
    // See probe_process for the crate's inverted include_tree semantics.
    let mut client = wasapi::AudioClient::new_application_loopback_client(pid, true)
        .map_err(|e| format!("process loopback activation: {e}"))?;
    let fmt = WaveFormat::new(32, 32, &SampleType::Float, 48_000, channels, None);
    // Small explicit capture buffer (the default can add fixed latency to
    // the forwarded music).
    client
        .initialize_client(
            &fmt,
            200_000, // 20 ms in 100-ns units
            &Direction::Capture,
            &ShareMode::Shared,
            true,
        )
        .map_err(|e| format!("initialize_client: {e}"))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| format!("set_get_eventhandle: {e}"))?;
    client
        .start_stream()
        .map_err(|e| format!("start_stream: {e}"))?;
    let capture = client
        .get_audiocaptureclient()
        .map_err(|e| format!("get_audiocaptureclient: {e}"))?;
    let blockalign = fmt.get_blockalign() as usize;
    let mut buf = vec![0u8; blockalign * 4800];
    while !stop.load(Ordering::Relaxed) {
        let frames_next = capture.get_next_nbr_frames()?;
        match frames_next {
            Some(nf) if nf > 0 => {
                let need = blockalign * nf as usize;
                if buf.len() < need {
                    buf.resize(need, 0);
                }
                let (got, flags) = capture
                    .read_from_device(&mut buf)
                    .map_err(|e| format!("read_from_device: {e}"))?;
                if got > 0 && !flags.silent {
                    let bytes = &buf[..got as usize * blockalign];
                    let mut block = Vec::with_capacity(got as usize * channels);
                    for smp in bytes.chunks_exact(4) {
                        block.push(f32::from_le_bytes([smp[0], smp[1], smp[2], smp[3]]));
                    }
                    if tx.send(block).is_err() {
                        break;
                    }
                }
            }
            _ => {
                let _ = event.wait_for_event(100);
            }
        }
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Find a process id by image name (e.g. "ffxvi.exe") via tasklist.
pub fn find_process_pid(name: &str) -> Option<u32> {
    let out = std::process::Command::new("tasklist")
        .args(["/FI", &format!("IMAGENAME eq {name}"), "/FO", "CSV", "/NH"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let fields: Vec<&str> = line.split("\",\"").collect();
        if fields.len() >= 2 && fields[0].trim_matches('"').eq_ignore_ascii_case(name) {
            return fields[1].parse().ok();
        }
    }
    None
}

// ---- forward render (Linux `speaker_output = "forward"` parity) -----------

/// Plays stereo f32 48 kHz audio on a RENDER endpoint (e.g. a USB DAC).
/// The BT sink feeds it the game's FL/FR when the pad's speaker would
/// otherwise be the target (jack empty); the pad then gets a silent
/// Opus TLV while haptics continue uninterrupted.
pub struct ForwardRender {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
    pub tx: std::sync::mpsc::Sender<Vec<f32>>,
    pub describe: String,
}

impl ForwardRender {
    /// `device_substring`: case-insensitive friendly-name match; empty =
    /// the default render device. `buffer_ms` = endpoint buffer (the
    /// fixed delay).
    pub fn start(device_substring: &str, buffer_ms: u32) -> std::io::Result<Option<ForwardRender>> {
        let (tx, rx) = std::sync::mpsc::channel::<Vec<f32>>();
        let stop = Arc::new(AtomicBool::new(false));
        let thr_stop = stop.clone();
        let want = device_substring.trim().to_ascii_lowercase();
        let (dtx, drx) = std::sync::mpsc::channel::<Result<String, String>>();
        let handle = std::thread::spawn(move || {
            // All WASAPI objects stay inside this thread (they are !Send).
            if let Err(e) = render_setup_and_loop(&want, rx, thr_stop, buffer_ms, &|d| {
                let _ = dtx.send(Ok(d));
            }) {
                let _ = dtx.send(Err(e));
            }
        });
        match drx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(describe)) => Ok(Some(ForwardRender {
                stop,
                handle: Some(handle),
                tx,
                describe,
            })),
            Ok(Err(e)) => Err(std::io::Error::new(std::io::ErrorKind::Other, e)),
            Err(_) => Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "forward render setup timed out",
            )),
        }
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for ForwardRender {
    fn drop(&mut self) {
        self.stop();
    }
}

fn render_setup_and_loop(
    want: &str,
    rx: std::sync::mpsc::Receiver<Vec<f32>>,
    stop: Arc<AtomicBool>,
    buffer_ms: u32,
    report: &dyn Fn(String),
) -> Result<(), String> {
    wasapi::initialize_mta().ok();
    let collection =
        DeviceCollection::new(&Direction::Render).map_err(|e| format!("render enum: {e}"))?;
    let mut device = None;
    if want.is_empty() {
        device = Some(
            wasapi::get_default_device(&Direction::Render)
                .map_err(|e| format!("default render: {e}"))?,
        );
    } else {
        for i in 0..collection.get_nbr_devices().unwrap_or(0) {
            let d = match collection.get_device_at_index(i) {
                Ok(d) => d,
                Err(_) => continue,
            };
            if let Ok(name) = d.get_friendlyname() {
                if name.to_ascii_lowercase().contains(want) {
                    device = Some(d);
                    break;
                }
            }
        }
    }
    let device = device.ok_or_else(|| format!("no render endpoint matching '{want}'"))?;
    let describe = device.get_friendlyname().unwrap_or_else(|_| "?".into());
    report(describe.clone());
    let mut client = device
        .get_iaudioclient()
        .map_err(|e| format!("get_iaudioclient: {e}"))?;
    let fmt = client
        .get_mixformat()
        .map_err(|e| format!("mixformat: {e}"))?;
    let channels = fmt.get_nchannels() as usize;
    let _rate = fmt.get_samplespersec();
    if channels < 2 {
        return Err(format!("render mix is {channels} ch"));
    }
    client
        .initialize_client(
            &fmt,
            (buffer_ms as i64) * 10_000, // ms -> 100-ns units
            &Direction::Render,
            &ShareMode::Shared,
            true,
        )
        .map_err(|e| format!("init: {e}"))?;
    let event = client
        .set_get_eventhandle()
        .map_err(|e| format!("event: {e}"))?;
    struct SendHandle(wasapi::Handle);
    // The event handle is a kernel HANDLE — valid across threads; the
    // crate's NonNull wrapper just predates a Send impl.
    unsafe impl Send for SendHandle {}
    let event = SendHandle(event);
    let render = client
        .get_audiorenderclient()
        .map_err(|e| format!("renderclient: {e}"))?;
    let blockalign = fmt.get_blockalign() as usize;
    crate::logln(&format!(
        "sink: forward buffer = {} frames ({:.0} ms) on {}",
        client.get_bufferframecount().unwrap_or(0),
        client.get_bufferframecount().unwrap_or(0) as f64 / fmt.get_samplespersec() as f64 * 1000.0,
        describe
    ));
    // Event-driven render REQUIRES a pre-filled buffer before Start —
    // starting on an empty buffer fails (or never fires the event). The
    // pre-fill IS the fixed latency (music queues behind it), so the
    // buffer must stay small - the default (engine/driver chosen) can be
    // ~1 SECOND on some USB DACs.
    let buf_frames = client
        .get_bufferframecount()
        .map_err(|e| format!("bufferframecount: {e}"))? as usize;
    let silence = vec![0u8; buf_frames * blockalign];
    render
        .write_to_device(buf_frames, &silence, None)
        .map_err(|e| format!("pre-fill: {e}"))?;
    client.start_stream().map_err(|e| format!("start: {e}"))?;
    // Report success ONLY after the endpoint is live — the spawner takes
    // the first channel message as the setup verdict.
    report(describe.clone());
    // ring of pending stereo f32 samples
    let mut ring: std::collections::VecDeque<f32> = std::collections::VecDeque::new();
    let mut write_errs = 0u32;
    const RING_CAP: usize = 19_200; // ~200 ms of stereo pairs at 48k
    while !stop.load(Ordering::Relaxed) {
        // drain everything pending into the ring (drop oldest on overflow)
        loop {
            match rx.try_recv() {
                Ok(block) => {
                    for v in block {
                        if ring.len() >= RING_CAP {
                            ring.pop_front();
                        }
                        ring.push_back(v);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let _ = client.stop_stream();
                    return Ok(());
                }
            }
        }
        // write as much as the endpoint accepts: pairs -> endpoint channels
        let avail = client.get_available_space_in_frames().unwrap_or(0) as usize;
        if avail > 0 {
            let pairs = ring.len() / 2;
            let frames = pairs.min(avail);
            if frames > 0 {
                let mut buf = vec![0u8; frames * blockalign];
                for f in 0..frames {
                    let l = ring.pop_front().unwrap_or(0.0);
                    let r = ring.pop_front().unwrap_or(0.0);
                    for c in 0..channels {
                        let v = if c == 0 {
                            l
                        } else if c == 1 {
                            r
                        } else {
                            0.0
                        };
                        let b = v.to_le_bytes();
                        buf[f * blockalign + c * 4..f * blockalign + c * 4 + 4].copy_from_slice(&b);
                    }
                }
                // A failing write means the endpoint died (USB DAC unplugged:
                // Windows mints a NEW endpoint on replug). Exit so the
                // spawner re-opens against the fresh endpoint - silently
                // looping here would mute the device forever.
                if render.write_to_device(frames, &buf, None).is_err() {
                    write_errs += 1;
                    if write_errs >= 10 {
                        crate::logln(
                            "forward render: endpoint writes failing - closing for re-open",
                        );
                        let _ = client.stop_stream();
                        return Ok(());
                    }
                } else {
                    write_errs = 0;
                }
            }
        }
        let _ = event.0.wait_for_event(5);
    }
    let _ = client.stop_stream();
    Ok(())
}

/// Render endpoints: (friendly name, is default, mix-format channels,
/// mix-format rate). The shared-mix channel count decides whether the
/// game's quad stream survives (channels beyond the mix get folded).
pub fn describe_render_endpoints(
) -> Result<Vec<(String, bool, u16, u32)>, Box<dyn std::error::Error>> {
    wasapi::initialize_mta().ok();
    let collection = DeviceCollection::new(&Direction::Render)?;
    let default = wasapi::get_default_device(&Direction::Render)?;
    let default_name = default.get_friendlyname()?;
    let mut out = Vec::new();
    for i in 0..collection.get_nbr_devices()? {
        let d = collection.get_device_at_index(i)?;
        let name = d.get_friendlyname()?;
        let is_default = name == default_name;
        let (ch, rate) = match d.get_iaudioclient().and_then(|c| c.get_mixformat()) {
            Ok(fmt) => (fmt.get_nchannels(), fmt.get_samplespersec()),
            Err(_) => (0, 0),
        };
        out.push((name, is_default, ch, rate));
    }
    Ok(out)
}
