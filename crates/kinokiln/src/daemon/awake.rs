//! Keeps the Mac from going to sleep while there are jobs to run. macOS counts idle time
//! from the keyboard, not from the GPU, so an unattended render would otherwise stop
//! whenever the Mac idles to sleep and only go on when somebody wakes it.
//!
//! The display may still sleep. Closing the lid or choosing Sleep still puts the Mac to
//! sleep; the job goes on when it wakes.

use std::process::{Child, Command, Stdio};

/// Holds macOS's idle sleep off until dropped.
pub struct Awake(Child);

impl Awake {
    /// None if `caffeinate` cannot be started: jobs run all the same.
    pub fn hold() -> Option<Self> {
        Command::new("/usr/bin/caffeinate")
            // -w: it also ends with the daemon, however the daemon ends.
            .args(["-i", "-w", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .inspect_err(|e| tracing::warn!("the Mac may sleep during jobs: caffeinate: {e}"))
            .ok()
            .map(Self)
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn held_by(pid: u32) -> bool {
        let out = Command::new("pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l.contains(&format!("pid {pid}(")) && l.contains("PreventUserIdleSystemSleep"))
    }

    fn wait_for(want: bool, pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while held_by(pid) != want {
            assert!(Instant::now() < deadline, "sleep held off: expected {want}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn macos_is_told_not_to_sleep_until_it_is_dropped() {
        let awake = Awake::hold().unwrap();
        let pid = awake.0.id();
        wait_for(true, pid);
        drop(awake);
        wait_for(false, pid);
    }
}
