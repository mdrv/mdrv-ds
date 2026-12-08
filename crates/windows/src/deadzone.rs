use crate::config::InputCfg;

/// Radial dead-zone parameters (mirrors the Linux proxy's `[input]` keys).
#[derive(Debug, Clone, Copy)]
pub struct DzCfg {
    pub enabled: bool,
    pub inner_dz: f64,
    pub outer_dz: f64,
    pub curve: f64,
}

impl Default for DzCfg {
    fn default() -> Self {
        Self {
            enabled: true,
            inner_dz: 0.08,
            outer_dz: 0.04,
            curve: 1.0,
        }
    }
}

impl From<&InputCfg> for DzCfg {
    fn from(i: &InputCfg) -> Self {
        DzCfg {
            enabled: i.enabled,
            inner_dz: i.inner_dz,
            outer_dz: i.outer_dz,
            curve: i.curve,
        }
    }
}

/// Transform the stick bytes of a DualSense input report in place.
/// Recognized shapes only:
///   USB  0x01, 64 B — sticks at bytes 1..5
///   BT   0x31, 78 B — sticks at bytes 2..6
/// Buttons, triggers, sensors and everything else are left untouched,
/// as are all unrecognized report shapes.
pub fn transform_report(buf: &mut [u8], dz: &DzCfg) -> bool {
    if !dz.enabled {
        return false;
    }
    match (buf.len(), buf[0]) {
        (64, 0x01) => {
            stick_pair(&mut buf[1..5], dz);
            true
        }
        (78, 0x31) => {
            stick_pair(&mut buf[2..6], dz);
            true
        }
        _ => false,
    }
}

/// Raw stick quadruple of a recognized report: [lx, ly, rx, ry].
pub fn sticks(buf: &[u8]) -> Option<[u8; 4]> {
    match (buf.len(), buf[0]) {
        (64, 0x01) => Some([buf[1], buf[2], buf[3], buf[4]]),
        (78, 0x31) => Some([buf[2], buf[3], buf[4], buf[5]]),
        _ => None,
    }
}

fn stick_pair(b: &mut [u8], dz: &DzCfg) {
    let (mut lx, mut ly) = decode(b[0], b[1]);
    let (mut rx, mut ry) = decode(b[2], b[3]);
    radial(&mut lx, &mut ly, dz.inner_dz, dz.outer_dz, dz.curve);
    radial(&mut rx, &mut ry, dz.inner_dz, dz.outer_dz, dz.curve);
    let (a, c) = encode(lx, ly);
    let (e, g) = encode(rx, ry);
    b[0] = a;
    b[1] = c;
    b[2] = e;
    b[3] = g;
}

fn decode(h: u8, v: u8) -> (f64, f64) {
    ((h as f64 - 128.0) / 128.0, (v as f64 - 128.0) / 128.0)
}

fn encode(x: f64, y: f64) -> (u8, u8) {
    (
        (x * 128.0 + 128.0).round().clamp(0.0, 255.0) as u8,
        (y * 128.0 + 128.0).round().clamp(0.0, 255.0) as u8,
    )
}

/// Radial inner+outer dead zone. `inner_dz` zeroes the center, `outer_dz`
/// saturates the rim; magnitude is rescaled linearly between them and
/// `curve` is applied to the rescaled magnitude (1.0 = linear).
pub fn radial(x: &mut f64, y: &mut f64, inner: f64, outer: f64, curve: f64) {
    let inner = inner.clamp(0.0, 0.9);
    let outer = outer.clamp(0.0, 0.9);
    let m = x.hypot(*y).min(1.0);
    if m <= 1e-9 {
        *x = 0.0;
        *y = 0.0;
        return;
    }
    let out = if m <= inner {
        0.0
    } else if m + outer >= 1.0 {
        1.0
    } else {
        (m - inner) / (1.0 - inner - outer)
    };
    let k = out.powf(curve.max(0.01)) / m;
    *x *= k;
    *y *= k;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dz(inner: f64, outer: f64, curve: f64) -> DzCfg {
        DzCfg {
            enabled: true,
            inner_dz: inner,
            outer_dz: outer,
            curve,
        }
    }

    fn usb_report(lx: u8, ly: u8, rx: u8, ry: u8) -> Vec<u8> {
        let mut v = vec![0u8; 64];
        v[0] = 0x01;
        v[1] = lx;
        v[2] = ly;
        v[3] = rx;
        v[4] = ry;
        v
    }

    #[test]
    fn identity_is_exact_roundtrip() {
        let cfg = dz(0.0, 0.0, 1.0);
        for h in [0u8, 1, 32, 127, 128, 129, 200, 254, 255] {
            for v in [0u8, 64, 128, 200, 255] {
                let mut buf = usb_report(h, v, v, h);
                assert!(transform_report(&mut buf, &cfg));
                assert_eq!(&buf[1..5], &[h, v, v, h]);
            }
        }
    }

    #[test]
    fn center_snaps_to_neutral() {
        let cfg = dz(0.2, 0.0, 1.0);
        let mut buf = usb_report(132, 124, 128, 128);
        assert!(transform_report(&mut buf, &cfg));
        assert_eq!(&buf[1..5], &[128, 128, 128, 128]);
    }

    #[test]
    fn rim_saturates_with_outer() {
        let cfg = dz(0.0, 0.1, 1.0);
        let mut buf = usb_report(255, 128, 128, 128);
        assert!(transform_report(&mut buf, &cfg));
        assert_eq!(buf[1], 255);
        let mut buf = usb_report(245, 128, 128, 128);
        assert!(transform_report(&mut buf, &cfg));
        assert_eq!(buf[1], 255);
    }

    #[test]
    fn output_never_exceeds_u8_range() {
        let cfg = dz(0.1, 0.05, 2.5);
        for h in 0..=255u8 {
            for v in 0..=255u8 {
                let mut buf = usb_report(h, v, v, h);
                assert!(transform_report(&mut buf, &cfg));
            }
        }
    }

    #[test]
    fn bt_shape_transformed_at_offset_2() {
        let cfg = dz(1.0, 0.0, 1.0);
        let mut buf = vec![0u8; 78];
        buf[0] = 0x31;
        buf[2] = 200;
        buf[3] = 60;
        buf[4] = 128;
        buf[5] = 128;
        assert!(transform_report(&mut buf, &cfg));
        assert_eq!(&buf[2..6], &[128, 128, 128, 128]);
    }

    #[test]
    fn other_shapes_ignored() {
        let cfg = dz(0.5, 0.0, 1.0);
        let mut buf = vec![0u8; 32];
        assert!(!transform_report(&mut buf, &cfg));
        let mut buf = vec![0u8; 64];
        buf[0] = 0x31;
        assert!(!transform_report(&mut buf, &cfg));
    }

    #[test]
    fn disabled_passthrough() {
        let cfg = DzCfg {
            enabled: false,
            ..dz(0.5, 0.0, 1.0)
        };
        let mut buf = usb_report(255, 0, 128, 128);
        assert!(!transform_report(&mut buf, &cfg));
        assert_eq!(&buf[1..5], &[255, 0, 128, 128]);
    }
}
