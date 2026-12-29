//! Chords-only reader for the VIRTUAL pads ViGEmBus creates while a
//! Moonlight/Sunshine stream is active. Two shapes exist: the virtual
//! Xbox 360 pad, and the virtual DualShock 4 pad — the PS4 Moonlight
//! client announces a PlayStation controller, so Sunshine emulates a
//! DS4 (`vid_054c&pid_05c4`) instead of the X360 pad. Either way the
//! stream's guide flag arrives as the virtual pad's Guide/PS button,
//! face/shoulder presses as its native bytes; this module matches the
//! pad and translates its input report into a 64-byte DualSense USB
//! report, so the UNCHANGED chord engine ([crate::chords::Engine])
//! fires the daemon's usual PS-led chords during streamed games.
//!
//! Strictly chords-only: no output reports ever reach the virtual pad
//! (no LEDs, no rumble, no keep-alive), and it never enters the PADS
//! registry, the Pads panel or status snapshots — the game reads the
//! ViGEm pad directly and must not see us. For the same reason the
//! engine's swallow masks are meaningless here: masking our private
//! copy of the report cannot hide a button from a game that never
//! goes through us, so the reader executes whatever [Engine::step]
//! fires, straight through the daemon's shared action runner.

use crate::ffi::*;

/// Serviced-marker identity for the stream reader in the daemon's
/// known-pads list. Not a real pad identity: the virtual pad is never
/// registered anywhere user-visible, this only stops the 2 s
/// discovery loop from spawning a second reader while one is alive.
pub const STREAM_IDENTITY: &str = "vigem-stream";

/// The XUSB (Xbox 360) gamepad bytes, as the ViGEmBus virtual pad
/// delivers them: `[0]` 0x00, `[1]` 0x14, `[2]` dpad up 0x01 / down
/// 0x02 / left 0x04 / right 0x08, start 0x10, back 0x20, L3 0x40,
/// R3 0x80; `[3]` LB 0x01, RB 0x02, guide 0x04, (0x08 reserved), A
/// 0x10, B 0x20, X 0x40, Y 0x80; `[4]` LT, `[5]` RT; `[6..14]`
/// LX/LY/RX/RY i16 LE. This is the documented assumed layout, so a
/// mismatch is diagnosable from the reader's one-shot warning.
const XUSB_FRAME_LEN: usize = 14;
/// What `InputReportByteLength` the gamepad collection may report.
/// The frame above is the 14 bytes every variant carries; the rest
/// is how the collection pads it, which differs between the XUSB
/// packet the bus emulates (20 bytes with six reserved) and whether
/// hidclass prepends a report-id byte: 14 / 20 bare, 15 / 21 with
/// the id. [xusb_frame] locates the `00 14` header inside whichever
/// arrives, so all four are read the same way.
const XUSB_INPUT_REPORT_LENS: [u16; 4] = [14, 15, 20, 21];

/// Which virtual-pad flavor one interface speaks. Only the report
/// translation differs; everything downstream is the same DualSense
/// frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamFlavor {
    /// ViGEmBus virtual Xbox 360 pad (`vid_045e&pid_028e&ig_NN`).
    Xusb,
    /// ViGEmBus virtual DualShock 4 pad (`vid_054c&pid_05c4`), the
    /// shape Sunshine picks when the client reports a PlayStation
    /// controller.
    Ds4,
}

/// One ViGEmBus virtual gamepad interface worth reading.
#[derive(Debug, Clone)]
pub struct StreamPad {
    pub path: String,
    pub input_report_len: u16,
    pub flavor: StreamFlavor,
}

/// ViGEmBus virtual-gamepad match on an ALREADY-lowercased device
/// path. Two flavors, each with a virtual-only marker so a physical
/// pad sharing the ids never matches:
///
/// - XUSB: the bus names its instances `ig_NN`, and a physical wired
///   Xbox 360 pad shares vid/pid but not that marker.
/// - DS4: the virtual DualShock 4 enumerates as a SINGLE non-composite
///   devnode (`pid_05c4` with no MI segment); a physical DualShock 4
///   v1 shares vid/pid but is composite (`&mi_00`).
pub fn stream_lower_matches(l: &str) -> bool {
    flavor_from_path(l).is_some()
}

