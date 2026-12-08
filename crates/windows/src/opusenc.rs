//! libopus CBR encoder wrapper (audiopus_sys / vendored libopus).
//! Mirrors mdrv-ds audio.rs: 48 kHz stereo, CBR, VBR off, exact frame
//! sizes (bitrate/800 bytes per 10 ms frame: 160k -> 200 B, 96k -> 120 B).

use audiopus_sys as opus;

const OPUS_APPLICATION_AUDIO: i32 = 2049;
const OPUS_SET_BITRATE_REQUEST: i32 = 4002;
// opus 1.6 renumbered the VBR ctl (4006); <=1.5 used 4004. Try both.
const OPUS_SET_VBR_NEW: i32 = 4006;
const OPUS_SET_VBR_OLD: i32 = 4004;

pub struct OpusEncoder {
    st: *mut opus::OpusEncoder,
}

unsafe impl Send for OpusEncoder {}

impl OpusEncoder {
    /// `bitrate` in bits/s; frame size = bitrate / 800 bytes (max 200 for
    /// the 0x36 audio slot).
    pub fn new(bitrate: i32) -> Option<OpusEncoder> {
        if !(6000..=160_000).contains(&bitrate) || bitrate % 800 != 0 {
            return None;
        }
        unsafe {
            let mut err: i32 = 0;
            let st = opus::opus_encoder_create(48000, 2, OPUS_APPLICATION_AUDIO, &mut err);
            if st.is_null() || err < 0 {
                return None;
            }
            opus::opus_encoder_ctl(st, OPUS_SET_BITRATE_REQUEST, bitrate);
            if opus::opus_encoder_ctl(st, OPUS_SET_VBR_NEW, 0) != 0 {
                opus::opus_encoder_ctl(st, OPUS_SET_VBR_OLD, 0);
            }
            Some(OpusEncoder { st })
        }
    }

    pub fn frame_bytes(&self, bitrate: i32) -> usize {
        (bitrate / 800) as usize
    }

    /// Encode one interleaved stereo 480-sample frame; CBR implies the
    /// returned count equals the frame size exactly.
    pub fn encode(&mut self, pcm_i16: &[i16], out: &mut [u8]) -> Option<usize> {
        let n = unsafe {
            opus::opus_encode(
                self.st,
                pcm_i16.as_ptr(),
                480,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if n <= 0 {
            None
        } else {
            Some(n as usize)
        }
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        unsafe {
            opus::opus_encoder_destroy(self.st);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cbr_frame_is_exact() {
        let mut enc = OpusEncoder::new(160_000).expect("encoder");
        let pcm = [0i16; 960];
        let mut out = [0u8; 200];
        let n = enc.encode(&pcm, &mut out).expect("encode silence");
        assert_eq!(n, 200);
        let mut out = [0u8; 120];
        assert!(OpusEncoder::new(96_000).is_some());
        let _ = &mut out;
    }

    #[test]
    fn rejects_non_cbr_friendly_bitrates() {
        assert!(OpusEncoder::new(155_555).is_none());
    }
}
