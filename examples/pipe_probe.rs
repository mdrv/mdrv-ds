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
    writeln!(w, r#"{{"v":1,"cmd":"get-status"}}"#).unwrap();
    let reader = std::thread::spawn(move || {
        let r = BufReader::new(f);
        for line in r.lines() {
            let l = line.expect("read");
            let head: String = l.chars().take(96).collect();
            println!("RECV {} {}", l.len(), head);
        }
        println!("READER-EOF");
    });
    std::thread::sleep(Duration::from_secs(10));
    println!("probe done");
}
