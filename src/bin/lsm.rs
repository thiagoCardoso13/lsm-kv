//! A small shell over the store: `lsm [--echo] <directory>`. Reads commands from standard input.
//! `--echo` prints each command after a prompt, which makes a piped session read like a transcript.

use lsm_kv::{Db, Options};
use std::io::{self, BufRead, IsTerminal, Write};

fn human(bytes: u64) -> String {
    match bytes {
        b if b >= 1 << 20 => format!("{:.1} MB", b as f64 / (1 << 20) as f64),
        b if b >= 1 << 10 => format!("{:.1} KB", b as f64 / 1024.0),
        b => format!("{b} B"),
    }
}

fn show(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn stats(db: &Db) {
    let s = db.stats();
    println!(
        "wrote {} from the caller; {} to the log, {} flushed, {} by compaction",
        human(s.user_bytes),
        human(s.wal_bytes),
        human(s.flush_bytes),
        human(s.compaction_written)
    );
    println!(
        "write amplification {:.1}x ({} flushes, {} compactions)",
        s.write_amplification(),
        s.flushes,
        s.compactions
    );
    println!(
        "bloom filters ruled out {} of {} table lookups",
        s.bloom_skips, s.bloom_checks
    );
    for (i, (tables, bytes)) in s.levels.iter().enumerate() {
        if *tables > 0 {
            println!("level {i}: {tables} tables, {}", human(*bytes));
        }
    }
}

fn command(db: &mut Db, line: &str) -> Result<bool, lsm_kv::Error> {
    let mut parts = line.splitn(3, ' ');
    let cmd = parts.next().unwrap_or("");
    let (a, b) = (parts.next(), parts.next());
    match (cmd, a, b) {
        ("put", Some(k), Some(v)) => {
            db.put(k, v)?;
            println!("ok");
        }
        ("get", Some(k), _) => match db.get(k)? {
            Some(v) => println!("{}", show(&v)),
            None => println!("(not found)"),
        },
        ("del" | "delete", Some(k), _) => {
            db.delete(k)?;
            println!("ok");
        }
        ("scan", start, end) => {
            let rows = db.scan(start.unwrap_or("").as_bytes(), end.map(str::as_bytes))?;
            let mut n = 0;
            for row in rows {
                let (k, v) = row?;
                if n < 8 {
                    println!("{} = {}", show(&k), show(&v));
                }
                n += 1;
            }
            if n > 8 {
                println!("... {} more", n - 8);
            }
            println!("({n} keys)");
        }
        ("fill", Some(n), _) => {
            let n: u64 = n.parse().unwrap_or(1000);
            let mut x = 88172645463325252u64;
            for i in 0..n {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                db.put(
                    format!("user:{:07}", x % (n * 2)),
                    format!("record {i} {}", "x".repeat(24)),
                )?;
            }
            println!("wrote {n} random keys");
        }
        ("flush", ..) => {
            db.flush()?;
            println!("ok");
        }
        ("compact", ..) => {
            db.compact_all()?;
            println!("ok");
        }
        ("stats", ..) => stats(db),
        ("quit" | "exit", ..) => return Ok(false),
        ("help" | "", ..) => {
            println!("put <key> <value> | get <key> | del <key> | scan [start [end]] | fill <n>");
            println!("flush | compact | stats | quit");
        }
        _ => println!("unknown or incomplete command; try help"),
    }
    Ok(true)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let echo = args
        .iter()
        .position(|a| a == "--echo")
        .map(|i| args.remove(i))
        .is_some();
    let Some(dir) = args.first().cloned() else {
        eprintln!("usage: lsm [--echo] <directory>");
        std::process::exit(2);
    };
    let opts = Options {
        memtable_bytes: 256 * 1024,
        level_base_bytes: 1 << 20,
        target_file_bytes: 512 * 1024,
        ..Options::default()
    };
    let mut db = match Db::open(&dir, opts) {
        Ok(db) => db,
        Err(e) => {
            eprintln!("cannot open {dir}: {e}");
            std::process::exit(1);
        }
    };
    let tty = io::stdin().is_terminal();
    let mut lines = io::stdin().lock().lines();
    loop {
        if tty {
            print!("lsm> ");
            let _ = io::stdout().flush();
        }
        let Some(Ok(line)) = lines.next() else { break };
        if echo {
            println!("lsm> {line}");
        }
        match command(&mut db, line.trim()) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                println!("error: {e}");
                if matches!(e, lsm_kv::Error::Poisoned | lsm_kv::Error::Injected(_)) {
                    break;
                }
            }
        }
    }
}
