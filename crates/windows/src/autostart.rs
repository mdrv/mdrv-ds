//! Logon autostart via Task Scheduler: `schtasks /Create /XML` with a
//! Task Scheduler 1.2 XML (LogonTrigger, InteractiveToken +
//! LeastPrivilege, IgnoreNew, no time cap, hidden).
//!
//! Two tasks live here: [`DAEMON_TASK`] runs the self-deployed daemon
//! (`daemon --detach`), [`GUI_TASK`] runs the deployed GUI when that
//! exe exists. Everything shells out to `schtasks`, so the periodic
//! status path must stay on [`cached`] — [`refresh`] fills the cache
//! where a spawn is acceptable (pipe server start, `get-status`,
//! right after a change).

use std::path::PathBuf;
use std::sync::Mutex;

/// Scheduled task that starts the daemon at logon.
pub const DAEMON_TASK: &str = "mdrv-ds-daemon";
/// Scheduled task that starts the GUI at logon.
pub const GUI_TASK: &str = "mdrv-ds-gui";

/// `%LOCALAPPDATA%\mdrv-ds`: where the daemon deploys itself and the
/// GUI task's exe is expected. Without LOCALAPPDATA the current dir.
pub fn install_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_default();
    std::path::Path::new(&base).join("mdrv-ds")
}

/// Which logon tasks are registered right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Tasks {
    pub daemon: bool,
    pub gui: bool,
}

// ------------------------------------------------------------- schtasks

/// Runs `schtasks` with `args`: (exit code, stdout + stderr).
fn schtasks(args: &[&str]) -> (i32, String) {
    let out = std::process::Command::new("schtasks")
        .args(args)
        .output()
        .expect("schtasks spawn");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code().unwrap_or(-1), text)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The Task Scheduler 1.2 task: hidden logon trigger, interactive
/// token at least privilege, one Exec.
fn task_xml(exe: &str, args: &str, description: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>{description}</Description>
  </RegistrationInfo>
  <Triggers>
    <LogonTrigger>
      <Enabled>true</Enabled>
    </LogonTrigger>
  </Triggers>
  <Principals>
    <Principal id="Author">
      <LogonType>InteractiveToken</LogonType>
      <RunLevel>LeastPrivilege</RunLevel>
    </Principal>
  </Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>false</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>7</Priority>
    <Hidden>true</Hidden>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{exe}</Command>
      <Arguments>{args}</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        description = xml_escape(description),
        exe = xml_escape(exe),
        args = xml_escape(args),
    )
}

/// Writes the task XML as UTF-16LE with a BOM. schtasks rejects UTF-8
/// /XML input with "unable to switch the encoding"; the declaration
/// inside the file says UTF-16 to match.
fn write_task_xml(xml: &str, file_name: &str) -> Result<PathBuf, String> {
    let path = std::env::temp_dir().join(file_name);
    let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    std::fs::write(&path, bytes)
        .map(|_| path)
        .map_err(|e| format!("writing task xml failed: {e}"))
}

/// Creates task `name` from the XML file. Err text carries schtasks
/// output ("if access is denied" is the caller's hint to add).
fn create_task(name: &str, xml: &str, file_name: &str) -> Result<(), String> {
    let file = write_task_xml(xml, file_name)?;
    let file = file.to_string_lossy().into_owned();
    let (code, text) = schtasks(&["/Create", "/TN", name, "/XML", &file, "/F"]);
    if code != 0 {
        return Err(format!("schtasks failed: {}", text.trim()));
    }
    Ok(())
}

// ------------------------------------------------------------ task api

/// True when a task with this name is registered.
fn registered(name: &str) -> bool {
    schtasks(&["/Query", "/TN", name]).0 == 0
}

/// Asks Task Scheduler which tasks exist (two `schtasks` spawns —
/// keep off hot paths; [`cached`] is the cheap view).
pub fn query() -> Tasks {
    Tasks {
        daemon: registered(DAEMON_TASK),
        gui: registered(GUI_TASK),
    }
}

/// Copies the running exe to [`install_dir`] as `mdrv-ds-daemon.exe`
/// unless it already is that file.
fn deploy_self() -> Result<PathBuf, String> {
    let dir = install_dir();
    let _ = std::fs::create_dir_all(&dir);
    let deployed = dir.join("mdrv-ds-daemon.exe");
    let me = std::env::current_exe().unwrap_or(deployed.clone());
    if me != deployed {
        std::fs::copy(&me, &deployed).map_err(|e| {
            format!("deploying daemon exe failed ({e}) - is the daemon running? daemon-stop first")
        })?;
    }
    Ok(deployed)
}

