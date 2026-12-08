//! M3 sink: WASAPI loopback -> resample to 45 kHz -> Opus CBR -> paced
//! 0x36 reports to the pad over Bluetooth (or the 0x02-twin over USB for
//! state only — audio is BT-only by protocol).
//!
//! Session discipline (the hard-learned hazard): the stream starts with a
//! volume-unlock 0x31 and ALWAYS ends with a recovery burst of idle 0x31
//! reports, so the pad never stays wedged in audio mode.

use crate::bt::{self, PadWriter, StateBlock, OPUS_BYTES};
use crate::opusenc::OpusEncoder;
use crate::resample::StereoResampler;
use crate::wasapi::LoopbackCapture;
use std::time::{Duration, Instant};

pub struct SinkConfig {
    pub route: crate::config::Route,
    pub hp_volume: u8,
    pub bitrate: i32,
    pub seconds: u64,
    /// Use 0xFE in the control TLV (suppress the mic uplink / echo frames).
    pub no_mic: bool,
    /// Derive haptics from the game process's RL/RR channels (requires
    /// process-loopback source; stereo fallback sends zero haptics).
    pub haptics: bool,
    /// Haptics PCM gain (1.0 = direct RL/RR average).
    pub haptic_gain: f32,
    /// Config path for live reload: `[bt] volume` (curve-mapped),
    /// `haptic_gain` and route re-apply at each ~2.7 s re-assert.
    /// None = no reload (CLI runs are flag-driven).
    pub cfg_path: Option<std::path::PathBuf>,
    /// Linux `speaker_output = "forward"` parity: while the jack is
    /// EMPTY, the game's music renders to an external device (USB DAC /
    /// desktop speakers) and the pad gets a silent Opus TLV (haptics
    /// continue); with the jack plugged, music returns to the headset.
    pub forward: bool,
    /// Friendly-name substring of the forward render endpoint
    /// (e.g. "JA11"); empty = default render device.
    pub forward_device: String,
    /// Forward endpoint buffer in ms (the fixed music delay).
    pub forward_buffer_ms: u32,
}

impl SinkConfig {
    /// Effective jack route right now (Auto follows the physical jack).
    fn jack_now(&self) -> bool {
        match self.route {
            crate::config::Route::Auto => crate::jack::jack_plugged(),
            crate::config::Route::Jack => true,
            crate::config::Route::Speaker => false,
        }
    }
}

pub struct SinkStats {
    pub frames: u64,
    pub silence_frames: u64,
    pub dropped_pairs: u64,
    /// Frames whose haptics TLV carried non-zero samples.
    pub haptic_frames: u64,
    /// Frames forwarded to the external endpoint (pad music silent).
    pub forwarded_frames: u64,
}

/// Box-average a mono haptics window into the 64 s8 samples of the 0x36
/// haptics TLV. Buckets are window/64 each (~8 input samples at the
/// 512-in/480-out cadence -> ~6 kHz haptic rate, mdrv-ds parity).
pub fn hap_from_window(window: &[f32], gain: f32) -> [u8; 64] {
    let mut out = [0u8; 64];
    if window.is_empty() {
        return out;
    }
    let n = window.len();
    for (i, slot) in out.iter_mut().enumerate() {
        let lo = n * i / 64;
        let hi = (n * (i + 1) / 64).max(lo + 1).min(n);
        let chunk = &window[lo..hi];
        let mean = chunk.iter().sum::<f32>() / chunk.len() as f32;
        let v = (mean * gain * 127.0).round().clamp(-128.0, 127.0) as i8;
        *slot = v as u8;
    }
    out
}

