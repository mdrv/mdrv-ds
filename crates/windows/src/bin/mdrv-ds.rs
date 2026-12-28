use mdrv_ds::{buttons, calibration, chords, config, deadzone, ffi, pad, stream};
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn main() {
    if std::env::var("MDRV_DS_SELFTEST_CHILD").as_deref() == Ok("1") {
        selftest_child();
        return;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `daemon --detach`: used by the logon scheduled task (and anyone who
    // wants a background daemon). The parent closes its console (no
    // terminal coupling, no window), re-spawns itself windowless with
    // stdout/stderr on the log file, and exits — the daemon survives
    // terminal closes and outlives every launcher.
    if args.first().map(String::as_str) == Some("daemon") && args.contains(&"--detach".to_string())
    {
        // flock-equivalent: fail fast if a daemon already holds the mutex
        // (before opening a console or spawning anything)
        if ffi::mutex_held_elsewhere(ffi::DAEMON_MUTEX_NAME) {
            eprintln!("mdrv-ds: daemon already running - not starting another");
            return;
        }
        unsafe {
            ffi::FreeConsole();
        }
        let run = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let dir = std::path::Path::new(&run).join("mdrv-ds");
        let _ = std::fs::create_dir_all(&dir);
        // TRUNCATE per run: daemon.log always reflects the CURRENT daemon,
        // in a single encoding (UTF-8). Mixed UTF-16 redirects from other
        // launchers previously made the file undecodable.
        let log = std::fs::File::create(dir.join("daemon.log")).expect("open daemon.log");
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let me = std::env::current_exe().expect("current_exe");
        let child = std::process::Command::new(me)
            .arg("daemon")
            .stdin(std::process::Stdio::null())
            .stdout(log.try_clone().expect("clone log"))
            .stderr(log)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("spawn detached daemon");
        let _ = child.id();
        return;
    }
    let cmd = args.first().map(String::as_str).unwrap_or("status");
    let game_dir = flag_value(&args, "--game-dir");
    let exit = match cmd {
        "status" => status(game_dir.as_deref()),
        "install" => install(game_dir.as_deref()),
        "restore" => restore(game_dir.as_deref()),
        "monitor" => monitor(),
        "selftest" => selftest(),
        "daemon" => daemon(),
        "mouse" => mouse(args.get(1).map(String::as_str)),
        "buttons" => buttons_verb(
            args.contains(&"--bt".to_string()),
            !args.contains(&"--no-keepalive".to_string()),
            args.contains(&"--raw".to_string()),
        ),
        "calibrate" => calibrate(&args[1..]),
        "bt" => bt_verb(&args[1..]),
        "loopback-probe" => loopback_probe(&args[1..]),
        "forward-test" => forward_test(&args[1..]),
        "autostart" => autostart_verb(&args[1..]),
        "devices" => match mdrv_ds::wasapi::describe_render_endpoints() {
            Ok(list) => {
                for (name, is_default, ch, rate) in list {
                    println!(
                        "{} {:<28} mix {} ch @ {} Hz",
                        if is_default { "*" } else { " " },
                        name,
                        ch,
                        rate
                    );
                }
                0
            }
            Err(e) => {
                eprintln!("enum failed: {e}");
                1
            }
        },
        "help" | "-h" | "--help" => {
            usage();
            0
        }
        other => {
            eprintln!("unknown command: {other}");
            usage();
            2
        }
    };
    std::process::exit(exit);
}

fn usage() {
    println!(
        "mdrv-ds — DualSense toolkit for FF16 (dead zone, chords, touchpad mouse, NVS calibration)\n\
         \n\
         usage: mdrv-ds <command> [args]\n\
         \n\
         commands:\n\
           status                     pad, shim and config state\n\
           install [--game-dir <p>]   copy the shim into the FF16 dir (mdrv-ds.asi)\n\
           restore [--game-dir <p>]   remove the shim from the FF16 dir\n\
           monitor                    live stick values, raw vs dead-zoned\n\
           daemon                     run the chord/touchpad-mouse daemon (resident)\n\
           mouse on|off|toggle|status touchpad-as-mouse state (daemon picks it up)\n\
           buttons [--bt]             live button dump (verify the button map)\n\
           calibrate <sub>            firmware-level stick calibration:\n\
             status                     NVS lock state + live finetune block\n\
             dump                       back up the live block to a TOML file\n\
             apply [--yes] [--config <p>]  write [calibration] block from config\n\
             restore [--file <p>] [--yes]  restore a dumped backup\n\
             native center              guided Sony center calibration (0x82)\n\
             native range               guided Sony range calibration (0x82)\n\
             reboot                     reboot the pad (applies pending NVS state)\n\
           selftest                   end-to-end hook verification\n\
           autostart on|off|status    register/remove the daemon at logon\n\
                                      (scheduled task, hidden, no time cap)\n\
           loopback-probe <pid> [--seconds N] [--channels N]\n\
                                      per-channel stats of a process's audio\n\
                                      (WASAPI process loopback; diagnoses\n\
                                      whether FF16's haptic ch3/4 survive)\n\
         \n\
         config: %APPDATA%\\mdrv-ds\\config.toml (Windows Roaming profile)"
    );
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

// ---- logon autostart (scheduled task via schtasks XML) ---------------------

const AUTOSTART_TASK: &str = "mdrv-ds-daemon";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn autostart_xml(exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo>
    <Description>mdrv-ds daemon (DualSense toolkit for FF16)</Description>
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
      <Arguments>daemon --detach</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        exe = xml_escape(exe),
    )
}

fn schtasks(args: &[&str]) -> (i32, String) {
    let out = Command::new("schtasks")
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

fn daemon_deploy_self() -> Result<std::path::PathBuf, String> {
    let run = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let dir = std::path::Path::new(&run).join("mdrv-ds");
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

/// `autostart on|off|status`: register/remove a hidden logon scheduled task
/// running the daemon (with the intermediate-shell log pattern).
fn autostart_verb(args: &[String]) -> i32 {
    let mode = args.first().map(String::as_str).unwrap_or("status");
    if mode == "status" {
        let (code, _) = schtasks(&["/Query", "/TN", AUTOSTART_TASK]);
        println!(
            "autostart: {}",
            if code == 0 {
                "registered (logon, hidden)"
            } else {
                "not registered"
            }
        );
        return 0;
    }
    if mode == "off" {
        let (code, text) = schtasks(&["/Delete", "/TN", AUTOSTART_TASK, "/F"]);
        if code == 0 {
            println!("autostart: removed");
        } else {
            println!("autostart: not removed ({})", text.trim());
        }
        return 0;
    }
    if mode != "on" {
        eprintln!("usage: autostart on|off|status");
        return 2;
    }
    let running = mdrv_ds::wasapi::find_process_pid("mdrv-ds-daemon.exe");
    let deployed = match daemon_deploy_self() {
        Ok(p) => p,
        Err(_) if running.is_some() => {
            // daemon holds the exe lock; registering still works
            std::path::Path::new(&std::env::var("LOCALAPPDATA").unwrap_or_default())
                .join("mdrv-ds")
                .join("mdrv-ds-daemon.exe")
        }
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let log = deployed.parent().unwrap().join("daemon.log");
    let xml = autostart_xml(&deployed.to_string_lossy());
    let tmp = std::env::temp_dir().join("mdrv-ds-autostart-task.xml");
    // schtasks demands UTF-16 for task XML (UTF-8 fails with "unable to
    // switch the encoding"); BOM + LE, declaration must match.
    let mut xml16: Vec<u8> = vec![0xFF, 0xFE];
    for u in xml.encode_utf16() {
        xml16.extend_from_slice(&u.to_le_bytes());
    }
    if let Err(e) = std::fs::write(&tmp, xml16) {
        eprintln!("writing task xml failed: {e}");
        return 1;
    }
    let (code, text) = schtasks(&[
        "/Create",
        "/TN",
        AUTOSTART_TASK,
        "/XML",
        &tmp.to_string_lossy(),
        "/F",
    ]);
    if code != 0 {
        eprintln!("schtasks failed: {}", text.trim());
        eprintln!("(if access is denied, run once from an elevated prompt)");
        return 1;
    }
    println!(
        "autostart: registered (logon, hidden; log: {})",
        log.display()
    );
    // Convenience: start it now if not already running.
    if running.is_none() {
        let _ = Command::new("powershell")
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &format!("& '{}' daemon *> '{}'", deployed.display(), log.display()),
            ])
            .spawn();
        println!("daemon started now (subsequent runs at logon)");
    }
    0
}

/// Play a 440 Hz test tone through the ForwardRender path (the exact
/// render code the sink uses) — proves the endpoint independently of
/// the game/capture side. `forward-test [device-substring] [seconds]`;
/// no args = the configured [bt] forward_device.
fn forward_test(args: &[String]) -> i32 {
    let (device, seconds) = match (args.first(), args.get(1)) {
        (Some(d), s) => (d.clone(), s.and_then(|v| v.parse().ok()).unwrap_or(10u64)),
        (None, _) => {
            let (_, cfg) = load_settings();
            (cfg.bt.forward_device.clone(), 10)
        }
    };
    let buffer_ms = flag_value(args, "--buffer-ms")
        .and_then(|v| v.parse().ok())
        .unwrap_or(40u32);
    let mut fw = match mdrv_ds::wasapi::ForwardRender::start(&device, buffer_ms) {
        Ok(Some(f)) => f,
        Ok(None) => {
            eprintln!("no endpoint started");
            return 1;
        }
        Err(e) => {
            eprintln!("forward render failed: {e}");
            return 1;
        }
    };
    println!(
        "forward-test: 440 Hz tone -> {} for {seconds} s (listen now)",
        fw.describe
    );
    let mut phase = 0.0f32;
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut next = Instant::now();
    while Instant::now() < deadline {
        let mut chunk = Vec::with_capacity(480 * 2);
        for _ in 0..480 {
            let v = phase.sin() * 0.4;
            chunk.push(v);
            chunk.push(v);
            phase += 2.0 * std::f32::consts::PI * 440.0 / 48000.0;
            if phase > 2.0 * std::f32::consts::PI * 1000.0 {
                phase -= 2.0 * std::f32::consts::PI * 1000.0;
            }
        }
        if fw.tx.send(chunk).is_err() {
            eprintln!("render thread died mid-tone");
            return 1;
        }
        next += Duration::from_millis(10);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    fw.stop();
    println!("forward-test: done");
    0
}

/// Diagnostics for the BT-haptics source question: capture a process's
/// audio via WASAPI process loopback and report per-channel energy. If
/// FF16's quad stream survives (ch3/4 active), haptics can be derived
/// straight from loopback.
fn loopback_probe(args: &[String]) -> i32 {
    let Some(pid) = args.first().and_then(|v| v.parse::<u32>().ok()) else {
        eprintln!("usage: loopback-probe <pid> [--seconds N] [--channels N]");
        return 2;
    };
    let seconds = flag_value(args, "--seconds")
        .and_then(|v| v.parse().ok())
        .unwrap_or(15u64);
    let channels = flag_value(args, "--channels")
        .and_then(|v| v.parse().ok())
        .unwrap_or(4usize);
    println!("process loopback: pid {pid}, {seconds} s, requesting {channels} ch @ 48 kHz f32...");
    let stats = match mdrv_ds::wasapi::probe_process(pid, seconds, channels) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("probe failed: {e}");
            return 1;
        }
    };
    println!(
        "captured {} frames ({:.1} s of audio)",
        stats.frames,
        stats.frames as f64 / 48_000.0
    );
    let labels = ["FL", "FR", "RL(haptics)", "RR(haptics)"];
    let mut any_haptic = false;
    let mut any_audio = false;
    for c in 0..stats.channels {
        let label = labels.get(c).copied().unwrap_or("?");
        let db = if stats.peak[c] > 0.0 {
            20.0 * stats.peak[c].log10()
        } else {
            f32::NEG_INFINITY
        };
        let active_s = stats.active[c] as f64 / 48_000.0;
        println!(
            "  ch{} {:<12} peak {:+6.1} dBFS, active {:6.1} s",
            c + 1,
            label,
            db,
            active_s
        );
        if c >= 2 && stats.active[c] > 4800 {
            any_haptic = true;
        }
        if c < 2 && stats.active[c] > 4800 {
            any_audio = true;
        }
    }
    if any_haptic {
        println!(
            "VERDICT: QUAD — haptic channels carry audio; process loopback is a viable BT haptics source"
        );
    } else if any_audio {
        println!(
            "VERDICT: STEREO — music present, ch3/4 silent (game opened stereo, or loopback folded to the mix)"
        );
    } else {
        println!("VERDICT: SILENT — no audio captured from this process");
    }
    0
}

fn resolve_game_dir(explicit: Option<&str>) -> Option<PathBuf> {
    if let Some(d) = explicit {
        let p = PathBuf::from(d);
        if p.join("ffxvi.exe").exists() {
            return Some(p);
        }
        eprintln!("warning: {} has no ffxvi.exe", p.display());
        return Some(p);
    }
    pad::discover_game_dir()
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_default()
}

fn load_settings() -> (PathBuf, config::Settings) {
    let home = config::home_config_path();
    if home.exists() {
        return (home.clone(), config::Settings::load_or_default(&home));
    }
    let game = resolve_game_dir(None).map(|d| d.join(config::GAME_CONFIG_FILE_NAME));
    if let Some(ref g) = game {
        if g.exists() {
            return (g.clone(), config::Settings::load_or_default(g));
        }
    }
    (home, config::Settings::default())
}

fn present(p: &Path) -> &'static str {
    if p.exists() {
        "present"
    } else {
        "MISSING"
    }
}

fn status(game_dir: Option<&str>) -> i32 {
    let pads = pad::find_pads();
    if pads.is_empty() {
        println!("pad:    not found (is the DualSense on and connected?)");
    } else {
        for p in &pads {
            println!(
                "pad:    {} [{}] (input {} B, output {} B, feature {} B)",
                p.model.name(),
                p.path,
                p.input_report_len,
                p.output_report_len,
                p.feature_report_len
            );
        }
    }
    let Some(dir) = resolve_game_dir(game_dir) else {
        println!("game:   FF16 install not found (pass --game-dir)");
        return 1;
    };
    println!("game:   {}", dir.display());
    println!(
        "loader: dinput8.dll (ASI loader) {}",
        present(dir.join("dinput8.dll").as_path())
    );
    println!(
        "shim:   mdrv-ds.asi {}",
        present(dir.join("mdrv-ds.asi").as_path())
    );
    let (cfg_path, cfg) = load_settings();
    println!(
        "config: {} (ps={}, chords={}, input inner/outer={:.2}/{:.2})",
        cfg_path.display(),
        if cfg.ps.swallow() { "swallow" } else { "pass" },
        cfg.chords.map.len(),
        cfg.input.inner_dz,
        cfg.input.outer_dz
    );
    for (k, v) in &cfg.chords.map {
        println!("chord:  PS+{k} -> {v}");
    }
    println!(
        "mouse:  touchpad-as-mouse {}",
        if mouse_mode_on() { "on" } else { "off" }
    );
    0
}

fn install(game_dir: Option<&str>) -> i32 {
    let Some(dir) = resolve_game_dir(game_dir) else {
        eprintln!("FF16 install not found; pass --game-dir <path>");
        return 1;
    };
    let shim = exe_dir().join("mdrv_ds.dll");
    if !shim.exists() {
        eprintln!(
            "built shim not found: {} (cargo build --release first)",
            shim.display()
        );
        return 1;
    }
    let dest = dir.join("mdrv-ds.asi");
    if let Err(e) = std::fs::copy(&shim, &dest) {
        eprintln!("copy failed: {e} (is FF16 running? close it first)");
        return 1;
    }
    let home = config::home_config_path();
    if !home.exists() {
        if let Err(e) = config::write_default_config(&home) {
            eprintln!("config write failed: {e}");
            return 1;
        }
        println!("wrote default config {}", home.display());
    }
    println!("installed {}", dest.display());
    println!("restart FF16 to load the shim");
    0
}

fn restore(game_dir: Option<&str>) -> i32 {
    let Some(dir) = resolve_game_dir(game_dir) else {
        eprintln!("FF16 install not found; pass --game-dir <path>");
        return 1;
    };
    let dest = dir.join("mdrv-ds.asi");
    if dest.exists() {
        if let Err(e) = std::fs::remove_file(&dest) {
            eprintln!("remove failed: {e} (is FF16 running? close it first)");
            return 1;
        }
        println!("removed {}", dest.display());
    } else {
        println!("nothing to remove");
    }
    0
}

/// Where the launcher exe lives: the `[launcher] exe` override, else
/// the daemon's own folder, else the installed %LOCALAPPDATA% copy.
/// Err = nowhere findable (the chord reports it).
fn launcher_exe(cfg: &config::Settings) -> std::path::PathBuf {
    if !cfg.launcher.exe.is_empty() {
        return std::path::PathBuf::from(&cfg.launcher.exe);
    }
    let sibling = exe_dir().join("mdrv-ds-launcher.exe");
    if sibling.exists() {
        return sibling;
    }
    let installed = std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .map(|p| p.join("mdrv-ds").join("mdrv-ds-launcher.exe"))
        .unwrap_or(sibling);
    installed
}

fn mouse_state_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into());
    Path::new(&base).join("mdrv-ds").join("mouse-mode")
}

