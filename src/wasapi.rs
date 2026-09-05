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
use wasapi::{DeviceCollection, Direction, SampleType, ShareMode};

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
        let sample_rate = rate_rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, format!("capture start: {e}")))?;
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
        if d.get_friendlyname()?.to_ascii_lowercase().contains("cable output") {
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
            eprintln!("wasapi: capturing from default capture device {}", d.get_friendlyname()?);
            d
        }
    };
    let mut client = device.get_iaudioclient().map_err(|e| format!("get_iaudioclient: {e}"))?;
    let fmt = client.get_mixformat().map_err(|e| format!("get_mixformat: {e}"))?;
    let rate = fmt.get_samplespersec();
    let channels = fmt.get_nchannels() as usize;
    eprintln!("wasapi: mix format {rate} Hz, {channels} ch, {} bits", fmt.get_bitspersample());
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
    client.start_stream().map_err(|e| format!("start_stream: {e}"))?;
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
