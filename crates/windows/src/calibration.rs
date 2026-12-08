//! DualSense NVS / calibration feature-report protocol (feature reports
//! 0x80-0x83), RE'd from dualshock-tools' ds5-controller.js:
//!   NVS status   0x80 [3,3]        -> 0x81, u32 BE @1
//!                0x15010100 pending_reboot, 0x03030201 locked,
//!                0x03030200 unlocked
//!   NVS unlock   0x80 [3,2,101,50,64,12]  (magic key)
//!   NVS lock     0x80 [3,1]        (commit: flash() = unlock -> lock)
//!   Reboot       0x80 [1,1]
//!   Finetune read  0x80 [12,2]     -> 0x81: [0]=0x81 [1]=12 [2]=2|4
//!                [3]=2, then 12 x u16 LE @4
//!   Finetune write 0x80 [12,1] + 12 x u16 LE (unlock first, lock after)
//!   Native calibration 0x82: begin [1,1,1] sample [3,1,1] end [2,1,1]
//!                (center), begin [1,1,2] end [2,1,2] (range); 0x83 status
//! Block order: LL LT RL RT LR LB RR RB LX LY RX RY.

use crate::config::CalibrationCfg;
use std::ffi::c_void;
use std::path::Path;

const FEATURE_LEN: usize = 64;

pub struct FeaturePad {
    handle: isize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvStatus {
    Unlocked,
    Locked,
    PendingReboot,
    Unknown(u32),
}

impl NvStatus {
    pub fn name(self) -> &'static str {
        match self {
            NvStatus::Unlocked => "unlocked",
            NvStatus::Locked => "locked",
            NvStatus::PendingReboot => "pending-reboot",
            NvStatus::Unknown(_) => "unknown",
        }
    }
}

