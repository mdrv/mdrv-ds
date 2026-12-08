//! Manual probe: connects to the daemon pipe, prints every line it
//! receives for 10 s while an operator edits config.toml to trigger a
//! push. Run: cargo run --example pipe_probe
use std::io::{BufRead, BufReader, Write};
use std::time::Duration;

fn main() {
    let f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("\\\\.\\pipe\\mdrv-ds")
        .expect("pipe open");
    let mut w = f.try_clone().unwrap();
    // Optional arg: a control command to send after "hello" (default get-status).
    let cmd = std::env::args()
        .nth(1)
        .unwrap_or_else(|| r#"get-status"#.to_owned());
    writeln!(w, r#"{{"v":1,"cmd":"{}"}}"#, cmd).unwrap();
    let reader = std::thread::spawn(move || {
        let r = BufReader::new(f);
        for line in r.lines() {
            let l = line.expect("read");
            println!("RECV {} {}", l.len(), l);
        }
        println!("READER-EOF");
    });
    std::thread::sleep(Duration::from_secs(4));
    println!("probe done");
}
