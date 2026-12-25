//! The programs sieve starts (cargo, the old change detector): captured, and
//! ended together with their process group when a time limit is over. A program
//! that moves to a group of its own is not reached, except the one sieve started.

use std::process::{Command, Output};
use std::time::Duration;

#[cfg(unix)]
pub fn output(c: &mut Command, limit: Duration) -> Result<Output, String> {
    use rustix::process::{kill_process_group, Pid, Signal};
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Instant;

    fn all(mut r: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut b = Vec::new();
            let _ = r.read_to_end(&mut b);
            let _ = tx.send(b);
        });
        rx
    }
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| e.to_string())?;
    let group = Pid::from_child(&child);
    let until = Instant::now() + limit;
    let left = || until.saturating_duration_since(Instant::now());
    let out = child.stdout.take().map(all);
    let err = child.stderr.take().map(all);
    // the pipes close when the last process that holds them has ended
    let read = |r: Option<mpsc::Receiver<Vec<u8>>>| r.and_then(|r| r.recv_timeout(left()).ok());
    let (stdout, stderr) = (read(out), read(err));
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(s) => break Some(s),
            None if left().is_zero() => break None,
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if let (Some(status), Some(stdout), Some(stderr)) = (status, stdout, stderr) {
        return Ok(Output {
            status,
            stdout,
            stderr,
        });
    }
    let _ = kill_process_group(group, Signal::KILL);
    // it can have left the group
    let _ = child.kill();
    let _ = child.wait();
    Err(format!("ended after {} s", limit.as_secs()))
}

#[cfg(not(unix))]
pub fn output(c: &mut Command, _: Duration) -> Result<Output, String> {
    c.output().map_err(|e| e.to_string())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    // rivet: verifies REQ-046
    #[test]
    fn a_time_limit_ends_everything_the_program_started() {
        let sh = |s: &str, ms: u64| {
            output(
                Command::new("sh").args(["-c", s]),
                Duration::from_millis(ms),
            )
        };
        let o = sh("echo a; echo b >&2; exit 3", 20_000).unwrap();
        assert_eq!(
            (o.status.code(), &o.stdout[..], &o.stderr[..]),
            (Some(3), &b"a\n"[..], &b"b\n"[..])
        );
        // the program left its group: waiting for it must end too
        #[cfg(target_os = "macos")]
        {
            let t = std::time::Instant::now();
            let leave = "setpgrp(0,getpgrp(getppid())); sleep 40";
            let mut perl = Command::new("perl");
            let e = output(perl.args(["-e", leave]), Duration::from_secs(1)).unwrap_err();
            assert!(e.contains("ended after"), "{e}");
            assert!(t.elapsed() < Duration::from_secs(20));
        }
        // the program itself runs on, or has ended and left another behind
        for s in ["sleep 61 & echo $! > F; sleep 61", "sleep 61 & echo $! > F"] {
            let f = std::env::temp_dir().join(format!("sieve-run-{}", std::process::id()));
            let _ = std::fs::remove_file(&f);
            let t = std::time::Instant::now();
            let e = sh(&s.replace('F', &format!("'{}'", f.display())), 1500).unwrap_err();
            assert!(e.contains("ended after"), "{e}");
            assert!(t.elapsed() < Duration::from_secs(20));
            let pid = std::fs::read_to_string(&f).unwrap();
            std::fs::remove_file(&f).unwrap();
            // it is gone once its new parent has collected it
            let gone = (0..100).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                let mut ps = Command::new("ps");
                !output(ps.args(["-p", pid.trim()]), Duration::from_secs(20))
                    .unwrap()
                    .status
                    .success()
            });
            assert!(gone, "{s}: {pid} still runs");
        }
    }
}