impl FeaturePad {
    pub fn open(device_path: &str) -> std::io::Result<FeaturePad> {
        let wide = crate::ffi::wide0(device_path);
        let handle = unsafe {
            crate::ffi::CreateFileW(
                wide.as_ptr(),
                crate::ffi::GENERIC_READ | crate::ffi::GENERIC_WRITE,
                crate::ffi::FILE_SHARE_READ | crate::ffi::FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                crate::ffi::OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle == -1 || handle == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(FeaturePad { handle })
    }

    fn set_feature(&self, report_id: u8, payload: &[u8]) -> std::io::Result<()> {
        let mut buf = [0u8; FEATURE_LEN];
        buf[0] = report_id;
        let n = payload.len().min(FEATURE_LEN - 1);
        buf[1..1 + n].copy_from_slice(&payload[..n]);
        let ok = unsafe {
            crate::ffi::HidD_SetFeature(
                self.handle,
                buf.as_mut_ptr() as *mut c_void,
                FEATURE_LEN as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn get_feature(&self, report_id: u8) -> std::io::Result<[u8; FEATURE_LEN]> {
        let mut buf = [0u8; FEATURE_LEN];
        buf[0] = report_id;
        let ok = unsafe {
            crate::ffi::HidD_GetFeature(
                self.handle,
                buf.as_mut_ptr() as *mut c_void,
                FEATURE_LEN as u32,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(buf)
    }

    fn nvs_cmd(&self, payload: &[u8]) -> std::io::Result<[u8; FEATURE_LEN]> {
        self.set_feature(0x80, payload)?;
        self.get_feature(0x81)
    }

    pub fn nv_status(&self) -> std::io::Result<NvStatus> {
        let data = self.nvs_cmd(&[3, 3])?;
        let raw = u32::from_be_bytes([data[1], data[2], data[3], data[4]]);
        Ok(match raw {
            0x1501_0100 => NvStatus::PendingReboot,
            0x0303_0201 => NvStatus::Locked,
            0x0303_0200 => NvStatus::Unlocked,
            other => NvStatus::Unknown(other),
        })
    }

    pub fn nvs_unlock(&self) -> std::io::Result<()> {
        self.nvs_cmd(&[3, 2, 101, 50, 64, 12])?;
        Ok(())
    }

    pub fn nvs_lock(&self) -> std::io::Result<()> {
        self.nvs_cmd(&[3, 1])?;
        Ok(())
    }

    pub fn reboot(&self) -> std::io::Result<()> {
        self.set_feature(0x80, &[1, 1])
    }

    pub fn finetune_read(&self) -> std::io::Result<[u16; 12]> {
        let data = self.nvs_cmd(&[12, 2])?;
        if data[0] != 0x81 || data[1] != 12 || data[3] != 2 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "finetune read: unexpected reply header {:02x} {:02x} {:02x} {:02x}",
                    data[0], data[1], data[2], data[3]
                ),
            ));
        }
        let mut out = [0u16; 12];
        for (i, v) in out.iter_mut().enumerate() {
            let o = 4 + i * 2;
            *v = u16::from_le_bytes([data[o], data[o + 1]]);
        }
        Ok(out)
    }

    pub fn finetune_write(&self, block: &[u16; 12]) -> std::io::Result<()> {
        self.nvs_unlock()?;
        let mut payload = vec![12u8, 1u8];
        for v in block {
            payload.extend_from_slice(&v.to_le_bytes());
        }
        self.set_feature(0x80, &payload)?;
        self.nvs_lock()?;
        Ok(())
    }

    fn cal_cmd(&self, payload: &[u8]) -> std::io::Result<u32> {
        self.set_feature(0x82, payload)?;
        let data = self.get_feature(0x83)?;
        Ok(u32::from_be_bytes([data[0], data[1], data[2], data[3]]))
    }

    pub fn cal_center_begin(&self) -> std::io::Result<u32> {
        self.cal_cmd(&[1, 1, 1])
    }
    pub fn cal_center_sample(&self) -> std::io::Result<u32> {
        self.cal_cmd(&[3, 1, 1])
    }
    pub fn cal_center_end(&self) -> std::io::Result<u32> {
        self.cal_cmd(&[2, 1, 1])
    }
    pub fn cal_range_begin(&self) -> std::io::Result<u32> {
        self.cal_cmd(&[1, 1, 2])
    }
    pub fn cal_range_end(&self) -> std::io::Result<u32> {
        self.cal_cmd(&[2, 1, 2])
    }
}

pub fn block_to_toml(block: &[u16; 12]) -> String {
    let names = [
        "LL", "LT", "RL", "RT", "LR", "LB", "RR", "RB", "LX", "LY", "RX", "RY",
    ];
    let mut s = String::from("# mdrv-ds calibration backup\n[calibration]\nblock = [");
    s.push_str(
        &block
            .iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(", "),
    );
    s.push_str("]\n\n# Field order: ");
    s.push_str(&names.join(" "));
    s.push('\n');
    s
}

pub fn apply_block_from_config(
    pad: &FeaturePad,
    cfg: &CalibrationCfg,
    assume_yes: bool,
) -> std::io::Result<String> {
    let Some(block) = cfg.block else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "no [calibration] block in config",
        ));
    };
    let before = pad.finetune_read()?;
    if !assume_yes {
        println!("current: {:?}", before);
        println!("apply  : {:?}", block);
        print!("write to pad NVS? [y/N] ");
        use std::io::Write;
        std::io::stdout().flush()?;
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if !line.trim().eq_ignore_ascii_case("y") {
            return Ok(String::from("aborted"));
        }
    }
    pad.finetune_write(&block)?;
    let status = pad.nv_status()?;
    let mut msg = format!("written; nv status: {}", status.name());
    if status == NvStatus::PendingReboot {
        pad.reboot()?;
        msg.push_str(" -> pad rebooted");
    }
    Ok(msg)
}

pub fn restore_backup(pad: &FeaturePad, path: &Path, assume_yes: bool) -> std::io::Result<String> {
    let raw = std::fs::read_to_string(path)?;
    let cfg: CalibrationCfg = toml::from_str(&raw)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    apply_block_from_config(pad, &cfg, assume_yes)
}
