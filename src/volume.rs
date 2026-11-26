//! Master speaker volume via WASAPI's `IAudioEndpointVolume`, using raw
//! COM vtables (the `wasapi` crate wraps capture/render clients but not
//! the endpoint-volume control interface).
//!
//! Every call is self-contained: `CoInitializeEx` (MTA), enumerator,
//! default render endpoint, `Activate`, operation, release. The daemon
//! calls these from chord side threads — never from the HID read loop.
//!
//! # Vtable slots (from audiopolicy.h / mmdeviceapi.h)
//! - `IMMDeviceEnumerator`: 3 EnumAudioEndpoints, **4** GetDefaultAudioEndpoint
//! - `IMMDevice`: **3** Activate, 2 Release
//! - `IAudioEndpointVolume`: 2 Release, 7 SetMasterVolumeLevelScalar,
//!   9 GetMasterVolumeLevelScalar, 14 SetMute, 15 GetMute,
//!   16 VolumeStepUp, 17 VolumeStepDown

use std::mem::transmute;

#[repr(C)]
#[derive(Clone, Copy)]
struct Guid([u8; 16]);

const CLSID_MMDEVICE_ENUMERATOR: Guid = Guid([
    0x95, 0x03, 0xDE, 0xBC, 0x2F, 0xE5, 0x7C, 0x46, 0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E,
]);
const IID_IMMDEVICE_ENUMERATOR: Guid = Guid([
    0xD2, 0x64, 0x56, 0xA9, 0x14, 0x96, 0x35, 0x4F, 0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6,
]);
const IID_IAUDIO_ENDPOINT_VOLUME: Guid = Guid([
    0x82, 0x2C, 0xDF, 0x5C, 0x1E, 0x84, 0x46, 0x45, 0x97, 0x22, 0x0C, 0xF7, 0x40, 0x78, 0x22, 0x9A,
]);

const CLSCTX_ALL: u32 = 1;
const E_RENDER: u32 = 0; // eRender
const E_MULTIMEDIA: u32 = 1; // eMultimedia
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

#[link(name = "ole32")]
extern "system" {
    fn CoInitializeEx(reserved: *mut std::ffi::c_void, model: u32) -> i32;
    fn CoCreateInstance(
        clsid: *const Guid,
        outer: *mut std::ffi::c_void,
        clsctx: u32,
        iid: *const Guid,
        out: *mut *mut std::ffi::c_void,
    ) -> i32;
}

type Void = *mut std::ffi::c_void;
type Rel = unsafe extern "system" fn(Void) -> u32;

/// Master volume state as the GUI shows it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VolState {
    pub percent: u8,
    pub muted: bool,
}

fn hr_ok(hr: i32, what: &str) -> Result<(), String> {
    if hr < 0 {
        Err(format!("{what}: 0x{:08X}", hr as u32))
    } else {
        Ok(())
    }
}

/// Activates `IAudioEndpointVolume` on the default render endpoint.
/// Returns (endpoint, device, enumerator); release in reverse order.
unsafe fn activate_endpoint() -> Result<(Void, Void, Void), String> {
    let hr = CoInitializeEx(std::ptr::null_mut(), 0x0 /* COINIT_MULTITHREADED */);
    if hr < 0 && hr != RPC_E_CHANGED_MODE {
        return Err(format!("CoInitializeEx: 0x{:08X}", hr as u32));
    }
    let mut en: Void = std::ptr::null_mut();
    hr_ok(
        CoCreateInstance(
            &CLSID_MMDEVICE_ENUMERATOR,
            std::ptr::null_mut(),
            CLSCTX_ALL,
            &IID_IMMDEVICE_ENUMERATOR,
            &mut en,
        ),
        "CoCreateInstance(MMDeviceEnumerator)",
    )?;
    // IMMDeviceEnumerator::GetDefaultAudioEndpoint
    let get_default: unsafe extern "system" fn(Void, u32, u32, *mut Void) -> i32 =
        transmute((*(*(en as *mut *mut Void)).add(4)).cast::<()>());
    let mut dev: Void = std::ptr::null_mut();
    if let Err(e) = hr_ok(
        get_default(en, E_RENDER, E_MULTIMEDIA, &mut dev),
        "GetDefaultAudioEndpoint",
    ) {
        (transmute::<_, Rel>(*(*(en as *mut *mut Void)).add(2)))(en);
        return Err(e);
    }
    // IMMDevice::Activate
    let activate: unsafe extern "system" fn(Void, *const Guid, u32, Void, *mut Void) -> i32 =
        transmute((*(*(dev as *mut *mut Void)).add(3)).cast::<()>());
    let mut ep: Void = std::ptr::null_mut();
    if let Err(e) = hr_ok(
        activate(
            dev,
            &IID_IAUDIO_ENDPOINT_VOLUME,
            CLSCTX_ALL,
            std::ptr::null_mut(),
            &mut ep,
        ),
        "Activate(IAudioEndpointVolume)",
    ) {
        (transmute::<_, Rel>(*(*(dev as *mut *mut Void)).add(2)))(dev);
        (transmute::<_, Rel>(*(*(en as *mut *mut Void)).add(2)))(en);
        return Err(e);
    }
    Ok((ep, dev, en))
}