fn mouse_mode_on() -> bool {
    std::fs::read_to_string(mouse_state_path())
        .map(|s| s.trim().eq_ignore_ascii_case("on"))
        .unwrap_or(false)
}

fn write_mouse_mode(on: bool) {
    let p = mouse_state_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(&p, if on { "on" } else { "off" });
}

fn mouse(arg: Option<&str>) -> i32 {
    match arg {
        None | Some("status") => {
            println!(
                "touchpad-as-mouse: {}",
                if mouse_mode_on() { "on" } else { "off" }
            );
            0
        }
        Some("on") => {
            write_mouse_mode(true);
            println!("touchpad-as-mouse: on (daemon applies immediately)");
            0
        }
        Some("off") => {
            write_mouse_mode(false);
            println!("touchpad-as-mouse: off");
            0
        }
        Some("toggle") => {
            let now = !mouse_mode_on();
            write_mouse_mode(now);
            println!("touchpad-as-mouse: {}", if now { "on" } else { "off" });
            0
        }
        Some(other) => {
            eprintln!("unknown mouse arg: {other} (on|off|toggle|status)");
            2
        }
    }
}

fn buttons_verb(bt_only: bool, keepalive: bool, raw: bool) -> i32 {
    let pads = pad::find_pads();
    if pads.is_empty() {
        println!("no DualSense/DualShock gamepad interface found (is the pad on?)");
        return 1;
    }
    let p = &pads[0];
    println!("dumping {} [{}]", p.path, p.model.name());
    println!("press buttons - sticks L/R and triggers are shown too; Ctrl+C stops");
    // Only pads that want periodic writes get them (routing / BT
    // keep-alive); a USB DS4 must get none.
    if keepalive {
        pad::spawn_keepalive(p.model, &p.path);
    }
    let mut file = match std::fs::File::open(&p.path) {
        Ok(f) => f,
        Err(e) => {
            println!("open failed: {e}");
            return 1;
        }
    };
    // Read buffers follow the pad's caps: hidclass rejects a buffer
    // smaller than InputReportByteLength (DS4 BT collections need
    // more than the old fixed 128 — os error 1784).
    let mut buf = vec![0u8; p.input_report_len.max(128) as usize];
    let mut last = Instant::now() - Duration::from_secs(1);
    let mut last_inter = last;
    let mut inter_frames: u64 = 0;
    loop {
        match file.read(&mut buf) {
            Ok(0) => {}
            Ok(n) => {
                let Some(shape) = buttons::shape_for(p.model, &buf[..n]) else {
                    continue;
                };
                if !buttons::is_input_frame(&buf[..n], shape) {
                    inter_frames += 1;
                    if last_inter.elapsed() >= Duration::from_millis(1000) {
                        last_inter = Instant::now();
                        println!("[inter] non-input frame filtered, total {inter_frames}");
                    }
                    continue;
                }
                if bt_only && shape != buttons::Shape::Bt {
                    continue;
                }
                if last.elapsed() < Duration::from_millis(100) {
                    continue;
                }
                last = Instant::now();
                if raw {
                    let head: String = buf[..n.min(24)]
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<Vec<_>>()
                        .join(" ");
                    println!(
                        "[{:?}] {} | {}",
                        shape,
                        head,
                        buttons::dump(&buf[..n], shape)
                    );
                } else {
                    println!("[{:?}] {}", shape, buttons::dump(&buf[..n], shape));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                println!("read failed: {e}");
                return 1;
            }
        }
    }
}

fn monitor() -> i32 {
    let pads = pad::find_pads();
    if pads.is_empty() {
        println!("no DualSense/DualShock gamepad interface found (is the pad on?)");
        return 1;
    }
    let p = &pads[0];
    println!("monitoring {} [{}]", p.path, p.model.name());
    // Stick display runs through the DualSense-shaped deadzone view; a
    // DS4 gets no reshaped sticks, but over BT still gets its keep-alive.
    if p.model == pad::PadModel::DualSense {
        println!("move the sticks; Ctrl+C stops (keep-alive writer is running)");
        pad::spawn_keepalive(p.model, &p.path);
    } else {
        println!("move the sticks; Ctrl+C stops");
        if !p.path.to_ascii_lowercase().contains("&mi_") {
            pad::spawn_keepalive(p.model, &p.path);
        }
    }
    let (_, cfg) = load_settings();
    let dz = deadzone::DzCfg::from(&cfg.input);
    println!(
        "deadzone: enabled={} inner_dz={:.2} outer_dz={:.2} curve={:.2}",
        dz.enabled, dz.inner_dz, dz.outer_dz, dz.curve
    );
    let mut file = match std::fs::File::open(&p.path) {
        Ok(f) => f,
        Err(e) => {
            println!("open failed: {e}");
            return 1;
        }
    };
    // Read buffers follow the pad's caps: hidclass rejects a buffer
    // smaller than InputReportByteLength (DS4 BT collections need
    // more than the old fixed 128 — os error 1784).
    let mut buf = vec![0u8; p.input_report_len.max(128) as usize];
    let mut last = Instant::now() - Duration::from_secs(1);
    // Symmetric scale: byte 0 -> -1.00 and 255 -> +1.00 (the asymmetric
    // (v-128)/128 can only ever show +0.99 on positive extremes).
    let norm = |v: u8| (v as f64 - 127.5) / 127.5;
    loop {
        match file.read(&mut buf) {
            Ok(0) => continue,
            Ok(n) => {
                let Some(raw) = deadzone::sticks(&buf[..n]) else {
                    continue;
                };
                if last.elapsed() < Duration::from_millis(100) {
                    continue;
                }
                last = Instant::now();
                let mut work = [0u8; 128];
                work[..n].copy_from_slice(&buf[..n]);
                deadzone::transform_report(&mut work[..n], &dz);
                let out = deadzone::sticks(&work[..n]).unwrap_or(raw);
                println!(
                    "L raw({:+.2},{:+.2}) -> out({:+.2},{:+.2})   R raw({:+.2},{:+.2}) -> out({:+.2},{:+.2})",
                    norm(raw[0]),
                    norm(raw[1]),
                    norm(out[0]),
                    norm(out[1]),
                    norm(raw[2]),
                    norm(raw[3]),
                    norm(out[2]),
                    norm(out[3])
                );
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                println!("read failed: {e}");
                return 1;
            }
        }
    }
}

fn run_action(action: &chords::Action, cfg_path: &std::path::Path, held_bits: u64) {
    match action {
        chords::Action::MouseToggle => {
            let now = !mouse_mode_on();
            write_mouse_mode(now);
            println!(
                "[daemon] touchpad-as-mouse {}",
                if now { "on" } else { "off" }
            );
            mdrv_ds::pipe::notify(
                mdrv_ds::pipe::NotifyTopic::Mouse,
                "Touchpad mouse",
                if now {
                    "On: the touchpad moves the pointer"
                } else {
                    "Off: the touchpad is back to its own gestures"
                },
                "info",
            );
        }
        chords::Action::Pin => {
            let msg = mdrv_ds::pin::toggle();
            mdrv_ds::logln(&msg);
            let detail = msg.strip_prefix("[daemon] ").unwrap_or(&msg);
            let kind = if msg.contains("pinned") && !msg.contains("unpinned") {
                "ok"
            } else if msg.contains("no foreground") {
                "warn"
            } else {
                "info"
            };
            mdrv_ds::pipe::notify(
                mdrv_ds::pipe::NotifyTopic::Pin,
                "Always on top",
                detail,
                kind,
            );
        }
        chords::Action::Dashboard => {
            let msg = mdrv_ds::pipe::toggle_gui();
            mdrv_ds::logln(&msg);
        }
        chords::Action::Legend => {
            // The chord legend popup: rows from the live config, held
            // bits from the report that fired it (so the GUI closes on
            // the first NEW button press).
            let cfg = mdrv_ds::config::Settings::load_or_default(cfg_path);
            let rows = chords::legend_rows(&cfg.chords).len();
            let n = mdrv_ds::pipe::show_legend(&cfg.chords, held_bits);
            mdrv_ds::logln(&format!(
                "[daemon] chord legend shown ({rows} rows, {n} gui)"
            ));
        }
        chords::Action::Capture => {
            // Capture, encode and sound run on a side thread: BitBlt can
            // block for a frame or two and the HID read loop must never
            // stall. Settings come from disk so [capture] edits apply
            // live like every other knob.
            let cp = cfg_path.to_owned();
            std::thread::spawn(move || {
                let cfg = mdrv_ds::config::Settings::load_or_default(&cp);
                let dir = if cfg.capture.dir.is_empty() {
                    None
                } else {
                    Some(std::path::PathBuf::from(&cfg.capture.dir))
                };
                let sound_file = if cfg.capture.sound_file.is_empty() {
                    None
                } else {
                    Some(std::path::PathBuf::from(&cfg.capture.sound_file))
                };
                let (path, err) = mdrv_ds::capture::run_shot(
                    dir.as_deref(),
                    cfg.capture.sound,
                    sound_file.as_deref(),
                );
                mdrv_ds::pipe::set_last_shot(&path, &err);
                if err.is_empty() {
                    mdrv_ds::logln(&format!("[daemon] shot saved: {path}"));
                } else {
                    mdrv_ds::logln(&format!("[daemon] shot FAILED: {err}"));
                }
            });
        }
        chords::Action::VolUp => volume_action(true),
        chords::Action::VolDown => volume_action(false),
        chords::Action::DanteOverlay => dantetl_command("overlay", "DanteTL overlay"),
        chords::Action::DanteCapture => dantetl_command("capture", "DanteTL capture"),
        chords::Action::VolMute => {
            std::thread::spawn(|| {
                if let Some(v) = mdrv_ds::volume::toggle_mute() {
                    mdrv_ds::pipe::set_volume(v.percent, v.muted);
                    mdrv_ds::logln(&format!(
                        "[daemon] volume: {}% {}",
                        v.percent,
                        if v.muted { "muted" } else { "unmuted" }
                    ));
                } else {
                    mdrv_ds::logln("[daemon] volume: endpoint volume unavailable");
                }
            });
        }
        chords::Action::Combo(mods, key) => {
            println!("[daemon] key combo: {}", action.spec());
            // Off the read loop: send_combo takes ~90 ms of sleeps, and a
            // stalled HID read would drop pad reports.
            let mods = mods.clone();
            let key = *key;
            std::thread::spawn(move || mdrv_ds::ffi::send_combo(&mods, key));
        }
        chords::Action::Launcher => {
            // Off the read loop; resolving touches the disk.
            let cfg_path = cfg_path.to_owned();
            std::thread::spawn(move || {
                let exe = launcher_exe(&mdrv_ds::config::Settings::load_or_default(&cfg_path));
                match Command::new(&exe).spawn() {
                    Ok(_) => {
                        mdrv_ds::logln(&format!("[daemon] launcher started: {}", exe.display()));
                        mdrv_ds::pipe::notify(
                            mdrv_ds::pipe::NotifyTopic::Launcher,
                            "Launcher",
                            "Opening the shelf",
                            "ok",
                        );
                    }
                    Err(e) => {
                        mdrv_ds::logln(&format!(
                            "[daemon] launcher FAILED ({}): {e}",
                            exe.display()
                        ));
                        mdrv_ds::pipe::notify(
                            mdrv_ds::pipe::NotifyTopic::Launcher,
                            "Launcher unavailable",
                            &e.to_string(),
                            "warn",
                        );
                    }
                }
            });
        }
        chords::Action::Shell(cmd) => {
            let _ = Command::new("powershell")
                .args(["-NoProfile", "-Command", cmd])
                .spawn();
        }
    }
}

/// One-shot command to DanteTL's local pipe (the patched artifact maps
/// "overlay"/"capture" onto its shortcut path). Side thread: a connect
/// attempt can block briefly while DanteTL is starting.
fn dantetl_command(command: &'static str, title: &'static str) {
    std::thread::spawn(
        move || match mdrv_ds::ipc::send_command("dantetl-commands", command) {
            Ok(()) => {
                mdrv_ds::logln(&format!("[daemon] dantetl: {command}"));
                mdrv_ds::pipe::notify(
                    mdrv_ds::pipe::NotifyTopic::Dante,
                    title,
                    "Sent to DanteTL",
                    "ok",
                );
            }
            Err(code) => {
                mdrv_ds::logln(&format!(
                    "[daemon] dantetl unreachable for '{command}' (win32 error {code})"
                ));
                mdrv_ds::pipe::notify(
                    mdrv_ds::pipe::NotifyTopic::Dante,
                    title,
                    &format!("DanteTL is not reachable (error {code})"),
                    "warn",
                );
            }
        },
    );
}

/// Master-volume step on a side thread (WASAPI COM calls take a few ms
/// and the HID read loop must never stall). Pushes the new state for
/// the GUI's volume card; hold-repeats simply call this again.
fn volume_action(up: bool) {
    std::thread::spawn(move || {
        if let Some(v) = mdrv_ds::volume::step(up) {
            mdrv_ds::pipe::set_volume(v.percent, v.muted);
            mdrv_ds::logln(&format!(
                "[daemon] volume: {}%{}",
                v.percent,
                if v.muted { " (muted)" } else { "" }
            ));
        } else {
            mdrv_ds::logln("[daemon] volume: endpoint volume unavailable");
        }
    });
}

/// Current USB amp byte from the (hot-reloaded) config, curve-mapped.
#[allow(dead_code)]
fn usb_vol(cfg_path: &std::path::Path) -> u8 {
    let s = mdrv_ds::config::Settings::load_or_default(cfg_path);
    mdrv_ds::config::vol_byte(s.usb.volume, s.usb.curve)
}

/// USB jack-routing writer: engage on (re)connect and effective-route
/// changes, minimal re-assert every 2 s (which doubles as the USB
/// keep-alive). Re-asserts never claim rumble/trigger authority, so
/// interleaved game haptics reports are untouched. The config is re-read
/// every heartbeat: `[usb] volume` AND `[usb] route` apply live within
/// 2 s. "auto" follows the physical jack (latch edges arrive on `rx`);
/// "jack"/"speaker" override it.
fn usb_routing_loop(
    path: &str,
    rx: std::sync::mpsc::Receiver<bool>,
    cfg_path: std::path::PathBuf,
    run: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) {
    use std::io::Write;
    let mut latched = false; // physical jack state
    let mut engaged: Option<bool> = None; // effective route last engaged
    let mut muted: Option<bool> = None; // forward-mute state last engaged
    loop {
        // Audio-ownership gate (plan Phase 2): with several DualSenses
        // only the USB audio pad routes; a demoted loop idles without
        // writing and re-engages from scratch when promoted again.
        let active = run
            .as_ref()
            .map(|r| r.load(std::sync::atomic::Ordering::Relaxed))
            .unwrap_or(true);
        if !active {
            engaged = None;
            muted = None;
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
        {
            engaged = None; // force a fresh engage after (re)connect
            loop {
                std::thread::sleep(Duration::from_secs(2));
                while let Ok(j) = rx.try_recv() {
                    latched = j;
                }
                let s = mdrv_ds::config::Settings::load_or_default(&cfg_path);
                let jack = match s.usb.route {
                    mdrv_ds::config::Route::Auto => latched,
                    mdrv_ds::config::Route::Jack => true,
                    mdrv_ds::config::Route::Speaker => false,
                };
                // Forward muting: while [bt] forward is active and the jack
                // is empty, the pad's audible amp is forced to 0 (the music
                // plays on the external device; haptics are unaffected -
                // they never pass this amp). The Windows mixer multiplies
                // on top, so 0 here is always full mute.
                let mute = s.bt.forward && !jack;
                let vol = if mute {
                    0
                } else {
                    // The Windows mixer owns runtime loudness: the amp
                    // register is the UAC feature unit the mixer writes,
                    // so engaging with the config byte would stomp the
                    // user's system volume on every daemon start (the
                    // restart-spike). Mirror the live system volume
                    // instead, with [usb] volume as the cap; when the
                    // system read fails fall back to the config value.
                    let sys = mdrv_ds::volume::read()
                        .map(|v| v.percent)
                        .unwrap_or(s.usb.volume);
                    mdrv_ds::config::vol_byte(sys.min(s.usb.volume), s.usb.curve)
                };
                if engaged != Some(jack) || muted != Some(mute) {
                    let first = engaged.is_none();
                    engaged = Some(jack);
                    muted = Some(mute);
                    if !first {
                        mdrv_ds::logln(&format!(
                            "[daemon] usb route -> {} (vol {vol}{})",
                            if jack { "jack" } else { "speaker" },
                            if mute { ", muted (forward)" } else { "" }
                        ));
                    }
                    if f.write_all(&mdrv_ds::jack::usb_engage_report(jack, vol))
                        .is_err()
                    {
                        break;
                    }
                    continue;
                }
                let report = mdrv_ds::jack::usb_reassert_report(jack);
                if f.write_all(&report).is_err() {
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// USB-side forward engine (mirror of the BT sink's forward semantics):
/// while the pad is on USB and FF16 runs, render the game's music (ch1/2
/// of its quad stream) to the external endpoint — but ONLY while the jack
/// is empty (jack_plugged() == false); with the jack plugged the pad's
/// native UAC jack carries the music and the Q15 stays silent. Haptics
/// (ch3/4) are NEVER touched here — the pad plays them natively via UAC.
fn usb_forward_loop(
    cfg_bt: mdrv_ds::config::BtCfg,
    usb_buffer_ms: u32,
    _cfg_path: std::path::PathBuf,
) {
    loop {
        // gate on transport: USB only (BT forwarding belongs to the sink)
        match mdrv_ds::bt::find_output_pad() {
            Some((_, t)) if t == mdrv_ds::bt::Transport::Usb => {}
            _ => {
                std::thread::sleep(std::time::Duration::from_secs(5));
                continue;
            }
        }
        // wait for the game (the stream only exists while it runs)
        let pid = loop {
            if let Some(p) = mdrv_ds::wasapi::find_process_pid("ffxvi.exe") {
                break p;
            }
            std::thread::sleep(std::time::Duration::from_secs(2));
        };
        let mut fw =
            match mdrv_ds::wasapi::ForwardRender::start(&cfg_bt.forward_device, usb_buffer_ms) {
                Ok(Some(f)) => {
                    mdrv_ds::logln(&format!(
                        "[usb-forward] -> {} (buffer {usb_buffer_ms} ms)",
                        f.describe
                    ));
                    f
                }
                _ => {
                    mdrv_ds::logln("[usb-forward] render unavailable - retrying");
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
            };
        let mut cap = match mdrv_ds::wasapi::ProcessCapture::start(pid, 4) {
            Ok(c) => c,
            Err(e) => {
                mdrv_ds::logln(&format!("[usb-forward] capture failed: {e}"));
                fw.stop();
                std::thread::sleep(std::time::Duration::from_secs(2));
                continue;
            }
        };
        mdrv_ds::logln(&format!("[usb-forward] capturing ffxvi pid {pid}"));
        // liveness poller (tasklist stalls 200-300 ms - keep it off the
        // feed path, same as the BT sink)
        let live = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(pid));
        let live2 = live.clone();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done2 = done.clone();
        std::thread::spawn(move || loop {
            if done2.load(std::sync::atomic::Ordering::Relaxed) {
                return;
            }
            let p = mdrv_ds::wasapi::find_process_pid("ffxvi.exe").unwrap_or(0);
            live2.store(p, std::sync::atomic::Ordering::Relaxed);
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
        loop {
            // feed ch1/2 while the jack is empty; drain+discard otherwise
            match cap.rx.try_recv() {
                Ok(block) => {
                    if !mdrv_ds::jack::jack_plugged() {
                        let mut stereo = Vec::with_capacity(block.len() / 4 * 2);
                        for f in 0..block.len() / 4 {
                            stereo.push(block[f * 4]);
                            stereo.push(block[f * 4 + 1]);
                        }
                        if fw.tx.send(stereo).is_err() {
                            mdrv_ds::logln("[usb-forward] render died - stopping engine");
                            break;
                        }
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    mdrv_ds::logln("[usb-forward] capture ended (game exited?)");
                    break;
                }
            }
            // game died without disconnecting the loopback? poll the pid
            if live.load(std::sync::atomic::Ordering::Relaxed) != pid {
                mdrv_ds::logln("[usb-forward] game pid gone - engine restart");
                break;
            }
            // 2 ms poll (1 ms timer resolution): the 20 ms capture buffer
            // must be drained before it overflows
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        cap.stop();
        fw.stop();
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

fn daemon() -> i32 {
    // 1 ms system timer resolution for the daemon's lifetime: the default
    // ~15.6 ms granularity makes sleeps overshoot (10 ms -> 15.6 ms),
    // which starved the forward feed loop (crackles) and jittered the
    // 0x36 cadence. Standard for audio processes.
    unsafe {
        ffi::timeBeginPeriod(1);
    }
    // Single-instance guard (named mutex = flock equivalent): name-based,
    // so it catches every daemon regardless of which exe path launched it;
    // released automatically on exit or crash.
    let lock = match ffi::DaemonMutex::acquire(ffi::DAEMON_MUTEX_NAME) {
        Ok(l) => l,
        Err(()) => {
            eprintln!("daemon: another instance is already running - exiting");
            return 1;
        }
    };
    std::mem::forget(lock); // hold for the process lifetime
    let (cfg_path, cfg) = load_settings();
    let engine = std::sync::Arc::new(std::sync::Mutex::new(chords::Engine::new(&cfg.chords)));
    let margin = cfg.daemon.margin;
    println!("mdrv-ds daemon");
    println!("  config: {}", cfg_path.display());
    println!("  chords: {}", engine.lock().unwrap().chords().len());
    for c in engine.lock().unwrap().chords() {
        println!(
            "    PS+{} -> {}",
            c.button.name(),
            chords::binding_spec(&c.action, c.repeat)
        );
    }
    println!(
        "  touchpad-as-mouse: {} (toggle via chord or `mouse` verb)",
        if mouse_mode_on() { "on" } else { "off" }
    );
    // Control plane: named-pipe status/control server + a 2 s status
    // poller. The GUI connects to the pipe; CLI verbs are unchanged.
    // Config edits apply live to the knobs the routing loop / BT sink
    // re-read per cycle; `reload` reports that honestly.
    let shared = std::sync::Arc::new(mdrv_ds::pipe::Shared::default());
    {
        let shared = shared.clone();
        let cfg_path = cfg_path.clone();
        std::thread::spawn(move || {
            loop {
                // 500 ms regular tick; shot/volume changes poke the
                // condvar so they collect + push within milliseconds.
                shared.set_status(mdrv_ds::pipe::collect_status(&cfg_path));
                mdrv_ds::pipe::status_wait(Duration::from_millis(500));
            }
        });
    }
    // The pin watcher enforces `mdrv:pin` between chord fires: top-most
    // reassert + focus guard once a second, knob read live from disk.
    mdrv_ds::pin::spawn_watcher(&cfg_path);
    {
        let shared = shared.clone();
        let reload_path = cfg_path.clone();
        let reload_engine = engine.clone();
        let shot_path = cfg_path.clone();
        let action_path = cfg_path.clone();
        mdrv_ds::pipe::seed_baseline(&cfg);
        mdrv_ds::pipe::set_config_path(&cfg_path);
        mdrv_ds::pipe::spawn(
            shared.clone(),
            Box::new(move || mdrv_ds::pipe::do_reload(&shared, &reload_path, &reload_engine)),
            Box::new(move || run_action(&mdrv_ds::chords::Action::Capture, &shot_path, 0)),
            Box::new(move |a| run_action(a, &action_path, 0)),
        );
    }
    if cfg.bt.audio {
        println!(
            "  bt-audio: ENABLED ({} , vol {}, Opus {})",
            match cfg.bt.route {
                mdrv_ds::config::Route::Auto => "auto",
                mdrv_ds::config::Route::Jack => "jack",
                mdrv_ds::config::Route::Speaker => "speaker",
            },
            cfg.bt.volume,
            cfg.bt.bitrate
        );
        let cfg_bt = cfg.bt.clone();
        let cfg_path_bt = cfg_path.clone();
        // Retry loop re-checks the transport every cycle so the sink
        // starts/stops as the pad moves between USB and Bluetooth — the
        // spawn decision must not be fixed at daemon start.
        std::thread::spawn(move || {
            loop {
                let Some((info, transport)) = mdrv_ds::bt::find_output_pad() else {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                };
                if transport != mdrv_ds::bt::Transport::Bt {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                }
                let mut sc = mdrv_ds::sink::SinkConfig {
                    route: mdrv_ds::config::Route::Auto,
                    hp_volume: 100,
                    bitrate: 160_000,
                    seconds: 3600,
                    no_mic: cfg_bt.no_mic,
                    haptics: cfg_bt.haptics,
                    haptic_gain: cfg_bt.haptic_gain,
                    forward: cfg_bt.forward,
                    forward_device: cfg_bt.forward_device.clone(),
                    forward_buffer_ms: cfg_bt.forward_buffer_ms,
                    cfg_path: Some(cfg_path_bt.clone()),
                };
                sc.route = cfg_bt.route;
                sc.hp_volume = mdrv_ds::config::vol_byte(cfg_bt.volume, cfg_bt.curve);
                sc.bitrate = cfg_bt.bitrate;
                // With haptics on, wait for the game before streaming: the
                // quad source only exists while ffxvi.exe runs (RE Engine
                // opens its AudioClient once per run).
                let pid = if cfg_bt.haptics {
                    loop {
                        if let Some(pid) = mdrv_ds::wasapi::find_process_pid("ffxvi.exe") {
                            break Some(pid);
                        }
                        std::thread::sleep(std::time::Duration::from_secs(2));
                    }
                } else {
                    None
                };
                let Ok(mut w) =
                    mdrv_ds::bt::PadWriter::open(&info.path, info.output_report_len as usize)
                else {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    continue;
                };
                let _ = mdrv_ds::sink::run(&mut w, &sc, pid);
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        });
    }
    if cfg.bt.forward {
        // USB-side forward: while the pad is on USB, capture FF16's music
        // (ch1/2) via process loopback and render it to the external
        // device whenever the jack is EMPTY. The pad's native UAC music is
        // muted by the routing loop (amp bytes to 0); haptics ride the
        // UAC channels natively and are never touched. Mirrors the BT
        // sink's forward semantics.
        let cfg_bt = cfg.bt.clone();
        let cfg_path_fwd = cfg_path.clone();
        let usb_buf = cfg.usb.forward_buffer_ms;
        std::thread::spawn(move || usb_forward_loop(cfg_bt, usb_buf, cfg_path_fwd));
    }
    println!("Ctrl+C stops.");
    // Multi-pad (plan Phase 2): one reader thread per connected pad,
    // keyed by the stable pad identity. The cursor owner (P1) comes
    // from [pads].p1 and is re-evaluated per tick, so a Make-P1 flip
    // lands without reconnecting anything. Chord and nav state are per
    // pad (see `pad_reader`); config stays global (the plan's non-goals
    // keep it that way).
    let serviced: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    // Said once per run if a ViGEm pad shows up that the stream reader
    // cannot read, so a layout drift on a future bus driver is visible
    // in the log instead of a silently dead feature.
    let mut stream_unreadable_warned = false;
    loop {
        let known = serviced.lock().unwrap().clone();
        for p in pad::find_pads() {
            if known.contains(&p.identity) || mdrv_ds::pipe::is_ignored(&p.identity) {
                continue;
            }
            serviced.lock().unwrap().push(p.identity.clone());
            let cfg = cfg.clone();
            let cfg_path = cfg_path.clone();
            let serviced = serviced.clone();
            std::thread::spawn(move || pad_reader(p, cfg, cfg_path, serviced));
        }
        // Streamed-game chords: the virtual Xbox 360 pad ViGEmBus
        // creates while a Moonlight/Sunshine stream is up, re-armed on
        // this same 2 s cadence as the Sony pads above. The marker in
        // `serviced` gates a second spawn while the reader is alive;
        // the reader removes it when its connection dies so the next
        // tick picks up the next stream.
        if cfg.chords.stream && !known.contains(&stream::STREAM_IDENTITY.to_string()) {
            if let Some(sp) = stream::find_stream_pad() {
                serviced
                    .lock()
                    .unwrap()
                    .push(stream::STREAM_IDENTITY.to_string());
                let cfg = cfg.clone();
                let cfg_path = cfg_path.clone();
                let serviced = serviced.clone();
                std::thread::spawn(move || stream_reader(sp, cfg, cfg_path, serviced));
            } else if !stream_unreadable_warned && stream::stream_pad_present() {
                stream_unreadable_warned = true;
                mdrv_ds::logln(
                    "[daemon] a ViGEm virtual pad is present but none of its interfaces has the XUSB gamepad layout - streamed chords off (MDRV_PAD_DEBUG=1 lists the caps)",
                );
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// One pad's reader thread: owns the connection, the touch engine,
/// the jack latch and its own chord/nav state (edge state must never
/// be shared across pads — two readers feeding one engine overwrite
/// each other's held bits), and drives the cursor only while it is
/// P1. On a lost pad it cleans itself out of the registry so the
/// enumeration loop re-arms it on reconnect.
fn pad_reader(
    p: pad::PadInfo,
    cfg: mdrv_ds::config::Settings,
    cfg_path: std::path::PathBuf,
    serviced: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    let margin = cfg.daemon.margin;
    // Chord edge state is per-pad (see the fn doc); the registration
    // lets config reloads rebuild this engine in place.
    let engine = std::sync::Arc::new(std::sync::Mutex::new(chords::Engine::new(&cfg.chords)));
    mdrv_ds::pipe::register_chord_engine(engine.clone());
    let nav = std::sync::Arc::new(std::sync::Mutex::new(mdrv_ds::nav::Nav::default()));
    // Read buffers follow the pad's caps: hidclass rejects a buffer
    // smaller than InputReportByteLength (DS4 BT collections need
    // more than the old fixed 128 — os error 1784).
    let mut buf = vec![0u8; p.input_report_len.max(128) as usize];
    let transport = mdrv_ds::bt::Transport::from_path(&p.path);
    let usb = transport == mdrv_ds::bt::Transport::Usb;
    mdrv_ds::pipe::pad_connected(&p.identity, p.model.name(), if usb { "usb" } else { "bt" });
    let ctl = match mdrv_ds::pipe::PadCtl::open(
        &p.identity,
        p.model,
        transport,
        &p.path,
        p.output_report_len as usize,
        p.feature_report_len as usize,
    ) {
        Ok(c) => {
            mdrv_ds::pipe::register_pad_ctl(c.clone());
            Some(c)
        }
        Err(e) => {
            mdrv_ds::logln(&format!("[daemon] pad ctl open failed: {e}"));
            None
        }
    };
    mdrv_ds::logln(&format!(
        "[daemon] pad connected: {} [{} {}] ({})",
        p.model.name(),
        if usb { "usb" } else { "bt" },
        p.identity,
        p.path
    ));
    // USB DualSense: the routing thread doubles as the keep-alive (its
    // 2 s re-asserts are output traffic). The pad drops its audio
    // config when the UAC stream re-opens (game launch), so the
    // heartbeat is mandatory, not an optimization. Writes gate on
    // audio ownership: with several DualSenses only the USB audio pad
    // (first live) routes. BT pads get the plain keep-alive in their
    // own dialect; DS4 USB needs no periodic writes at all.
    let routing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let jack_tx = match (p.model, usb) {
        (pad::PadModel::DualSense, true) => {
            let (tx, rx) = std::sync::mpsc::channel::<bool>();
            let path = p.path.clone();
            let cp = cfg_path.clone();
            let run = routing.clone();
            std::thread::spawn(move || usb_routing_loop(&path, rx, cp, Some(run)));
            Some(tx)
        }
        (model, usb) => {
            if !usb || model == pad::PadModel::DualSense {
                pad::spawn_keepalive(model, &p.path);
            }
            None
        }
    };
    let mut latch = mdrv_ds::jack::JackLatch::default();
    let mut touch_engine = mdrv_ds::mouse::TouchState::default();
    // Touch settings follow reloads: seeded from the running config,
    // refreshed on the mode tick below so a tray/gui flip lands
    // without a restart.
    let mut touch = mdrv_ds::pipe::touch_settings()
        .map(|c| {
            (
                c.daemon.touch_mode,
                c.daemon.touch_sens,
                c.daemon.tap_ms,
                c.daemon.long_ms,
            )
        })
        .unwrap_or((
            cfg.daemon.touch_mode,
            cfg.daemon.touch_sens,
            cfg.daemon.tap_ms,
            cfg.daemon.long_ms,
        ));
    let mut tcfg = mdrv_ds::mouse::TouchCfg {
        sens: touch.1,
        tap_ms: touch.2,
        long_ms: touch.3,
        ..Default::default()
    };
    // Ownership snapshots, re-evaluated on the mode tick: this pad is
    // P1 (drives the cursor) and/or the USB audio pad (routes, jack).
    let mut audio = mdrv_ds::pipe::is_audio_pad(&p.identity);
    let mut cursor = mdrv_ds::pipe::cursor_owner().as_deref() == Some(p.identity.as_str());
    let mut file = match std::fs::File::open(&p.path) {
        Ok(f) => f,
        Err(_) => {
            mdrv_ds::logln("[daemon] pad open failed; dropping from the registry");
            mdrv_ds::pipe::unregister_chord_engine(&engine);
            drop_pad(&p.identity, &routing, &serviced);
            return;
        }
    };
    let mut mode_check = Instant::now() - Duration::from_secs(1);
    let mut style_hash: Option<u64> = None;
    let mut nav_was = false;
    let mut dash = mdrv_ds::dashnav::DashNav::default();
    let mut dash_was = false;
    loop {
        match file.read(&mut buf) {
            Ok(n) if n > 0 => {
                let now = Instant::now();
                // Model-aware parse: the DS4 USB envelope collides
                // with the DualSense's, so shape_of is not enough.
                let Some(shape) = buttons::shape_for(p.model, &buf[..n]) else {
                    continue;
                };
                if !buttons::is_input_frame(&buf[..n], shape) {
                    continue;
                }
                if let Some(b) = buttons::battery(&buf[..n], shape) {
                    mdrv_ds::pipe::pad_battery(&p.identity, b);
                }
                // Jack sensing reads DualSense status bytes and binds
                // to the USB audio pad only; DS4 bytes at those
                // offsets are IMU data (plan invariant: DS4 parse
                // yields no jack bits).
                if p.model == pad::PadModel::DualSense && audio {
                    if let Some(j) = mdrv_ds::jack::feed_report(&mut latch, &buf[..n], shape, now) {
                        mdrv_ds::logln(&format!("[daemon] jack: latch -> {j}"));
                        mdrv_ds::jack::JACK_STATE.store(j, std::sync::atomic::Ordering::Relaxed);
                        if let Some(tx) = &jack_tx {
                            let _ = tx.send(j);
                        }
                    }
                }
                if mode_check.elapsed() > Duration::from_millis(500) {
                    mode_check = Instant::now();
                    if let Some(c) = mdrv_ds::pipe::touch_settings() {
                        let fresh = (
                            c.daemon.touch_mode,
                            c.daemon.touch_sens,
                            c.daemon.tap_ms,
                            c.daemon.long_ms,
                        );
                        if fresh != touch {
                            touch = fresh;
                            tcfg = mdrv_ds::mouse::TouchCfg {
                                sens: fresh.1,
                                tap_ms: fresh.2,
                                long_ms: fresh.3,
                                ..Default::default()
                            };
                            mdrv_ds::logln("[daemon] touch settings applied live");
                        }
                    }
                    // Ownership per tick: P1 (cursor) and the USB audio
                    // pad (routing + jack) follow a Make-P1 rewrite
                    // without a reconnect.
                    audio = mdrv_ds::pipe::is_audio_pad(&p.identity);
                    cursor = mdrv_ds::pipe::cursor_owner().as_deref() == Some(p.identity.as_str());
                    routing.store(audio, std::sync::atomic::Ordering::Relaxed);
                    if let Some(c) = &ctl {
                        if c.take_disconnect() {
                            pad_disconnect(c, &p, usb);
                            break;
                        }
                        let force = c.dirty.swap(false, std::sync::atomic::Ordering::Relaxed);
                        apply_pad_style(c, &p.identity, &mut style_hash, force);
                        for v in c.take_verbs() {
                            let c2 = c.clone();
                            std::thread::spawn(move || mdrv_ds::pipe::run_pad_verb(c2, v));
                        }
                    }
                }
                let (fired, held_bits) = {
                    let mut e = engine.lock().unwrap();
                    let fired = e.step(&buf[..n], shape);
                    // Same report the engine just saw, same threshold:
                    // the chord legend closes on the first NEW press.
                    let bits = chords::pressed_bits(&buf[..n], shape, e.trigger_at());
                    (fired, bits)
                };
                for (btn, action, is_repeat) in fired {
                    if !is_repeat {
                        println!("[daemon] chord PS+{} fired", btn.name());
                    }
                    run_action(&action, &cfg_path, held_bits);
                }
                mdrv_ds::pipe::legend_activity(held_bits);
                // Launcher nav: while the launcher is open (its guard
                // mutex exists) the pad is the grid's controller. The
                // probe is cached inside `nav`; taps go out on side
                // threads so the read loop never stalls.
                let nav_on = nav.lock().unwrap().active();
                if nav_on != nav_was {
                    nav_was = nav_on;
                    mdrv_ds::logln(&format!(
                        "[daemon] launcher nav {}",
                        if nav_on { "on" } else { "off" }
                    ));
                }
                if nav_on {
                    for vk in nav.lock().unwrap().step(&buf[..n], shape, &cfg.launcher) {
                        std::thread::spawn(move || mdrv_ds::ffi::send_key(vk));
                    }
                }
                // Dashboard nav: while the dashboard window has the
                // focus (the GUI said so over the pipe) P1's plain
                // buttons drive it instead of the game. Events reach
                // the GUI as data over the pipe, never as synthesized
                // keys, so nothing leaks into another window.
                let dash_on = cursor && !nav_on && mdrv_ds::pipe::nav_on();
                if dash_on != dash_was {
                    dash_was = dash_on;
                    if dash_on {
                        // The button that opened the dashboard may still
                        // be down: take it as held, not as a fresh press.
                        dash.prime(&buf[..n], shape);
                    } else {
                        dash.reset();
                    }
                    mdrv_ds::logln(&format!(
                        "[daemon] dashboard nav {}",
                        if dash_on { "on" } else { "off" }
                    ));
                }
                if dash_on {
                    for k in dash.step(&buf[..n], shape) {
                        mdrv_ds::pipe::push_nav(k);
                    }
                }
                // Cursor: only P1 drives the mouse; other pads' touch
                // output is suppressed (plan Phase 2).
                if cursor && mouse_mode_on() {
                    let ps = buttons::down(&buf[..n], shape, buttons::Btn::Ps);
                    let t0 = buttons::touch0(&buf[..n], shape).and_then(|(t, x, y)| {
                        if t {
                            Some((x, y))
                        } else {
                            None
                        }
                    });
                    let bd = buttons::down(&buf[..n], shape, buttons::Btn::Touchpad);
                    match touch.0 {
                        mdrv_ds::config::TouchMode::Relative => {
                            let acts = touch_engine.step(t0, bd, ps, Instant::now(), &tcfg);
                            mdrv_ds::mouse::apply(&acts);
                        }
                        mdrv_ds::config::TouchMode::Absolute => {
                            if let Some((x, y)) = t0 {
                                let (w, h) = buttons::touch_extents(shape);
                                let (nx, ny) = mdrv_ds::mouse::map_touch(x, y, w, h, margin);
                                mdrv_ds::mouse::move_normalized(nx, ny);
                            }
                        }
                    }
                }
            }
            Ok(_) => {}
            Err(e) => {
                mdrv_ds::logln(&format!("[daemon] pad read error: {e}"));
                break;
            }
        }
    }
    mdrv_ds::logln(&format!(
        "[daemon] pad lost: {} ({})",
        p.identity,
        p.model.name()
    ));
    mdrv_ds::pipe::unregister_chord_engine(&engine);
    mdrv_ds::pipe::unregister_pad_ctl(&p.identity);
    drop_pad(&p.identity, &routing, &serviced);
}

/// The streamed-game chords reader: opens the ViGEmBus virtual Xbox
/// 360 pad found by `stream::find_stream_pad`, translates each XUSB
/// report into a DualSense USB frame (`stream::xusb_to_dualsense`)
/// and feeds the UNCHANGED chord engine, so the same [chords]
/// bindings fire while a Moonlight/Sunshine stream runs. Chords
/// only — no output reports ever reach the virtual pad and it never
/// enters the PADS registry. The engine's swallow masks are
/// meaningless here too (the game reads the ViGEm pad directly, not
/// our copy), so fired actions run straight through `run_action`
/// like a physical pad's. One reader per stream: a blocking read
/// errors out when the host ends the stream and ViGEmBus destroys
/// the pad; the engine is unregistered and the serviced marker
/// released so the discovery loop re-arms on the next stream.
fn stream_reader(
    p: stream::StreamPad,
    cfg: mdrv_ds::config::Settings,
    cfg_path: std::path::PathBuf,
    serviced: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    // Per-stream engine, registered so config reloads rebuild it in
    // place (CHORD_ENGINES) like every pad reader's.
    let engine = std::sync::Arc::new(std::sync::Mutex::new(chords::Engine::new(&cfg.chords)));
    mdrv_ds::pipe::register_chord_engine(engine.clone());
    mdrv_ds::logln(&format!(
        "[daemon] stream pad connected (ViGEm virtual Xbox 360 pad, chords only; {}-byte HID input report)",
        p.input_report_len
    ));
    let clean_exit = || {
        mdrv_ds::pipe::unregister_chord_engine(&engine);
        serviced
            .lock()
            .unwrap()
            .retain(|s| s != stream::STREAM_IDENTITY);
    };
    let mut file = match std::fs::File::open(&p.path) {
        Ok(f) => f,
        Err(e) => {
            mdrv_ds::logln(&format!("[daemon] stream pad open failed: {e}"));
            clean_exit();
            return;
        }
    };
    // Read buffers follow the pad's caps, same rule as pad_reader:
    // hidclass rejects a buffer smaller than InputReportByteLength.
    let mut buf = vec![0u8; p.input_report_len.max(128) as usize];
    // Caps were confirmed at discovery; per report the `00 14` header
    // is located (offset 0 bare, 1 behind hidclass's report-id byte).
    // One warning per device (this reader's lifetime is one device) so
    // a layout mismatch is diagnosable without spam.
    let mut warned_layout = false;
    let mut ds = [0u8; 64];
    loop {
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let Some(frame) = stream::xusb_frame(&buf[..n]) else {
            if !warned_layout {
                warned_layout = true;
                mdrv_ds::logln(&format!(
                    "[daemon] stream pad report carries no XUSB `00 14` header ({n} bytes read) - reports skipped"
                ));
            }
            continue;
        };
        stream::xusb_to_dualsense(frame, &mut ds);
        let (fired, held_bits) = {
            let mut e = engine.lock().unwrap();
            let fired = e.step(&ds, buttons::Shape::Usb);
            // Same translated frame the engine just saw, same threshold.
            let bits = chords::pressed_bits(&ds, buttons::Shape::Usb, e.trigger_at());
            (fired, bits)
        };
        for (btn, action, is_repeat) in fired {
            if !is_repeat {
                println!("[daemon] stream chord PS+{} fired", btn.name());
            }
            run_action(&action, &cfg_path, held_bits);
        }
        mdrv_ds::pipe::legend_activity(held_bits);
    }
    mdrv_ds::logln("[daemon] stream pad disconnected (stream ended?)");
    clean_exit();
}

/// Writes the resolved lightbar/player-LED style when it changed (or
/// when a verb asked for a re-assert). `style = "off"` / `color =
/// "none"` write nothing. Brightness and the player-LED pattern
/// (`brightness` / `pattern` in the pad's config) ride along on
/// DualSense writes only.
fn apply_pad_style(
    ctl: &std::sync::Arc<mdrv_ds::pipe::PadCtl>,
    identity: &str,
    hash: &mut Option<u64>,
    force: bool,
) {
    let Some(cfg) = mdrv_ds::pipe::touch_settings() else {
        return;
    };
    let slot = mdrv_ds::pipe::player_slot(identity).max(1);
    let rgb = cfg.pads.resolve_color(identity, slot);
    let pc = cfg.pads.pad.get(identity);
    // The pad's own "off"/"none" blanks the lightbar (a black write);
    // the other None cases (global style off, auto with no free player
    // slot) keep leaving the lightbar alone.
    let blank = pc
        .map(|p| matches!(p.color.trim().to_ascii_lowercase().as_str(), "off" | "none"))
        .unwrap_or(false);
    let rgb = rgb.or_else(|| blank.then_some((0, 0, 0)));
    let brightness = pc.map_or(2, |x| x.brightness);
    let pattern = pc.and_then(|x| x.pattern);
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mix = |h: &mut u64, b: u64| {
        *h ^= b;
        *h = h.wrapping_mul(0x100_0000_01b3);
    };
    match rgb {
        Some((r, g, b)) => {
            mix(&mut h, 1);
            mix(&mut h, r as u64);
            mix(&mut h, g as u64);
            mix(&mut h, b as u64);
        }
        None => mix(&mut h, 0),
    }
    if blank {
        mix(&mut h, 2);
    }
    mix(&mut h, slot as u64);
    mix(&mut h, brightness as u64);
    mix(&mut h, pattern.map_or(-1i64, |p| p as i64) as u64);
    mix(
        &mut h,
        match ctl.model {
            pad::PadModel::DualSense => 1,
            pad::PadModel::DualShock4 => 2,
        },
    );
    if !force && *hash == Some(h) {
        return;
    }
    *hash = Some(h);
    let Some((r, g, b)) = rgb else {
        return;
    };
    let res = match ctl.model {
        pad::PadModel::DualSense => {
            let mut st = mdrv_ds::bt::StateBlock::new();
            st.color_only(r, g, b);
            match pattern {
                // Explicit override (0 hides the lights); auto follows
                // the player slot, clamped so a sixth pad lights all five.
                Some(p) => {
                    st.player_leds(mdrv_ds::bt::player_led_pattern_bits(p));
                }
                None => {
                    st.player_led_pattern(slot.min(5));
                }
            }
            st.led_brightness(brightness);
            ctl.writer.lock().unwrap().write_state(&st)
        }
        pad::PadModel::DualShock4 => {
            let rep = mdrv_ds::bt::ds4_report(ctl.transport, ctl.output_len, 0, 0, (r, g, b), None);
            ctl.writer.lock().unwrap().write_raw(&rep)
        }
    };
    if let Err(e) = res {
        mdrv_ds::logln(&format!("[daemon] pad lightbar write failed: {e}"));
    }
    *ctl.rgb.lock().unwrap() = (r, g, b);
}

/// Per-pad Disconnect. USB pads are soft-ignored (dropped and skipped by
/// enumeration until Re-enable). Bluetooth DualSense gets the 0x08
/// power-off feature report (IOCTL fallback); DS4 gets the Bluetooth
/// disconnect IOCTL.
fn pad_disconnect(ctl: &std::sync::Arc<mdrv_ds::pipe::PadCtl>, p: &pad::PadInfo, usb: bool) {
    if usb {
        mdrv_ds::pipe::add_ignored(&p.identity);
        mdrv_ds::pipe::poke_status();
        mdrv_ds::logln(&format!("[daemon] pad soft-disconnected: {}", p.identity));
        return;
    }
    match p.model {
        pad::PadModel::DualSense => {
            let rep = mdrv_ds::bt::power_off_dualsense(ctl.feature_len);
            let ok = ctl.writer.lock().unwrap().set_feature(&rep).is_ok();
            if !ok {
                mdrv_ds::logln("[daemon] DualSense power-off feature failed; trying BT disconnect");
                let _ = mdrv_ds::bt::disconnect_bluetooth(&p.path);
            }
        }
        pad::PadModel::DualShock4 => {
            if !mdrv_ds::bt::disconnect_bluetooth(&p.path) {
                mdrv_ds::logln("[daemon] DS4 Bluetooth disconnect failed");
            }
        }
    }
    mdrv_ds::logln(&format!("[daemon] pad disconnected: {}", p.identity));
}

/// Removes a dead pad everywhere: routing gate, registry, serviced
/// list (the enumeration loop then re-arms it on reconnect).
fn drop_pad(
    identity: &str,
    routing: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    serviced: &std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    routing.store(false, std::sync::atomic::Ordering::Relaxed);
    mdrv_ds::pipe::pad_disconnected(identity);
    serviced.lock().unwrap().retain(|id| id != identity);
}

fn bt_verb(args: &[String]) -> i32 {
    use mdrv_ds::bt;
    let sub = args.first().map(String::as_str).unwrap_or("info");
    let Some((info, transport)) = bt::find_output_pad() else {
        eprintln!("no DualSense found (USB or BT)");
        return 1;
    };
    let mut w = match bt::PadWriter::open(&info.path, info.output_report_len as usize) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("open failed ({transport:?} {}): {e}", info.path);
            return 1;
        }
    };
    println!(
        "pad: {} [{}] (out {} B)",
        info.path,
        transport.name(),
        info.output_report_len
    );
    let arg = |i: usize| args.get(i).map(String::as_str);
    match sub {
        "info" => {
            println!(
                "transport: {} (seq 0..15, BT reports CRC-32 seed 0xA2)",
                transport.name()
            );
            0
        }
        "lightbar" => {
            let (r, g, b) = match (
                arg(1).and_then(|v| v.parse().ok()),
                arg(2).and_then(|v| v.parse().ok()),
                arg(3).and_then(|v| v.parse().ok()),
            ) {
                (Some(r), Some(g), Some(b)) => (r, g, b),
                _ => {
                    eprintln!("usage: bt lightbar <r> <g> <b>   (0-255)");
                    return 2;
                }
            };
            let mut st = bt::StateBlock::new();
            st.lightbar(r, g, b);
            match w.write_state(&st) {
                Ok(_) => {
                    println!("lightbar -> {r},{g},{b}");
                    0
                }
                Err(e) => {
                    eprintln!("write failed: {e}");
                    1
                }
            }
        }
        "rumble" => {
            let (l, r) = match (
                arg(1).and_then(|v| v.parse().ok()),
                arg(2).and_then(|v| v.parse().ok()),
            ) {
                (Some(l), Some(r)) => (l, r),
                _ => {
                    eprintln!("usage: bt rumble <left 0-255> <right 0-255>   (300 ms burst)");
                    return 2;
                }
            };
            let mut st = bt::StateBlock::new();
            st.rumble(l, r);
            if w.write_state(&st).is_err() {
                eprintln!("write failed");
                return 1;
            }
            std::thread::sleep(Duration::from_millis(300));
            let mut off = bt::StateBlock::new();
            off.rumble(0, 0);
            match w.write_state(&off) {
                Ok(_) => {
                    println!("rumble burst done");
                    0
                }
                Err(e) => {
                    eprintln!("off write failed: {e}");
                    1
                }
            }
        }
        "trigger" => {
            // bt trigger off | bt trigger resistance <start> <force>
            let mut st = bt::StateBlock::new();
            match arg(1) {
                Some("off") => {
                    st.trigger(Some((bt::TRIGGER_OFF, 0, 0)), Some((bt::TRIGGER_OFF, 0, 0)));
                }
                Some("resistance") => {
                    let (start, force) = match (
                        arg(2).and_then(|v| v.parse().ok()),
                        arg(3).and_then(|v| v.parse().ok()),
                    ) {
                        (Some(s), Some(f)) => (s, f),
                        _ => {
                            eprintln!("usage: bt trigger resistance <start 0-9> <force 0-8>");
                            return 2;
                        }
                    };
                    st.trigger(
                        Some((bt::TRIGGER_RESISTANCE, start, force)),
                        Some((bt::TRIGGER_RESISTANCE, start, force)),
                    );
                }
                _ => {
                    eprintln!("usage: bt trigger off | bt trigger resistance <start> <force>");
                    return 2;
                }
            }
            match w.write_state(&st) {
                Ok(_) => {
                    println!("trigger effect set (pull the triggers)");
                    0
                }
                Err(e) => {
                    eprintln!("write failed: {e}");
                    1
                }
            }
        }
        "volume" => {
            let hp: u8 = arg(1).and_then(|v| v.parse().ok()).unwrap_or(0x64);
            let speaker = arg(2) == Some("speaker");
            let mut st = bt::StateBlock::new();
            st.volumes(hp, speaker);
            match w.write_state(&st) {
                Ok(_) => {
                    println!(
                        "volume unlock sent (hp=0x{:02x}, {})",
                        hp,
                        if speaker { "speaker" } else { "jack" }
                    );
                    0
                }
                Err(e) => {
                    eprintln!("write failed: {e}");
                    1
                }
            }
        }
        "recover" => match w.recover(10) {
            Ok(_) => {
                println!("recovery burst sent (10 idle CRC'd 0x31 reports)");
                0
            }
            Err(e) => {
                eprintln!("recover failed: {e}");
                1
            }
        },
        "audio" => {
            if args.get(1).map(String::as_str) == Some("probe") {
                let seconds: u64 = args
                    .iter()
                    .position(|a| a == "--seconds")
                    .and_then(|i| args.get(i + 1))
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(5);
                return match mdrv_ds::sink::probe(seconds) {
                    Ok((rate, packets, samples, peak, mean)) => {
                        println!(
                            "probe: rate={rate} packets={packets} samples={samples} peak={peak:.4} mean={mean:.5} -> {}",
                            if peak > 0.01 {
                                "AUDIO PRESENT"
                            } else if packets == 0 {
                                "NO PACKETS (endpoint idle or no loopback)"
                            } else {
                                "SILENCE"
                            }
                        );
                        0
                    }
                    Err(e) => {
                        eprintln!("probe failed: {e}");
                        1
                    }
                };
            }
            let mut cfg = mdrv_ds::sink::SinkConfig {
                route: mdrv_ds::config::Route::Auto,
                hp_volume: 0x64,
                bitrate: 160_000,
                seconds: 60,
                no_mic: false,
                haptics: false,
                haptic_gain: 1.0,
                forward: args.contains(&"--forward".to_string()),
                forward_device: flag_value(args, "--forward-device").unwrap_or_default(),
                forward_buffer_ms: flag_value(args, "--forward-buffer-ms")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(40),
                cfg_path: None,
            };
            cfg.route = if args.contains(&"--speaker".to_string()) {
                mdrv_ds::config::Route::Speaker
            } else if args.contains(&"--jack".to_string()) {
                mdrv_ds::config::Route::Jack
            } else {
                mdrv_ds::config::Route::Auto
            };
            cfg.no_mic = args.contains(&"--no-mic".to_string());
            let game_pid = if args.contains(&"--game".to_string()) {
                match mdrv_ds::wasapi::find_process_pid("ffxvi.exe") {
                    Some(pid) => {
                        println!("game source: ffxvi.exe pid {pid}");
                        Some(pid)
                    }
                    None => {
                        eprintln!("--game: ffxvi.exe not running; falling back to CABLE");
                        None
                    }
                }
            } else {
                None
            };
            if let Some(v) = flag_value(args, "--seconds").and_then(|v| v.parse().ok()) {
                cfg.seconds = v;
            }
            if let Some(v) = flag_value(args, "--volume").and_then(|v| v.parse().ok()) {
                // percent -> amp byte, perceptual (matches the daemon)
                cfg.hp_volume =
                    mdrv_ds::config::vol_byte(v, mdrv_ds::config::VolumeCurve::Perceptual);
            }
            if let Some(v) = flag_value(args, "--bitrate").and_then(|v| v.parse().ok()) {
                cfg.bitrate = v;
            }
            println!(
                "streaming system audio -> pad {} for {}s (Ctrl+C skips the clean shutdown - let it finish)",
                if matches!(cfg.route, mdrv_ds::config::Route::Jack) {
                    "jack"
                } else if matches!(cfg.route, mdrv_ds::config::Route::Speaker) {
                    "speaker"
                } else {
                    "auto (follows the 3.5mm jack)"
                },
                cfg.seconds
            );
            match mdrv_ds::sink::run(&mut w, &cfg, game_pid) {
                Ok(s) => {
                    println!(
                        "sink: frames={} silence-frames={} dropped-pairs={} haptic-frames={} forwarded={}",
                        s.frames,
                        s.silence_frames,
                        s.dropped_pairs,
                        s.haptic_frames,
                        s.forwarded_frames
                    );
                    0
                }
                Err(e) => {
                    eprintln!("sink failed: {e}");
                    1
                }
            }
        }
        "tone" => {
            let seconds: u64 = args
                .iter()
                .position(|a| a == "--seconds")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| v.parse().ok())
                .unwrap_or(10);
            let jack = !args.contains(&"--speaker".to_string());
            let hp: u8 = args
                .iter()
                .position(|a| a == "--volume")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| v.parse().ok())
                .unwrap_or(0x64);
            let do_init = !args.contains(&"--no-init".to_string());
            let pitch_comp = !args.contains(&"--no-pitch".to_string());
            let interval_us: u64 = args
                .iter()
                .position(|a| a == "--interval-us")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| v.parse().ok())
                .unwrap_or(10_667);
            let amplitude: i16 = args
                .iter()
                .position(|a| a == "--amp")
                .and_then(|i| args.get(i + 1))
                .and_then(|v| v.parse().ok())
                .unwrap_or(10000);
            let silence = args.contains(&"--silence".to_string());
            println!(
                "test tone: 440 Hz ({}), {} µs cadence, via 0x35 ladder reports for {seconds}s -> {}",
                if pitch_comp { "pitched 48/45" } else { "raw" },
                interval_us,
                if jack { "jack" } else { "speaker" }
            );
            match mdrv_ds::sink::tone(
                &mut w,
                seconds,
                jack,
                hp,
                do_init,
                pitch_comp,
                interval_us,
                amplitude,
                silence,
            ) {
                Ok(frames) => {
                    println!("tone: {frames} frames sent");
                    0
                }
                Err(e) => {
                    eprintln!("tone failed: {e}");
                    1
                }
            }
        }
        "bench" => {
            let seconds: u64 = arg(1).and_then(|v| v.parse().ok()).unwrap_or(30);
            let jack = !args.contains(&"--speaker".to_string());
            println!("streaming 0x36 (398 B @ 10.667 ms, silence payload) for {seconds}s...");
            match bt::bench_036(&mut w, seconds, jack) {
                Ok(s) => {
                    let _ = w.recover(10);
                    println!(
                        "writes={} errors={} late-frames={} write-us min/avg/p95/max = {}/{}/{}/{}",
                        s.writes,
                        s.errors,
                        s.late_frames,
                        s.write_us_min,
                        s.write_us_avg,
                        s.write_us_p95,
                        s.write_us_max
                    );
                    0
                }
                Err(e) => {
                    eprintln!("bench failed: {e}");
                    1
                }
            }
        }
        other => {
            eprintln!("unknown bt subcommand: {other} (info|lightbar|rumble|trigger|volume|bench)");
            2
        }
    }
}

/// Feature opcodes are DualSense NVS: a DS4 must never be opened here
/// even when it sorts first (Phase 1 gate — block, don't build).
fn open_feature_pad() -> Option<calibration::FeaturePad> {
    let pads = pad::find_pads();
    let p = pads.iter().find(|p| p.model == pad::PadModel::DualSense)?;
    calibration::FeaturePad::open(&p.path).ok()
}

fn calibrate(args: &[String]) -> i32 {
    let sub = args.first().map(String::as_str).unwrap_or("status");
    let Some(pad) = open_feature_pad() else {
        eprintln!("no DualSense gamepad interface found (is the pad on and idle?)");
        return 1;
    };
    let backup_path = config::home_config_path()
        .parent()
        .map(|d| d.join("calibration-backup.toml"))
        .unwrap_or_else(|| PathBuf::from("calibration-backup.toml"));
    match sub {
        "status" => match (pad.nv_status(), pad.finetune_read()) {
            (Ok(nv), Ok(block)) => {
                println!("nv:    {}", nv.name());
                println!("block: {:?}", block);
                0
            }
            (Ok(nv), Err(e)) => {
                println!("nv: {}", nv.name());
                eprintln!("finetune read failed: {e}");
                1
            }
            (Err(e), _) => {
                eprintln!("nv status failed: {e}");
                1
            }
        },
        "dump" => match pad.finetune_read() {
            Ok(block) => {
                if let Some(d) = backup_path.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                match std::fs::write(&backup_path, calibration::block_to_toml(&block)) {
                    Ok(_) => {
                        println!("block: {:?}", block);
                        println!("backup written: {}", backup_path.display());
                        0
                    }
                    Err(e) => {
                        eprintln!("backup write failed: {e}");
                        1
                    }
                }
            }
            Err(e) => {
                eprintln!("finetune read failed: {e}");
                1
            }
        },
        "apply" => {
            let cfg_path = flag_value(args, "--config").map(PathBuf::from);
            let assume_yes = args.contains(&"--yes".to_string());
            let (path, cfg) = match cfg_path {
                Some(p) => (p.clone(), config::Settings::load_or_default(&p)),
                None => load_settings(),
            };
            println!("config: {}", path.display());
            match calibration::apply_block_from_config(&pad, &cfg.calibration, assume_yes) {
                Ok(msg) => {
                    println!("{msg}");
                    0
                }
                Err(e) => {
                    eprintln!("apply failed: {e}");
                    1
                }
            }
        }
        "restore" => {
            let assume_yes = args.contains(&"--yes".to_string());
            let file = flag_value(args, "--file")
                .map(PathBuf::from)
                .unwrap_or(backup_path);
            match calibration::restore_backup(&pad, &file, assume_yes) {
                Ok(msg) => {
                    println!("{msg}");
                    0
                }
                Err(e) => {
                    eprintln!("restore failed: {e}");
                    1
                }
            }
        }
        "reboot" => match pad.reboot() {
            Ok(_) => {
                println!("pad rebooting (wait for the light bar)");
                0
            }
            Err(e) => {
                eprintln!("reboot failed: {e}");
                1
            }
        },
        "native" => match args.get(1).map(String::as_str) {
            Some("center") => native_center(&pad),
            Some("range") => native_range(&pad),
            _ => {
                eprintln!("usage: calibrate native center|range");
                2
            }
        },
        other => {
            eprintln!("unknown calibrate subcommand: {other}");
            2
        }
    }
}

fn ask(prompt: &str) {
    print!("{prompt}");
    use std::io::Write;
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
}

fn native_center(pad: &calibration::FeaturePad) -> i32 {
    println!("Sony center calibration: leave the sticks UNTOUCHED.");
    ask("press Enter to begin... ");
    match pad.cal_center_begin() {
        Ok(s) => println!("begin: {s:#010x}"),
        Err(e) => {
            eprintln!("begin failed: {e}");
            return 1;
        }
    }
    std::thread::sleep(Duration::from_millis(1200));
    match pad.cal_center_sample() {
        Ok(s) => println!("sample: {s:#010x}"),
        Err(e) => {
            eprintln!("sample failed: {e}");
            return 1;
        }
    }
    match pad.cal_center_end() {
        Ok(s) => println!("end: {s:#010x}"),
        Err(e) => {
            eprintln!("end failed: {e}");
            return 1;
        }
    }
    println!("center calibration committed.");
    0
}

fn native_range(pad: &calibration::FeaturePad) -> i32 {
    println!("Sony range calibration: rotate BOTH sticks fully around their rims.");
    ask("press Enter to begin, then rotate until told to stop... ");
    match pad.cal_range_begin() {
        Ok(s) => println!("begin: {s:#010x}"),
        Err(e) => {
            eprintln!("begin failed: {e}");
            return 1;
        }
    }
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(500));
        print!(".");
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    println!(" stop.");
    match pad.cal_range_end() {
        Ok(s) => println!("end: {s:#010x}"),
        Err(e) => {
            eprintln!("end failed: {e}");
            return 1;
        }
    }
    println!("range calibration committed.");
    0
}

fn selftest() -> i32 {
    let Some(dir) = resolve_game_dir(None) else {
        eprintln!("FF16 install not found; selftest needs its dinput8.dll ASI loader");
        return 1;
    };
    let loader = dir.join("dinput8.dll");
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("current_exe failed: {e}");
            return 1;
        }
    };
    let shim = exe_dir().join("mdrv_ds.dll");
    if !loader.exists() {
        eprintln!("ASI loader not found: {}", loader.display());
        return 1;
    }
    if !shim.exists() {
        eprintln!("shim not built: {}", shim.display());
        return 1;
    }
    let tmp = std::env::temp_dir().join("mdrv-ds-selftest");
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err(e) = std::fs::create_dir_all(&tmp) {
        eprintln!("temp dir failed: {e}");
        return 1;
    }
    let c = |from: &Path, to: &str| -> std::io::Result<()> {
        std::fs::copy(from, tmp.join(to))?;
        Ok(())
    };
    if let Err(e) = (|| -> std::io::Result<()> {
        c(&exe, "mdrv-selftest.exe")?;
        c(&shim, "mdrv-ds.asi")?;
        c(&loader, "dinput8.dll")?;
        std::fs::write(
            tmp.join(config::GAME_CONFIG_FILE_NAME),
            "[input]\nenabled = true\ninner_dz = 0.0\nouter_dz = 0.0\ncurve = 1.0\n\n[ps]\nmode = 'pass'\n",
        )?;
        Ok(())
    })() {
        eprintln!("staging failed: {e}");
        let _ = std::fs::remove_dir_all(&tmp);
        return 1;
    }
    let out = Command::new(tmp.join("mdrv-selftest.exe"))
        .current_dir(&tmp)
        .env("MDRV_DS_SELFTEST_CHILD", "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn();
    let mut child = match out {
        Ok(c) => c,
        Err(e) => {
            eprintln!("spawn failed: {e}");
            let _ = std::fs::remove_dir_all(&tmp);
            return 1;
        }
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    println!(
                        "selftest: FAIL (child timed out — pad not streaming; wake it or start the daemon)"
                    );
                    let _ = std::fs::remove_dir_all(&tmp);
                    return 1;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => {
                eprintln!("wait failed: {e}");
                let _ = std::fs::remove_dir_all(&tmp);
                return 1;
            }
        }
    }
    let mut stdout = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_string(&mut stdout);
    }
    print!("{}", stdout);
    let mut reads = 0u64;
    let mut mismatch = 0u64;
    let mut hooks = 0u64;
    if let Some(line) = stdout.lines().find(|l| l.starts_with("SELFTEST ")) {
        for kv in line["SELFTEST ".len()..].split_whitespace() {
            if let Some(v) = kv.strip_prefix("READS=") {
                reads = v.parse().unwrap_or(0);
            }
            if let Some(v) = kv.strip_prefix("MISMATCH=") {
                mismatch = v.parse().unwrap_or(0);
            }
            if let Some(v) = kv.strip_prefix("HOOKCOUNT=") {
                hooks = v.parse().unwrap_or(0);
            }
        }
    }
    let pass = reads >= 100 && mismatch == 0 && hooks >= 100;
    println!(
        "selftest: {} (reads={reads} identity-mismatches={mismatch} hook-transforms={hooks})",
        if pass { "PASS" } else { "FAIL" }
    );
    let _ = std::fs::remove_dir_all(&tmp);
    if pass {
        0
    } else {
        1
    }
}

fn selftest_child() {
    unsafe {
        mdrv_ds::ffi::LoadLibraryW(mdrv_ds::ffi::wide0("dinput8.dll").as_ptr());
    }
    let shim_mod =
        unsafe { mdrv_ds::ffi::GetModuleHandleW(mdrv_ds::ffi::wide0("mdrv-ds.asi").as_ptr()) };
    println!("child: dinput8 loaded, mdrv-ds.asi module = {shim_mod:#x}");
    std::thread::sleep(Duration::from_millis(500));
    let mut pads = pad::find_pads();
    // The shim hooks DualSense handles only; the self-test exercises
    // the shim, so a lone DS4 is not a usable target.
    pads.sort_by_key(|p| p.model != pad::PadModel::DualSense);
    println!("child: pads={}", pads.len());
    let Some(p) = pads.first().cloned() else {
        println!("SELFTEST READS=0 MISMATCH=0 HOOKCOUNT=0 NOPAD");
        return;
    };
    let Ok(mut file) = std::fs::File::open(&p.path) else {
        println!("SELFTEST READS=0 MISMATCH=0 HOOKCOUNT=0 NOOPEN");
        return;
    };
    println!("child: pad opened");
    pad::spawn_keepalive(p.model, &p.path);
    let deadline = Instant::now() + Duration::from_secs(8);
    let dz = deadzone::DzCfg {
        enabled: true,
        inner_dz: 0.0,
        outer_dz: 0.0,
        curve: 1.0,
    };
    let mut reads = 0u64;
    let mut mismatch = 0u64;
    let mut diag = 0u64;
    // Read buffers follow the pad's caps: hidclass rejects a buffer
    // smaller than InputReportByteLength (DS4 BT collections need
    // more than the old fixed 128 — os error 1784).
    let mut buf = vec![0u8; p.input_report_len.max(128) as usize];
    while reads < 300 {
        if Instant::now() > deadline {
            println!(
                "SELFTEST READS={reads} MISMATCH={mismatch} HOOKCOUNT={} TIMEOUT",
                hook_count()
            );
            print_diag();
            return;
        }
        match file.read(&mut buf) {
            Ok(n) if n > 0 => {
                let Some(raw) = deadzone::sticks(&buf[..n]) else {
                    if diag < 5 {
                        let head: String = buf[..n.min(12)]
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        println!("child: shape-mismatch n={n} head={head}");
                        diag += 1;
                    }
                    continue;
                };
                let mut work = buf.clone();
                deadzone::transform_report(&mut work[..n], &dz);
                let out = deadzone::sticks(&work[..n]).unwrap_or(raw);
                if raw != out {
                    mismatch += 1;
                }
                reads += 1;
            }
            Ok(_) => {
                if diag < 5 {
                    println!("child: zero-length read");
                    diag += 1;
                }
                continue;
            }
            Err(e) => {
                println!("child: read error {e}");
                break;
            }
        }
    }
    println!(
        "SELFTEST READS={reads} MISMATCH={mismatch} HOOKCOUNT={}",
        hook_count()
    );
    print_diag();
}

fn print_diag() {
    let diag = unsafe {
        let m = mdrv_ds::ffi::GetModuleHandleW(mdrv_ds::ffi::wide0("mdrv-ds.asi").as_ptr());
        if m == 0 {
            0u64
        } else {
            let pfn = mdrv_ds::ffi::proc_addr(m, b"mdrv_ds_diag\0");
            if pfn == 0 {
                0
            } else {
                let f: unsafe extern "system" fn() -> u64 = std::mem::transmute(pfn);
                f()
            }
        }
    };
    println!(
        "child: diag install-ran={} originals-resolved={} kernel32-patched={} hid-patched={} tracked-handles={} cfw-hook={} rf-hook={} transform-entered={} ntrf-hook={}",
        diag & 0x2 != 0,
        diag & 0x1 != 0,
        (diag >> 8) & 0xFF,
        (diag >> 16) & 0xFF,
        (diag >> 24) & 0xFF,
        diag & 0x4 != 0,
        diag & 0x8 != 0,
        diag & 0x10 != 0,
        diag & 0x20 != 0
    );
    println!("child: diag ntdll-patched={}", (diag >> 40) & 0xFF);
}

fn hook_count() -> u64 {
    unsafe {
        let m = mdrv_ds::ffi::GetModuleHandleW(mdrv_ds::ffi::wide0("mdrv-ds.asi").as_ptr());
        if m == 0 {
            0
        } else {
            let pfn = mdrv_ds::ffi::proc_addr(m, b"mdrv_ds_transform_count\0");
            if pfn == 0 {
                0
            } else {
                let f: unsafe extern "system" fn() -> u64 = std::mem::transmute(pfn);
                f()
            }
        }
    }
}
