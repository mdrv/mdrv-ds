//! Streaming linear resampler, stereo f32. The pad DAC runs at 45 kHz
//! while hosts capture at the mix rate (usually 48 kHz): content must be
//! resampled to 45 kHz so it plays at true pitch for the 480-sample /
//! 10.667 ms Opus cadence (mdrv-ds: "generate pitch * 48/45").

pub struct StereoResampler {
    step: f64,
    pos: f64,
    last: (f32, f32),
    primed: bool,
}

impl StereoResampler {
    /// `from` = source sample rate, `to` = 45000.
    pub fn new(from: u32, to: u32) -> StereoResampler {
        StereoResampler {
            step: from as f64 / to as f64,
            pos: 0.0,
            last: (0.0, 0.0),
            primed: false,
        }
    }

    /// Feed one input pair; returns the output pairs it unlocked.
    pub fn push(&mut self, l: f32, r: f32) -> Vec<(f32, f32)> {
        let mut out = Vec::new();
        if !self.primed {
            self.last = (l, r);
            self.primed = true;
            return out;
        }
        while self.pos < 1.0 {
            let t = self.pos as f32;
            let il = self.last.0 + (l - self.last.0) * t;
            let ir = self.last.1 + (r - self.last.1) * t;
            out.push((il, ir));
            self.pos += self.step;
        }
        self.pos -= 1.0;
        self.last = (l, r);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_passthrough() {
        let mut r = StereoResampler::new(48000, 48000);
        let first = r.push(0.5, -0.5);
        assert!(first.is_empty());
        let out = r.push(0.7, -0.7);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0], (0.5, -0.5));
    }

    #[test]
    fn ratio_48k_to_45k() {
        let mut r = StereoResampler::new(48000, 45000);
        let mut total = 0usize;
        for i in 0..48000 {
            total += r.push(i as f32, i as f32).len();
        }
        // 48000 in -> ~45000 out, within linear-rounding slack.
        let diff = (total as i64 - 45000).abs();
        assert!(diff <= 16, "total={total}");
    }
}