/// Phase-1 test tone (mdrv-ds audio.rs parity): optional session INIT
/// 0x32, volume unlock, then 440 Hz pitched x48/45 streamed as 0x35
/// ladder reports at the 10.667 ms cadence. Ends with the recovery
/// burst. Returns frames sent.
pub fn tone(
    writer: &mut PadWriter,
    seconds: u64,
    jack: bool,
    hp_volume: u8,
    do_init: bool,
    pitch_comp: bool,
    interval_us: u64,
    amplitude: i16,
    silence: bool,
) -> std::io::Result<u64> {
    let mut encoder = OpusEncoder::new(160_000).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::Other, "opus encoder init failed")
    })?;
    if do_init {
        writer.write_raw(&bt::init_report_032(&[0u8; 63]))?;
    }
    let mut vol = StateBlock::new();
    vol.volumes(hp_volume, !jack);
    writer.write_state(&vol)?;

    let comp = if pitch_comp {
        48000.0f32 / 45000.0f32
    } else {
        1.0
    };
    let freq = 440.0f32 * comp;
    let interval = Duration::from_micros(interval_us);
    let mut phase = 0.0f32;
    let mut pcm = [0i16; 480 * 2];
    let mut frame = [0u8; OPUS_BYTES];
    let mut counter: u8 = 0xFF;
    let mut since_volume = 0u32;
    let mut sent = 0u64;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut next = Instant::now();
    while Instant::now() < deadline {
        for s in 0..480 {
            let v = if silence {
                0
            } else {
                (phase.sin() * amplitude as f32) as i16
            };
            pcm[s * 2] = v;
            pcm[s * 2 + 1] = v;
            phase += 2.0 * std::f32::consts::PI * freq / 48000.0;
            if phase > 2.0 * std::f32::consts::PI * 1000.0 {
                phase -= 2.0 * std::f32::consts::PI * 1000.0;
            }
        }
        let n = encoder
            .encode(&pcm, &mut frame)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "opus encode failed"))?;
        if n != OPUS_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("opus CBR violated: {n} != {OPUS_BYTES}"),
            ));
        }
        let report = bt::audio_report_035(writer.seq(), counter, &frame, jack);
        writer.write_raw(&report)?;
        counter = counter.wrapping_add(2);
        sent += 1;
        since_volume += 1;
        if since_volume >= 256 {
            writer.write_state(&vol)?;
            since_volume = 0;
        }
        next += interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    writer.recover(10)?;
    Ok(sent)
}