/// Which flavor an already-lowercased device path speaks, or `None`
/// when it is not a virtual stream pad.
pub fn flavor_from_path(l: &str) -> Option<StreamFlavor> {
    if l.contains("vid_045e&pid_028e&ig_") {
        return Some(StreamFlavor::Xusb);
    }
    if l.contains("vid_054c&pid_05c4") && !l.contains("&mi_") {
        return Some(StreamFlavor::Ds4);
    }
    None
}

/// Case-insensitive convenience wrapper (like
/// [crate::pad::path_matches_dualsense]).
pub fn stream_path_matches(s: &str) -> bool {
    stream_lower_matches(&s.to_ascii_lowercase())
}

/// Every ViGEmBus virtual-gamepad interface present right now with
/// its caps: the raw material both [find_stream_pad] and
/// [stream_pad_present] answer from. One enumeration pass, so the
/// daemon's diagnostic never costs a second SetupAPI walk.
fn stream_interfaces() -> Vec<(String, crate::ffi::HidpCaps)> {
    let trace = std::env::var("MDRV_PAD_DEBUG").as_deref() == Ok("1");
    let mut out = Vec::new();
    // SAFETY: plain SetupAPI/HID enumeration over present interfaces,
    // same probe pattern as find_pads: every path goes through
    // SetupDiDestroyDeviceInfoList below, and probe_caps closes the
    // handles it opens.
    unsafe {
        let set = SetupDiGetClassDevsW(
            &GUID_DEVINTERFACE_HID,
            std::ptr::null(),
            0,
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set == 0 || set == -1 {
            return out;
        }
        let mut index = 0u32;
        loop {
            let mut did = SpDeviceInterfaceData::new();
            if SetupDiEnumDeviceInterfaces(
                set,
                std::ptr::null(),
                &GUID_DEVINTERFACE_HID,
                index,
                &mut did,
            ) == 0
            {
                break;
            }
            index += 1;
            let Some(path) = crate::pad::interface_path(set, &did) else {
                continue;
            };
            if !stream_path_matches(&path) {
                continue;
            }
            let Some((caps, _serial)) = crate::pad::probe_caps(&path) else {
                if trace {
                    eprintln!("stream: caps probe failed for {path}");
                }
                continue;
            };
            if trace {
                eprintln!(
                    "stream: iface {path} page={:#x} usage={:#x} in={}",
                    caps.usage_page, caps.usage, caps.input_report_byte_length
                );
            }
            out.push((path, caps));
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// True while any ViGEmBus virtual-gamepad interface exists, whether
/// or not its caps fit what [find_stream_pad] reads. Lets the daemon
/// say "a stream pad is here but unreadable" instead of staying silent.
pub fn stream_pad_present() -> bool {
    !stream_interfaces().is_empty()
}

/// Smallest DS4 input collection accepted: the 64-byte ViGEm report,
/// and a padded collection can only be longer.
const DS4_INPUT_REPORT_LEN: u16 = 64;

/// The first present ViGEmBus virtual gamepad interface whose caps say
/// Generic-Desktop / Game Pad and whose flavor's input length fits
/// (XUSB: one of the accepted 14/15/20/21 collections; DS4: the
/// 64-byte report or longer). None while no stream is up — the pad
/// only exists while the host keeps the stream alive. One stream at a
/// time: the daemon runs one chords reader, so the first match wins.
pub fn find_stream_pad() -> Option<StreamPad> {
    for (path, caps) in stream_interfaces() {
        let Some(flavor) = flavor_from_path(&path.to_ascii_lowercase()) else {
            continue;
        };
        if caps.usage_page != crate::pad::USAGE_PAGE_GENERIC_DESKTOP
            || caps.usage != crate::pad::USAGE_GAMEPAD
        {
            continue;
        }
        let len_ok = match flavor {
            StreamFlavor::Xusb => XUSB_INPUT_REPORT_LENS.contains(&caps.input_report_byte_length),
            StreamFlavor::Ds4 => caps.input_report_byte_length >= DS4_INPUT_REPORT_LEN,
        };
        if len_ok {
            return Some(StreamPad {
                path,
                input_report_len: caps.input_report_byte_length,
                flavor,
            });
        }
    }
    None
}

/// The XUSB gamepad bytes inside one HID input report: the `00 14`
/// header sits at offset 0 (bare frame) or 1 (hidclass's report-id
/// byte in front), and the 14-byte frame follows it. `None` for a
/// report without the header at either spot or too short to carry the
/// frame — dropped by the reader, logged once per device, never fed
/// to the engine half-translated. The offset is read from the bytes
/// rather than from `InputReportByteLength` so a padded and an
/// unpadded collection of the same length are still told apart.
pub fn xusb_frame(report: &[u8]) -> Option<&[u8]> {
    for offset in [0usize, 1] {
        let Some(head) = report.get(offset..offset + XUSB_FRAME_LEN) else {
            continue;
        };
        if head[0] == 0x00 && head[1] == 0x14 {
            return Some(head);
        }
    }
    None
}

/// The idle DualSense USB frame: report id 0x01, sticks centered, hat
/// neutral, triggers empty. The engine has no "pad disconnected"
/// heuristic to satisfy (buttons::down reads only the byte/bit offsets
/// below), but a plausible idle frame keeps the synthesized reports
/// honest.
pub fn idle_usb_report() -> [u8; 64] {
    let mut r = [0u8; 64];
    r[0] = 0x01;
    r[1..5].fill(128); // LX LY RX RY centered
    r[8] = 0x08; // hat: neutral
    r
}

/// Translate one XUSB frame (as [xusb_frame] returns it: the `00 14`
/// header first, then the 14-byte gamepad frame) into `out` as a
/// DualSense USB report — the exact bytes [crate::buttons::Btn::usb_loc]
/// reads and the chords tests build by hand:
///
/// ```text
/// XUSB                          -> DualSense USB   (engine Btn)
/// [3] guide  0x04               -> [10] 0x01       Ps      <- the stream's guide flag
/// [3] A      0x10               -> [8]  0x20       Cross
/// [3] B      0x20               -> [8]  0x40       Circle
/// [3] X      0x40               -> [8]  0x10       Square
/// [3] Y      0x80               -> [8]  0x80       Triangle
/// [2] back   0x20               -> [9]  0x10       Create (share)
/// [2] start  0x10               -> [9]  0x20       Options
/// [3] LB     0x01               -> [9]  0x01       L1
/// [3] RB     0x02               -> [9]  0x02       R1
/// [2] L3     0x40               -> [9]  0x40       L3
/// [2] R3     0x80               -> [9]  0x80       R3
/// [2] dpad   up/down/left/right -> [8]  hat nibble (engine reads no hat)
/// ```
///
/// LT/RT and the sticks stay neutral on purpose: streamed games hold
/// triggers constantly (throttle, aim), and a mapped RT would arrive
/// as a held DualSense R2 — firing a bound R2 chord the moment the
/// player presses Guide. Chords are button-led; nothing reads the
/// analog bytes of these frames.
pub fn xusb_to_dualsense(report: &[u8], out: &mut [u8; 64]) {
    debug_assert!(report.len() >= XUSB_FRAME_LEN);
    *out = idle_usb_report();
    let b2 = report[2];
    let b3 = report[3];
    if b3 & 0x04 != 0 {
        out[10] |= 0x01; // guide -> PS
    }
    if b3 & 0x10 != 0 {
        out[8] |= 0x20; // A -> cross
    }
    if b3 & 0x20 != 0 {
        out[8] |= 0x40; // B -> circle
    }
    if b3 & 0x40 != 0 {
        out[8] |= 0x10; // X -> square
    }
    if b3 & 0x80 != 0 {
        out[8] |= 0x80; // Y -> triangle
    }
    if b3 & 0x01 != 0 {
        out[9] |= 0x01; // LB -> L1
    }
    if b3 & 0x02 != 0 {
        out[9] |= 0x02; // RB -> R1
    }
    if b2 & 0x40 != 0 {
        out[9] |= 0x40; // L3 -> L3
    }
    if b2 & 0x80 != 0 {
        out[9] |= 0x80; // R3 -> R3
    }
    if b2 & 0x10 != 0 {
        out[9] |= 0x20; // start -> options
    }
    if b2 & 0x20 != 0 {
        out[9] |= 0x10; // back -> create/share
    }
    out[8] = (out[8] & 0xF0) | hat_from_dpad(b2 & 0x0F);
}

/// XUSB dpad bits (up 0x01 / down 0x02 / left 0x04 / right 0x08,
/// combinable) -> the DualSense hat nibble: N 0, NE 1, E 2, SE 3,
/// S 4, SW 5, W 6, NW 7; 8 = neutral. Pure fidelity — the chord
/// engine has no Btn for the arrows and never reads this nibble.
fn hat_from_dpad(d: u8) -> u8 {
    match d & 0x0F {
        0x01 => 0, // up
        0x09 => 1, // up + right
        0x08 => 2, // right
        0x0A => 3, // down + right
        0x02 => 4, // down
        0x06 => 5, // down + left
        0x04 => 6, // left
        0x05 => 7, // up + left
        _ => 8,    // nothing pressed
    }
}

/// The DS4 virtual-pad report, as observed live: 64 bytes with the
/// `01` report id first. Only the first 12 bytes matter here:
///
/// ```text
/// [1..5] LX LY RX RY (0x80 centered)
/// [5]    hat nibble (8 = neutral) | square 0x10 | cross 0x20
///        | circle 0x40 | triangle 0x80
/// [6]    L1 0x01 | R1 0x02 | L2 0x04 | R2 0x08 | share 0x10
///        | options 0x20 | L3 0x40 | R3 0x80
/// [7]    PS 0x01 | touchpad click 0x02
/// [8..]  L2 / R2 analog, then gyro and touch — not read here
/// ```
const DS4_FRAME_LEN: usize = 12;

/// Locate the DS4 report inside one HID input report: the `01` report
/// id sits at offset 0 (hidclass always includes the id in HID-class
/// reads; offset 1 stays accepted for symmetry with [xusb_frame]).
/// `None` when neither spot carries it or the report is too short —
/// dropped by the reader, logged once per device.
pub fn ds4_frame(report: &[u8]) -> Option<&[u8]> {
    for offset in [0usize, 1] {
        let Some(head) = report.get(offset..offset + DS4_FRAME_LEN) else {
            continue;
        };
        if head[0] == 0x01 {
            return Some(head);
        }
    }
    None
}

/// Translate one DS4 report (as [ds4_frame] returns it) into `out` as
/// a DualSense USB report. The button bytes land almost 1:1 — the two
/// layouts put the same buttons on the same bits:
///
/// ```text
/// DS4                -> DualSense USB  (engine Btn)
/// [5] face+hat       -> [8]   square 0x10, cross 0x20, circle 0x40,
///                             triangle 0x80, hat nibble unchanged
/// [6] shoulders/misc -> [9]   L1 0x01, R1 0x02, share 0x10 (Create),
///                             options 0x20, L3 0x40, R3 0x80
/// [7] PS    0x01     -> [10]  0x01  Ps   <- the stream's guide flag
/// [7] touch 0x02     -> [10]  0x02  Touchpad
/// [1..5] sticks      -> [1..5]        (fidelity only)
/// ```
///
/// The DS4 digital L2/R2 bits in `[6]` are masked out, and the analog
/// triggers in `[8]`/`[9]` are not copied: same policy as the XUSB
/// flavor — a streamed game holds triggers constantly (throttle, aim)
/// and must not arrive as held DualSense L2/R2, firing bound L2/R2
/// chords the moment the player presses Guide.
pub fn ds4_to_dualsense(report: &[u8], out: &mut [u8; 64]) {
    debug_assert!(report.len() >= DS4_FRAME_LEN);
    *out = idle_usb_report();
    out[1..5].copy_from_slice(&report[1..5]);
    out[8] = report[5];
    out[9] = report[6] & !0x0C;
    out[10] = report[7] & 0x03;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buttons::{down, trigger, Btn, Shape};
    use crate::chords::Engine;
    use crate::config::ChordsCfg;

    /// A valid idle XUSB frame (bare: header at offset 0).
    fn xusb() -> Vec<u8> {
        let mut r = vec![0u8; XUSB_FRAME_LEN];
        r[1] = 0x14;
        r
    }

    /// The chords.rs test helper's byte values, hand-built here so the
    /// translation is compared against the exact layout the engine
    /// reads (PS = [10] 0x01, R3 = [9] 0x80).
    fn engine_usb_with(ps: bool, r3: bool) -> Vec<u8> {
        let mut b = vec![0u8; 64];
        b[0] = 0x01;
        if ps {
            b[10] |= 0x01;
        }
        if r3 {
            b[9] |= 0x80;
        }
        b
    }

    #[test]
    fn stream_paths_match_case_insensitively() {
        assert!(stream_path_matches(
            r"\\?\hid#vid_045e&pid_028e&ig_00#8&2eb0d4e7&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        assert!(stream_path_matches(
            r"\\?\hid#VID_045E&PID_028E&IG_01#9&31c59a2f&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        // Sony pads and other HID devices never match.
        assert!(!stream_path_matches(
            r"\\?\hid#vid_054c&pid_0ce6&mi_03#8&1abcb8b5&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        assert!(!stream_path_matches(r"\\?\hid#vid_0461&pid_4002&mi_00#{g}"));
        // A physical wired Xbox 360 pad shares vid/pid but its instance
        // segment has no ViGEmBus `ig_` marker — never match it: it is
        // a real gamepad, not a stream.
        assert!(!stream_path_matches(
            r"\\?\hid#vid_045e&pid_028e#6&1a3f2b4c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        // Sunshine's virtual DualShock 4 (path observed live): a single
        // non-composite devnode with no MI segment.
        assert!(stream_path_matches(
            r"\\?\hid#vid_054c&pid_05c4&rev_0100#2&130c1e12&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        // A physical DualShock 4 v1 shares vid/pid but is composite.
        assert!(!stream_path_matches(
            r"\\?\hid#vid_054c&pid_05c4&mi_00#6&1a3f2b4c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        // DualShock 4 v2 (pid_09cc) and DualSense (pid_0ce6) are Sony
        // pads, never stream pads.
        assert!(!stream_path_matches(
            r"\\?\hid#vid_054c&pid_09cc&mi_00#6&1a3f2b4c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        assert!(!stream_path_matches(
            r"\\?\hid#vid_054c&pid_0ce6&mi_03#8&1abcb8b5&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}"
        ));
        // Lowercased matching is the primitive the finder uses.
        assert!(stream_lower_matches(
            &r"\\?\hid#VID_045E&PID_028E&IG_00".to_ascii_lowercase()
        ));
    }

    #[test]
    fn idle_xusb_translates_to_a_neutral_usb_frame() {
        let mut ds = [0u8; 64];
        xusb_to_dualsense(&xusb(), &mut ds);
        assert_eq!(ds[0], 0x01, "DualSense USB report id");
        assert_eq!(&ds[1..5], &[128, 128, 128, 128], "sticks centered");
        assert_eq!(ds[8], 0x08, "hat neutral, no face bits");
        assert_eq!(ds[9], 0);
        assert_eq!(ds[10], 0);
        assert_eq!(trigger(&ds, Shape::Usb, Btn::L2), 0);
        assert_eq!(trigger(&ds, Shape::Usb, Btn::R2), 0);
        for b in [
            Btn::Square,
            Btn::Cross,
            Btn::Circle,
            Btn::Triangle,
            Btn::Create,
            Btn::Options,
            Btn::L3,
            Btn::R3,
            Btn::L1,
            Btn::R1,
            Btn::L2,
            Btn::R2,
            Btn::Ps,
            Btn::Touchpad,
        ] {
            assert!(!down(&ds, Shape::Usb, b), "{b:?} must be up on idle");
        }
    }

    #[test]
    fn every_x360_button_lands_on_the_engine_bit() {
        // (XUSB byte, XUSB mask, DualSense Btn the engine must see down)
        const MAP: &[(usize, u8, Btn)] = &[
            (3, 0x04, Btn::Ps),       // guide -> PS: the stream's guide flag
            (3, 0x10, Btn::Cross),    // A
            (3, 0x20, Btn::Circle),   // B
            (3, 0x40, Btn::Square),   // X
            (3, 0x80, Btn::Triangle), // Y
            (3, 0x01, Btn::L1),       // LB
            (3, 0x02, Btn::R1),       // RB
            (2, 0x40, Btn::L3),
            (2, 0x80, Btn::R3),
            (2, 0x10, Btn::Options), // start
            (2, 0x20, Btn::Create),  // back
        ];
        for (byte, mask, want) in MAP {
            let mut x = xusb();
            x[*byte] |= mask;
            let mut ds = [0u8; 64];
            xusb_to_dualsense(&x, &mut ds);
            assert!(
                down(&ds, Shape::Usb, *want),
                "xusb byte {byte} mask {mask:#04x} must read as {want:?}"
            );
        }
    }

    #[test]
    fn translated_bytes_match_the_chords_test_layout() {
        // Guide + R3 must produce exactly the bytes the chords.rs
        // helper builds (engine_usb_with above) at the offsets the
        // engine reads.
        let mut x = xusb();
        x[3] |= 0x04; // guide
        x[2] |= 0x80; // R3
        let mut ds = [0u8; 64];
        xusb_to_dualsense(&x, &mut ds);
        let want = engine_usb_with(true, true);
        assert_eq!(ds[10], want[10], "PS byte");
        assert_eq!(ds[9], want[9], "buttons byte");
    }

    #[test]
    fn guide_plus_a_fires_a_cross_chord_through_the_engine() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("cross".to_string(), "mdrv:shot".to_string());
        let mut e = Engine::new(&ChordsCfg::from_table(map));
        let mut x = xusb();
        x[3] |= 0x04 | 0x10; // guide + A
        let mut ds = [0u8; 64];
        xusb_to_dualsense(&x, &mut ds);
        let fired = e.step(&ds, Shape::Usb);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].0, Btn::Cross);
        // Held: no re-fire without a release edge.
        assert!(e.step(&ds, Shape::Usb).is_empty());
        // Guide (PS) up with A still held, then guide pressed again:
        // still no re-fire — the engine re-arms on the BUTTON's
        // release edge, not the PS edge (same as physical pads).
        let mut up = xusb();
        up[3] |= 0x10; // A still held, guide gone
        xusb_to_dualsense(&up, &mut ds);
        let _ = e.step(&ds, Shape::Usb);
        xusb_to_dualsense(&x, &mut ds);
        assert!(
            e.step(&ds, Shape::Usb).is_empty(),
            "no re-fire while A never released"
        );
        // Releasing everything re-arms; the next guide+A press fires.
        xusb_to_dualsense(&xusb(), &mut ds);
        let _ = e.step(&ds, Shape::Usb);
        xusb_to_dualsense(&x, &mut ds);
        assert_eq!(
            e.step(&ds, Shape::Usb).len(),
            1,
            "re-armed after the button released"
        );
    }

    #[test]
    fn triggers_and_sticks_stay_neutral() {
        let mut x = xusb();
        x[4] = 0xFF; // LT fully pulled
        x[5] = 0xFF; // RT fully pulled
        x[6..8].copy_from_slice(&i16::MAX.to_le_bytes()); // LX pegged
        x[10..12].copy_from_slice(&i16::MAX.to_le_bytes()); // RX pegged
        let mut ds = [0u8; 64];
        xusb_to_dualsense(&x, &mut ds);
        // Unmapped: a held game trigger must not arrive as a held
        // DualSense L2/R2 (it would fire bound chords on Guide press).
        assert_eq!(trigger(&ds, Shape::Usb, Btn::L2), 0);
        assert_eq!(trigger(&ds, Shape::Usb, Btn::R2), 0);
        assert!(!down(&ds, Shape::Usb, Btn::L2));
        assert!(!down(&ds, Shape::Usb, Btn::R2));
        assert_eq!(&ds[1..5], &[128, 128, 128, 128], "sticks stay centered");
    }

    #[test]
    fn dpad_maps_to_hat_directions() {
        // XUSB combos -> DualSense hat nibble (8 = neutral).
        const CASES: &[(u8, u8)] = &[
            (0x01, 0), // up
            (0x09, 1), // up + right
            (0x08, 2), // right
            (0x0A, 3), // down + right
            (0x02, 4), // down
            (0x06, 5), // down + left
            (0x04, 6), // left
            (0x05, 7), // up + left
            (0x00, 8), // none
        ];
        for (bits, want) in CASES {
            let mut x = xusb();
            x[2] |= bits;
            let mut ds = [0u8; 64];
            xusb_to_dualsense(&x, &mut ds);
            assert_eq!(ds[8] & 0x0F, *want, "dpad bits {bits:#04x}");
            assert_eq!(ds[8] & 0xF0, 0, "hat alone must not set face bits");
        }
    }

    #[test]
    fn frame_locates_the_header_in_every_accepted_report_shape() {
        // Bare 14-byte frame: header at offset 0.
        let bare = xusb();
        assert_eq!(xusb_frame(&bare).unwrap().len(), XUSB_FRAME_LEN);
        // Full 20-byte XUSB packet: six reserved bytes trail the frame.
        let mut full = xusb();
        full.extend_from_slice(&[0u8; 6]);
        let f = xusb_frame(&full).unwrap();
        assert_eq!(&f[..XUSB_FRAME_LEN], &bare[..]);
        // hidclass's report-id byte in front of either.
        let mut prefixed = vec![0u8];
        prefixed.extend_from_slice(&bare);
        assert_eq!(xusb_frame(&prefixed).unwrap().len(), XUSB_FRAME_LEN);
        let mut prefixed_full = vec![0u8];
        prefixed_full.extend_from_slice(&full);
        assert_eq!(xusb_frame(&prefixed_full).unwrap().len(), XUSB_FRAME_LEN);
    }

    #[test]
    fn frame_rejects_wrong_layouts() {
        // Longer buffers are fine (hidclass reads above the collection
        // minimum); the header decides.
        let mut long = xusb();
        long.extend_from_slice(&[0xFF, 0xFF]);
        assert!(xusb_frame(&long).is_some());
        let mut bad_marker = xusb();
        bad_marker[1] = 0x15;
        assert!(xusb_frame(&bad_marker).is_none(), "wrong report marker");
        let mut nonzero = xusb();
        nonzero[0] = 0x01;
        assert!(xusb_frame(&nonzero).is_none(), "XUSB type byte is 0x00");
        let mut swapped = xusb();
        swapped[0] = 0x14;
        swapped[1] = 0x00;
        assert!(xusb_frame(&swapped).is_none(), "header order matters");
        let short = xusb()[..13].to_vec();
        assert!(xusb_frame(&short).is_none(), "truncated frame");
        assert!(xusb_frame(&[]).is_none());
        // A prefix byte alone does not make a frame: the header must
        // follow it in full.
        let mut prefix_only = vec![0u8, 0x00, 0x14];
        prefix_only.extend_from_slice(&[0u8; 11]);
        assert!(
            xusb_frame(&prefix_only).is_none(),
            "13 bytes after the header"
        );
    }

    #[test]
    fn flavors_split_xusb_from_ds4_paths() {
        let x = r"\\?\hid#vid_045e&pid_028e&ig_00#8&2eb0d4e7&0&0000#{g}".to_ascii_lowercase();
        let d = r"\\?\hid#vid_054c&pid_05c4&rev_0100#2&130c1e12&0&0000#{g}".to_ascii_lowercase();
        assert_eq!(flavor_from_path(&x), Some(StreamFlavor::Xusb));
        assert_eq!(flavor_from_path(&d), Some(StreamFlavor::Ds4));
        // Composite and non-matching paths have no flavor.
        assert_eq!(
            flavor_from_path(
                &r"\\?\hid#vid_054c&pid_05c4&mi_00#6&1a3f2b4c&0&0000#{g}".to_ascii_lowercase()
            ),
            None
        );
        assert_eq!(
            flavor_from_path(
                &r"\\?\hid#vid_054c&pid_0ce6&mi_03#8&1abcb8b5&0&0000#{g}".to_ascii_lowercase()
            ),
            None
        );
    }

    /// The idle DualShock 4 frame captured live from Sunshine's virtual
    /// pad (first 48 of 64 bytes): sticks a step off center, hat
    /// neutral, no buttons, untouched touch contacts flagged 0x80.
    fn ds4_idle_live() -> Vec<u8> {
        vec![
            0x01, 0x7f, 0x81, 0x7f, 0x81, 0x08, 0x00, 0x00, 0x00, 0x00, 0x18, 0x16, 0xff, 0xf0,
            0xff, 0xa0, 0x03, 0xb7, 0x00, 0xd8, 0xfe, 0xd8, 0xff, 0x0d, 0xfe, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x1b, 0x00, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00,
            0x00, 0x00, 0x80, 0x00, 0x00, 0x00,
        ]
    }

    #[test]
    fn the_captured_idle_ds4_frame_translates_neutral() {
        let live = ds4_idle_live();
        let frame = ds4_frame(&live).expect("live idle frame parses");
        let mut ds = [0u8; 64];
        ds4_to_dualsense(frame, &mut ds);
        assert_eq!(ds[0], 0x01);
        // Sticks are copied for fidelity (a step off center on the wire).
        assert_eq!(&ds[1..5], &[0x7f, 0x81, 0x7f, 0x81]);
        assert_eq!(ds[8], 0x08, "hat neutral, no face bits");
        assert_eq!(ds[9], 0);
        assert_eq!(ds[10], 0);
        assert_eq!(trigger(&ds, Shape::Usb, Btn::L2), 0);
        assert_eq!(trigger(&ds, Shape::Usb, Btn::R2), 0);
        for b in [
            Btn::Square,
            Btn::Cross,
            Btn::Circle,
            Btn::Triangle,
            Btn::Create,
            Btn::Options,
            Btn::L3,
            Btn::R3,
            Btn::L1,
            Btn::R1,
            Btn::L2,
            Btn::R2,
            Btn::Ps,
            Btn::Touchpad,
        ] {
            assert!(!down(&ds, Shape::Usb, b), "{b:?} must be up on idle");
        }
    }

    #[test]
    fn every_ds4_button_lands_on_the_engine_bit() {
        // (DS4 byte, DS4 mask, DualSense Btn the engine must see down)
        const MAP: &[(usize, u8, Btn)] = &[
            (5, 0x10, Btn::Square),
            (5, 0x20, Btn::Cross),
            (5, 0x40, Btn::Circle),
            (5, 0x80, Btn::Triangle),
            (6, 0x01, Btn::L1),
            (6, 0x02, Btn::R1),
            (6, 0x10, Btn::Create), // share
            (6, 0x20, Btn::Options),
            (6, 0x40, Btn::L3),
            (6, 0x80, Btn::R3),
            (7, 0x01, Btn::Ps), // the stream's guide flag
            (7, 0x02, Btn::Touchpad),
        ];
        for (byte, mask, want) in MAP {
            let mut r = ds4_idle_live();
            r[*byte] |= mask;
            let frame = ds4_frame(&r).unwrap();
            let mut ds = [0u8; 64];
            ds4_to_dualsense(frame, &mut ds);
            assert!(
                down(&ds, Shape::Usb, *want),
                "ds4 byte {byte} mask {mask:#04x} must read as {want:?}"
            );
        }
    }

    #[test]
    fn ds4_digital_triggers_stay_neutral() {
        let mut r = ds4_idle_live();
        r[6] |= 0x04 | 0x08 | 0x10 | 0x20; // digital L2/R2 + share + options
        r[8] = 0xFF; // analog L2
        r[9] = 0xFF; // analog R2
        let frame = ds4_frame(&r).unwrap();
        let mut ds = [0u8; 64];
        ds4_to_dualsense(frame, &mut ds);
        // A streamed game holds triggers constantly; they must not
        // arrive as held DualSense L2/R2 (it would fire bound chords on
        // Guide press), and the digital bits are masked out too.
        assert_eq!(trigger(&ds, Shape::Usb, Btn::L2), 0);
        assert_eq!(trigger(&ds, Shape::Usb, Btn::R2), 0);
        assert!(!down(&ds, Shape::Usb, Btn::L2));
        assert!(!down(&ds, Shape::Usb, Btn::R2));
        // The untouched neighbors survive the mask.
        assert!(down(&ds, Shape::Usb, Btn::Create));
        assert!(down(&ds, Shape::Usb, Btn::Options));
    }

    #[test]
    fn ps_plus_cross_fires_a_ds4_chord_through_the_engine() {
        let mut map = std::collections::BTreeMap::new();
        map.insert("cross".to_string(), "mdrv:shot".to_string());
        let mut e = Engine::new(&ChordsCfg::from_table(map));
        let mut r = ds4_idle_live();
        r[7] |= 0x01; // PS (the stream's guide flag)
        r[5] |= 0x20; // cross
        let mut ds = [0u8; 64];
        ds4_to_dualsense(ds4_frame(&r).unwrap(), &mut ds);
        let fired = e.step(&ds, Shape::Usb);
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].0, Btn::Cross);
        // Held: no re-fire without a release edge.
        assert!(e.step(&ds, Shape::Usb).is_empty());
        // Everything up, then the same chord again: re-armed.
        ds4_to_dualsense(ds4_frame(&ds4_idle_live()).unwrap(), &mut ds);
        let _ = e.step(&ds, Shape::Usb);
        ds4_to_dualsense(ds4_frame(&r).unwrap(), &mut ds);
        assert_eq!(e.step(&ds, Shape::Usb).len(), 1);
    }

    #[test]
    fn ds4_frame_locates_the_report_id_and_rejects_junk() {
        // Bare: id at offset 0.
        let bare = ds4_idle_live();
        assert_eq!(ds4_frame(&bare).unwrap()[0], 0x01);
        // The full 64-byte collection: still located, slice from the id.
        let mut full = bare.clone();
        full.resize(64, 0);
        assert_eq!(ds4_frame(&full).unwrap()[0], 0x01);
        // A leading byte before the id (hypothetical hidclass prefix).
        let mut prefixed = vec![0xEE];
        prefixed.extend_from_slice(&bare);
        assert_eq!(ds4_frame(&prefixed).unwrap()[0], 0x01);
        // Junk: wrong id, too short, empty.
        let mut bad = bare.clone();
        bad[0] = 0x11;
        assert!(ds4_frame(&bad).is_none(), "report id is 0x01");
        assert!(ds4_frame(&bare[..11]).is_none(), "truncated frame");
        assert!(ds4_frame(&[]).is_none());
    }
}