/// Registers both logon tasks and returns a fresh [`query`]. Deploys
/// the daemon first; when the daemon is running it holds its exe
/// lock, and registration falls back to the already-deployed copy.
/// The GUI task is registered only when the deployed GUI exe exists
/// (otherwise it is skipped silently and the result says so).
pub fn enable() -> Result<Tasks, String> {
    let running = crate::wasapi::find_process_pid("mdrv-ds-daemon.exe");
    let deployed = match deploy_self() {
        Ok(p) => p,
        Err(_) if running.is_some() => {
            // daemon holds the exe lock; registering still works
            install_dir().join("mdrv-ds-daemon.exe")
        }
        Err(e) => return Err(e),
    };
    create_task(
        DAEMON_TASK,
        &task_xml(
            &deployed.to_string_lossy(),
            "daemon --detach",
            "mdrv-ds daemon (DualSense toolkit for FF16)",
        ),
        "mdrv-ds-autostart-task.xml",
    )?;
    let gui = install_dir().join("mdrv-ds-gui.exe");
    if gui.is_file() {
        create_task(
            GUI_TASK,
            &task_xml(
                &gui.to_string_lossy(),
                "",
                "mdrv-ds GUI (dashboard and tray)",
            ),
            "mdrv-ds-autostart-gui-task.xml",
        )?;
    }
    Ok(query())
}

/// Deletes both logon tasks (`/F`). A task that was never registered
/// is not an error; only tasks still present afterwards fail the call.
pub fn disable() -> Result<(), String> {
    let _ = schtasks(&["/Delete", "/TN", DAEMON_TASK, "/F"]);
    let _ = schtasks(&["/Delete", "/TN", GUI_TASK, "/F"]);
    let left = query();
    if left.daemon || left.gui {
        return Err(format!(
            "task(s) still registered after delete (daemon: {}, gui: {})",
            left.daemon, left.gui
        ));
    }
    Ok(())
}

/// Starts the daemon now with the exact command the logon task runs
/// (the detach path re-spawns itself windowless and logs to
/// daemon.log — no shell wrapper, no redirect). False when the daemon
/// already runs and nothing was attempted.
pub fn start_now() -> bool {
    if crate::wasapi::find_process_pid("mdrv-ds-daemon.exe").is_some() {
        return false;
    }
    std::process::Command::new(install_dir().join("mdrv-ds-daemon.exe"))
        .arg("daemon")
        .arg("--detach")
        .spawn()
        .is_ok()
}

// ---------------------------------------------------------------- cache

/// Last [`query`] result; defaults to nothing-registered until a
/// [`refresh`] fills it. The hot status path reads only this.
static CACHED: Mutex<Tasks> = Mutex::new(Tasks {
    daemon: false,
    gui: false,
});

/// Cached registration state — never spawns a process.
pub fn cached() -> Tasks {
    *CACHED.lock().unwrap()
}

/// Queries the real state and updates the cache. Call where a
/// `schtasks` spawn is acceptable: pipe server start, `get-status`,
/// right after an enable/disable.
pub fn refresh() -> Tasks {
    let t = query();
    *CACHED.lock().unwrap() = t;
    t
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_xml_has_logon_trigger_and_detach_args() {
        let xml = task_xml(
            "C:\\tools\\mdrv-ds-daemon.exe",
            "daemon --detach",
            "mdrv-ds daemon (DualSense toolkit for FF16)",
        );
        assert!(xml.contains("<Command>C:\\tools\\mdrv-ds-daemon.exe</Command>"));
        assert!(xml.contains("<Arguments>daemon --detach</Arguments>"));
        assert!(xml.contains("<LogonTrigger>"));
        assert!(xml.contains("<Hidden>true</Hidden>"));
        assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    }

    #[test]
    fn gui_xml_runs_the_exe_without_arguments() {
        let xml = task_xml(
            "C:\\tools\\mdrv-ds-gui.exe",
            "",
            "mdrv-ds GUI (dashboard and tray)",
        );
        assert!(xml.contains("<Command>C:\\tools\\mdrv-ds-gui.exe</Command>"));
        // Task Scheduler accepts an empty Arguments element.
        assert!(xml.contains("<Arguments></Arguments>"));
        assert!(xml.contains("<Description>mdrv-ds GUI (dashboard and tray)</Description>"));
        assert!(xml.contains("<LogonTrigger>"));
        assert!(xml.contains("<Hidden>true</Hidden>"));
    }

    #[test]
    fn xml_escape_handles_ampersands() {
        assert_eq!(
            xml_escape("C:\\A&B\\mdrv-ds-daemon.exe"),
            "C:\\A&amp;B\\mdrv-ds-daemon.exe"
        );
        assert_eq!(xml_escape("a<b>c"), "a&lt;b&gt;c");
    }

    #[test]
    fn task_xml_is_written_utf16le_with_bom() {
        let file = write_task_xml("<Task/>", "mdrv-ds-autostart-test.xml").unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        assert_eq!(&bytes[..2], &[0xFF, 0xFE], "UTF-16LE BOM");
        let body: Vec<u8> = "<Task/>"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        assert_eq!(&bytes[2..], &body[..], "UTF-16LE payload");
    }

    #[test]
    fn disable_leaves_both_tasks_unregistered() {
        // This machine may have the user's real daemon task
        // registered: never delete it from a test — skip instead.
        if query().daemon {
            println!(
                "note: {DAEMON_TASK} is registered on this machine - skipping the live disable test"
            );
            return;
        }
        disable().unwrap();
        let t = query();
        assert!(!t.daemon, "{} should be unregistered", DAEMON_TASK);
        assert!(!t.gui, "{} should be unregistered", GUI_TASK);
    }
}