/// Capture-side diagnostics: probe the default render endpoint for
/// `seconds` and report whether real audio flows (no pad writes).
pub fn probe(seconds: u64) -> std::io::Result<(u32, u64, u64, f32, f32)> {
    let mut capture = LoopbackCapture::start()?;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut packets = 0u64;
    let mut samples = 0u64;
    let mut peak = 0.0f32;
    let mut sum = 0.0f64;
    while Instant::now() < deadline {
        while let Ok(block) = capture.rx.try_recv() {
            packets += 1;
            samples += (block.len() / 2) as u64;
            for v in &block {
                let a = v.abs();
                if a > peak {
                    peak = a;
                }
                sum += a as f64;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mean = if samples > 0 {
        (sum / (samples * 2) as f64) as f32
    } else {
        0.0
    };
    Ok((capture.sample_rate, packets, samples, peak, mean))
}
/// Uniform view over the two capture sources (stereo cable / quad
/// process loopback).
trait AudioSource {
    fn sample_rate(&self) -> u32;
    fn channels(&self) -> usize;
    fn describe(&self) -> String;
    /// `Some(data)` = block (possibly empty: drained for now);
    /// `None` = source CLOSED (capture thread died, e.g. the game
    /// process exited) — the sink must stop so the daemon can re-target
    /// a fresh pid.
    fn next_block(&mut self) -> Option<Vec<f32>>;
    fn stop(&mut self);
}

impl AudioSource for LoopbackCapture {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn channels(&self) -> usize {
        2
    }
    fn describe(&self) -> String {
        "CABLE Output endpoint".to_string()
    }
    fn next_block(&mut self) -> Option<Vec<f32>> {
        match self.rx.try_recv() {
            Ok(v) => Some(v),
            Err(std::sync::mpsc::TryRecvError::Empty) => Some(Vec::new()),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        }
    }
    fn stop(&mut self) {
        LoopbackCapture::stop(self);
    }
}

impl AudioSource for crate::wasapi::ProcessCapture {
    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    fn channels(&self) -> usize {
        self.channels
    }
    fn describe(&self) -> String {
        "process loopback".to_string()
    }
    fn next_block(&mut self) -> Option<Vec<f32>> {
        match self.rx.try_recv() {
            Ok(v) => Some(v),
            Err(std::sync::mpsc::TryRecvError::Empty) => Some(Vec::new()),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        }
    }
    fn stop(&mut self) {
        crate::wasapi::ProcessCapture::stop(self);
    }
}

pub fn run(
    writer: &mut PadWriter,
    cfg: &SinkConfig,
    game_pid: Option<u32>,
) -> std::io::Result<SinkStats> {
    let frame_bytes = (cfg.bitrate / 800) as usize;
    if frame_bytes > OPUS_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bitrate too high for the 0x36 audio slot (max 160000)",
        ));
    }
    // Source: process loopback of the game (4 ch — real RL/RR haptics)
    // when available, else the CABLE Output capture (stereo, no haptics).
    let quad = match (cfg.haptics, game_pid) {
        (true, Some(pid)) => {
            let cap = crate::wasapi::ProcessCapture::start(pid, 4).ok();
            if cap.is_some() {
                crate::logln(&format!(
                    "sink: source = process loopback pid {pid} (4 ch, haptics from RL/RR)"
                ));
            }
            cap
        }
        _ => None,
    };
    let mut haptic_frames = 0u64;
    let (mut capture, mut hap_in, mut hap): (Box<dyn AudioSource>, Vec<f32>, [u8; 64]) = match quad
    {
        Some(cap) => (Box::new(cap), Vec::with_capacity(4800), [0u8; 64]),
        None => (Box::new(LoopbackCapture::start()?), Vec::new(), [0u8; 64]),
    };
    let mut encoder = OpusEncoder::new(cfg.bitrate).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::Other, "opus encoder init failed")
    })?;
    let mut resampler = StereoResampler::new(capture.sample_rate(), 45_000);
    crate::logln(&format!(
        "sink: capturing {} @ {} Hz -> 45 kHz, Opus CBR {} ({} B/frame) -> 0x36",
        capture.describe(),
        capture.sample_rate(),
        cfg.bitrate,
        frame_bytes
    ));

    // Volume unlock + routing first (jack stays silent without the unlock
    // on PC-paired pads). The route is re-evaluated every frame (Auto
    // follows the physical jack) and re-engaged on every transition.
    let mut cur_vol = cfg.hp_volume;
    let mut vol = StateBlock::new();
    vol.audio_route(cur_vol, cfg.jack_now());
    writer.write_state(&vol)?;
    let mut last_route = cfg.jack_now();
    let mut haptic_gain = cfg.haptic_gain;
    // Live reload: refresh volume/haptics gain from the config file.
    let reload =
        |cfg: &SinkConfig, vol: &mut StateBlock, cur_vol: &mut u8, gain: &mut f32, jack: bool| {
            let Some(p) = &cfg.cfg_path else { return };
            let bt = crate::config::Settings::load_or_default(p).bt;
            *gain = bt.haptic_gain;
            *cur_vol = crate::config::vol_byte(bt.volume, bt.curve);
            vol.audio_route(*cur_vol, jack);
        };

    let mut opus_frame = vec![0u8; frame_bytes];
    // Pre-encoded silence frame: used while forwarding (pad gets a valid
    // 0x36 to keep haptics flowing; music plays on the external device).
    let mut silence_frame = vec![0u8; frame_bytes];
    {
        let pcm0 = [0i16; 480 * 2];
        if let Some(n) = encoder.encode(&pcm0, &mut silence_frame) {
            if n == frame_bytes {
                opus_frame.copy_from_slice(&silence_frame);
            }
        }
    }
    let mut forward: Option<crate::wasapi::ForwardRender> = None;
    let mut forward_dead = false;
    if cfg.forward {
        match crate::wasapi::ForwardRender::start(&cfg.forward_device, cfg.forward_buffer_ms) {
            Ok(Some(f)) => {
                crate::logln(&format!(
                    "sink: forward -> {} (buffer {} ms)",
                    f.describe, cfg.forward_buffer_ms
                ));
                // keep it alive - the match arm used to log-and-DROP the
                // render thread, leaving forward=None forever (pad always
                // played, JA11 always silent)
                forward = Some(f);
            }
            Ok(None) => {}
            Err(e) => crate::logln(&format!(
                "sink: forward unavailable ({e}) - pad keeps the music"
            )),
        }
    }
    let mut pcm = [0i16; 480 * 2];
    let mut accum: Vec<f32> = Vec::with_capacity(4800 * 2);
    let mut counter: u8 = 0xFF;
    let mut frames = 0u64;
    let mut silence_frames = 0u64;
    let mut forwarded_frames = 0u64;
    let mut dropped_pairs = 0u64;
    let mut since_volume = 0u32;
    let mut pid_check = 0u32;
    let mut status_check = 0u32;
    // Game-pid liveness runs on a BACKGROUND poller thread: tasklist
    // costs 200-300 ms, and doing that inline stalled the sink loop
    // every ~1 s (audible dropouts). The sink only reads the atomic.
    let live_pid = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(game_pid.unwrap_or(0)));
    let poll_stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let _poller = game_pid.map(|_| {
        let lp = live_pid.clone();
        let ps = poll_stop.clone();
        std::thread::spawn(move || loop {
            if ps.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let pid = crate::wasapi::find_process_pid("ffxvi.exe").unwrap_or(0);
            lp.store(pid, std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(2000));
        })
    });
    let deadline = Instant::now() + Duration::from_secs(cfg.seconds);
    let mut next = Instant::now();
    loop {
        if Instant::now() >= deadline {
            break;
        }
        // Route first (Auto follows the physical jack latch): decides both
        // the report routing state and whether music forwards off-pad.
        let route_now = cfg.jack_now();
        if route_now != last_route {
            crate::logln(&format!(
                "sink: route -> {}",
                if route_now { "jack" } else { "speaker" }
            ));
            vol.audio_route(cur_vol, route_now);
            let _ = writer.write_state(&vol);
            last_route = route_now;
        }
        // A dead render thread must fall back to the pad, never eat music.
        let forward_on = forward.is_some() && !forward_dead && !route_now;
        // Drain whatever capture produced so far. None = source closed
        // (game exited) — stop the stream so the daemon re-targets.
        let source_alive = loop {
            match capture.next_block() {
                Some(block) if !block.is_empty() => {
                    let ch = capture.channels();
                    if forward_on {
                        if let Some(f) = forward.as_ref() {
                            // feed the render endpoint the raw 48k stereo
                            let mut stereo = Vec::with_capacity(block.len() / ch * 2);
                            for f2 in 0..block.len() / ch {
                                stereo.push(block[f2 * ch]);
                                stereo.push(block[f2 * ch + 1]);
                            }
                            if f.tx.send(stereo).is_err() {
                                // render thread died: fall back to the pad
                                crate::logln(
                                    "sink: forward render died - falling back to pad audio",
                                );
                                forward_dead = true;
                            }
                        }
                    }
                    for f in 0..block.len() / ch {
                        let (l, r) = (block[f * ch], block[f * ch + 1]);
                        if ch >= 4 {
                            // RL/RR haptic intent, averaged to mono (Linux parity).
                            hap_in.push((block[f * ch + 2] + block[f * ch + 3]) * 0.5);
                        }
                        if forward_on {
                            continue; // music bypasses the pad path
                        }
                        for (ol, or_) in resampler.push(l, r) {
                            accum.push(ol);
                            accum.push(or_);
                        }
                    }
                }
                Some(_) => break true, // drained for now
                None => break false,   // capture thread died
            }
        };
        if !source_alive {
            crate::logln("sink: source closed (game process exited?) - ending stream");
            break;
        }
        // A terminated process's loopback does NOT disconnect — it just
        // delivers silence. The background poller tracks the game pid;
        // a mismatch ends the stream so the daemon re-targets. (This
        // check is a non-blocking atomic read — the tasklist spawn lives
        // on the poller thread.)
        if let Some(pid) = game_pid {
            pid_check += 1;
            if pid_check >= 100 {
                pid_check = 0;
                let live = live_pid.load(std::sync::atomic::Ordering::Relaxed);
                if live != pid {
                    crate::logln(&format!(
                        "sink: game pid {pid} gone or replaced (now {live}) - ending stream for re-target"
                    ));
                    break;
                }
            }
        }
        // Backlog guard: keep at most ~100 ms of resampled audio / haptics.
        if accum.len() > 9600 {
            dropped_pairs += (accum.len() - 9600) as u64 / 2;
            accum.drain(..accum.len() - 9600);
        }
        if hap_in.len() > 4800 {
            hap_in.drain(..hap_in.len() - 4800);
        }
        if forward_on {
            // Pad music silent (pre-encoded silence frame reused);
            // haptics keep flowing; music is on the forward endpoint.
            forwarded_frames += 1;
            accum.clear();
            pcm.fill(0);
            if !hap_in.is_empty() {
                hap = hap_from_window(&hap_in, haptic_gain);
                if hap.iter().any(|&v| v != 0) {
                    haptic_frames += 1;
                }
                hap_in.clear();
            }
            opus_frame.copy_from_slice(&silence_frame);
        } else {
            let have_real = accum.len() >= 960;
            if have_real {
                for s in 0..480 {
                    for c in 0..2 {
                        let v = accum[s * 2 + c].clamp(-1.0, 1.0);
                        pcm[s * 2 + c] = (v * 32767.0) as i16;
                    }
                }
                accum.drain(..960);
                if !hap_in.is_empty() {
                    hap = hap_from_window(&hap_in, haptic_gain);
                    if hap.iter().any(|&v| v != 0) {
                        haptic_frames += 1;
                    }
                    hap_in.clear();
                }
            } else {
                silence_frames += 1;
                pcm.fill(0);
                hap = [0u8; 64];
            }
            let Some(n) = encoder.encode(&pcm, &mut opus_frame) else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    "opus encode failed",
                ));
            };
            if n != frame_bytes {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Other,
                    format!("opus CBR violated: {n} != {frame_bytes}"),
                ));
            }
        }
        let report = bt::audio_report_036_flags(
            writer.seq(),
            counter,
            &vol, // routing state rides every report (mdrv-ds sink_merge63 parity)
            &hap,
            &opus_frame,
            route_now,
            if cfg.no_mic { 0xFE } else { 0xFF },
        );
        writer.write_raw(&report)?;
        counter = counter.wrapping_add(1);
        frames += 1;
        since_volume += 1;
        if since_volume >= 256 {
            // ~2.7 s: re-assert the volume/routing unlock (cheap,
            // idempotent) and pick up live [bt] config edits.
            reload(cfg, &mut vol, &mut cur_vol, &mut haptic_gain, last_route);
            writer.write_state(&vol)?;
            since_volume = 0;
        }
        status_check += 1;
        if status_check >= 470 {
            // ~5 s heartbeat: what the sink believes, for live debugging.
            status_check = 0;
            crate::logln(&format!(
                "sink: hb frames={frames} fwd_on={} route_jack={} fwd_frames={forwarded_frames} hap_frames={haptic_frames} silent={silence_frames}",
                forward.is_some() && !forward_dead && !route_now,
                route_now,
            ));
        }
        next += bt::SEND_INTERVAL;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }

    // Session discipline: never leave the pad expecting 0x36 cadence.
    writer.recover(10)?;
    capture.stop();
    Ok(SinkStats {
        frames,
        silence_frames,
        dropped_pairs,
        haptic_frames,
        forwarded_frames,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_route_flag_table() {
        // The PROVEN shape: all volume enables + audio2 ON (the vds
        // one-sided table left the headphone amp unconfigured on this
        // firmware); routing comes from the path bits + TLV tag.
        let mut s = bt::StateBlock::new();
        s.audio_route(100, true);
        assert_eq!(s.0[0] & 0xF0, 0xF0, "all volume enables set");
        assert_eq!(s.0[7] & 0x30, 0x00, "path bits = jack");
        assert_eq!(s.0[1] & 0x80, 0x80, "audio2 on");
        assert_eq!(s.0[4], 100, "state[4] hp vol");
        let mut s = bt::StateBlock::new();
        s.audio_route(100, false);
        assert_eq!(s.0[0] & 0xF0, 0xF0, "all volume enables set");
        assert_eq!(s.0[5], 100, "state[5] spk vol");
        assert_eq!(s.0[7] & 0x30, 0x30, "path bits = speaker");
        assert_eq!(s.0[1] & 0x80, 0x80, "audio2 on");
        // neither route claims rumble/trigger authority
        assert_eq!(s.0[0] & 0x0F, 0x00);
    }

    #[test]
    fn haptics_window_maps_to_64_buckets() {
        // 512-sample window (48k input per 480-sample output frame):
        // constant 1.0 * gain 1.0 -> all buckets max out at 127.
        let w = vec![1.0f32; 512];
        let h = hap_from_window(&w, 1.0);
        assert!(h.iter().all(|&v| v == 127));
        // half amplitude -> 64ish
        let w = vec![0.5f32; 512];
        let h = hap_from_window(&w, 1.0);
        assert!(h.iter().all(|&v| (v as i8).abs() == 64));
        // alternating sign -> averages near zero
        let w: Vec<f32> = (0..512)
            .map(|i| if i % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let h = hap_from_window(&w, 1.0);
        assert!(h.iter().all(|&v| (v as i8).abs() <= 1));
        // gain scales and clamps
        let w = vec![0.9f32; 512];
        let h = hap_from_window(&w, 2.0);
        assert!(h.iter().all(|&v| v == 127));
        // empty window -> zeros
        assert!(hap_from_window(&[], 1.0).iter().all(|&v| v == 0));
    }

    #[test]
    fn haptics_sparse_window_covers_all_buckets() {
        // window shorter than 64 still fills every bucket
        let w = vec![0.25f32; 10];
        let h = hap_from_window(&w, 1.0);
        assert_eq!(h.len(), 64);
        assert!(h.iter().all(|&v| (v as i8).abs() == 32));
    }
}
