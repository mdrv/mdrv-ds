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
    pub jack: bool,
    pub hp_volume: u8,
    pub bitrate: i32,
    pub seconds: u64,
    /// Use 0xFE in the control TLV (suppress the mic uplink / echo frames).
    pub no_mic: bool,
}

pub struct SinkStats {
    pub frames: u64,
    pub silence_frames: u64,
    pub dropped_pairs: u64,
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
    let mut encoder = OpusEncoder::new(160_000)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::Other, "opus encoder init failed"))?;
    if do_init {
        writer.write_raw(&bt::init_report_032(&[0u8; 63]))?;
    }
    let mut vol = StateBlock::new();
    vol.volumes(hp_volume, !jack);
    writer.write_state(&vol)?;

    let comp = if pitch_comp { 48000.0f32 / 45000.0f32 } else { 1.0 };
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
            let v = if silence { 0 } else { (phase.sin() * amplitude as f32) as i16 };
            pcm[s * 2] = v;
            pcm[s * 2 + 1] = v;
            phase += 2.0 * std::f32::consts::PI * freq / 48000.0;
            if phase > 2.0 * std::f32::consts::PI * 1000.0 {
                phase -= 2.0 * std::f32::consts::PI * 1000.0;
            }
        }
        let n = encoder.encode(&pcm, &mut frame).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::Other, "opus encode failed")
        })?;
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
    let mean = if samples > 0 { (sum / (samples * 2) as f64) as f32 } else { 0.0 };
    Ok((capture.sample_rate, packets, samples, peak, mean))
}
pub fn run(writer: &mut PadWriter, cfg: &SinkConfig) -> std::io::Result<SinkStats> {
    let frame_bytes = (cfg.bitrate / 800) as usize;
    if frame_bytes > OPUS_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bitrate too high for the 0x36 audio slot (max 160000)",
        ));
    }
    let mut capture = LoopbackCapture::start()?;
    let mut encoder = OpusEncoder::new(cfg.bitrate).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::Other, "opus encoder init failed")
    })?;
    let mut resampler = StereoResampler::new(capture.sample_rate, 45_000);
    println!(
        "sink: capturing default render endpoint @ {} Hz -> 45 kHz, Opus CBR {} ({} B/frame) -> 0x36",
        capture.sample_rate, cfg.bitrate, frame_bytes
    );

    // Volume unlock first (jack stays silent without it on PC-paired pads).
    let mut vol = StateBlock::new();
    vol.volumes(cfg.hp_volume, !cfg.jack);
    writer.write_state(&vol)?;

    let state = StateBlock::new();
    let hap = [0u8; 64];
    let mut opus_frame = vec![0u8; frame_bytes];
    let mut pcm = [0i16; 480 * 2];
    let mut accum: Vec<f32> = Vec::with_capacity(4800 * 2);
    let mut counter: u8 = 0xFF;
    let mut frames = 0u64;
    let mut silence_frames = 0u64;
    let mut dropped_pairs = 0u64;
    let mut since_volume = 0u32;
    let deadline = Instant::now() + Duration::from_secs(cfg.seconds);
    let mut next = Instant::now();
    loop {
        if Instant::now() >= deadline {
            break;
        }
        // Drain whatever capture produced so far.
        while let Ok(block) = capture.rx.try_recv() {
            let pairs = block.len() / 2;
            for p in 0..pairs {
                let (l, r) = (block[p * 2], block[p * 2 + 1]);
                for (ol, or_) in resampler.push(l, r) {
                    accum.push(ol);
                    accum.push(or_);
                }
            }
        }
        // Backlog guard: keep at most ~100 ms of resampled audio.
        if accum.len() > 9600 {
            dropped_pairs += (accum.len() - 9600) as u64 / 2;
            accum.drain(..accum.len() - 9600);
        }
        let have_real = accum.len() >= 960;
        if have_real {
            for s in 0..480 {
                for c in 0..2 {
                    let v = accum[s * 2 + c].clamp(-1.0, 1.0);
                    pcm[s * 2 + c] = (v * 32767.0) as i16;
                }
            }
            accum.drain(..960);
        } else {
            silence_frames += 1;
            pcm.fill(0);
        }
        let Some(n) = encoder.encode(&pcm, &mut opus_frame) else {
            return Err(std::io::Error::new(std::io::ErrorKind::Other, "opus encode failed"));
        };
        if n != frame_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("opus CBR violated: {n} != {frame_bytes}"),
            ));
        }
        let report = bt::audio_report_036_flags(
            writer.seq(),
            counter,
            &state,
            &hap,
            &opus_frame,
            cfg.jack,
            if cfg.no_mic { 0xFE } else { 0xFF },
        );
        writer.write_raw(&report)?;
        counter = counter.wrapping_add(1);
        frames += 1;
        since_volume += 1;
        if since_volume >= 256 {
            // ~2.7 s: re-assert the volume unlock (cheap, idempotent).
            writer.write_state(&vol)?;
            since_volume = 0;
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
    })
}