unsafe fn release_all(ep: Void, dev: Void, en: Void) {
    (transmute::<_, Rel>(*(*(ep as *mut *mut Void)).add(2)))(ep);
    (transmute::<_, Rel>(*(*(dev as *mut *mut Void)).add(2)))(dev);
    (transmute::<_, Rel>(*(*(en as *mut *mut Void)).add(2)))(en);
}

/// Arbitrary non-zero event-context GUID; this audio stack rejects a
/// NULL context with E_POINTER.
static EVENT_CTX: Guid = Guid([
    0x11, 0x8D, 0x3F, 0xA5, 0x62, 0x74, 0x41, 0x9E, 0xB4, 0x1E, 0x7C, 0x28, 0x9A, 0x0D, 0x6C, 0x33,
]);

fn ctx() -> Void {
    std::ptr::addr_of!(EVENT_CTX) as Void
}

/// Reads the current master volume + mute state.
pub fn read() -> Option<VolState> {
    unsafe {
        let (ep, dev, en) = activate_endpoint().ok()?;
        let get_scalar: unsafe extern "system" fn(Void, *mut f32) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(9)).cast::<()>());
        let get_mute: unsafe extern "system" fn(Void, *mut i32) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(15)).cast::<()>());
        let mut vol = 0f32;
        let mut mute = 0i32;
        let r = (get_scalar(ep, &mut vol) == 0 && get_mute(ep, &mut mute) == 0).then(|| VolState {
            percent: ((vol * 100.0).round() as i32).clamp(0, 100) as u8,
            muted: mute != 0,
        });
        release_all(ep, dev, en);
        r
    }
}

/// Windows-style volume step returning the new state. `VolumeStepUp`/
/// `StepDown` and `GetVolumeRange` are broken on some audio stacks
/// (E_POINTER / garbage), so the step is a fixed 1/28 of the scalar
/// range via `SetMasterVolumeLevelScalar` — the tray's 28-step UX.
/// Stepping while muted unmutes, like the media keys.
pub fn step(up: bool) -> Option<VolState> {
    unsafe {
        let (ep, dev, en) = activate_endpoint().ok()?;
        let set_scalar: unsafe extern "system" fn(Void, f32, Void) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(7)).cast::<()>());
        let get_scalar: unsafe extern "system" fn(Void, *mut f32) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(9)).cast::<()>());
        let set_mute: unsafe extern "system" fn(Void, i32, Void) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(14)).cast::<()>());
        let get_mute: unsafe extern "system" fn(Void, *mut i32) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(15)).cast::<()>());
        let mut vol = 0f32;
        let mut mute = 0i32;
        let mut ok = get_scalar(ep, &mut vol) == 0 && get_mute(ep, &mut mute) == 0;
        if ok {
            let d = 1.0 / 28.0;
            let target = (vol + if up { d } else { -d }).clamp(0.0, 1.0);
            ok = set_scalar(ep, target, ctx()) == 0;
            if mute != 0 {
                ok = set_mute(ep, 0, ctx()) == 0 && ok;
            }
            ok = get_scalar(ep, &mut vol) == 0 && get_mute(ep, &mut mute) == 0 && ok;
        }
        let r = ok.then(|| VolState {
            percent: ((vol * 100.0).round() as i32).clamp(0, 100) as u8,
            muted: mute != 0,
        });
        release_all(ep, dev, en);
        r
    }
}

/// Toggles master mute, returning the new state.
pub fn toggle_mute() -> Option<VolState> {
    unsafe {
        let (ep, dev, en) = activate_endpoint().ok()?;
        let get_mute: unsafe extern "system" fn(Void, *mut i32) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(15)).cast::<()>());
        let set_mute: unsafe extern "system" fn(Void, i32, Void) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(14)).cast::<()>());
        let get_scalar: unsafe extern "system" fn(Void, *mut f32) -> i32 =
            transmute((*(*(ep as *mut *mut Void)).add(9)).cast::<()>());
        let mut mute = 0i32;
        let mut vol = 0f32;
        let ok = get_mute(ep, &mut mute) == 0
            && set_mute(ep, (mute == 0) as i32, ctx()) == 0
            && get_scalar(ep, &mut vol) == 0;
        let r = ok.then(|| VolState {
            percent: ((vol * 100.0).round() as i32).clamp(0, 100) as u8,
            muted: mute == 0,
        });
        release_all(ep, dev, en);
        r
    }
}
