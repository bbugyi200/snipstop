//! Child processes that cannot prompt and cannot outlive their time limit.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How long a stopped child gets to clean up. Git uses it to remove its lock files.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Exit status and captured text of a finished child.
#[derive(Debug)]
pub(crate) struct LimitedOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

impl LimitedOutput {
    /// What to tell the user about a failed run: stderr, or the exit status when it is silent.
    pub fn failure_detail(&self) -> String {
        let stderr = self.stderr.trim();
        if stderr.is_empty() {
            format!("exited with status {}", self.status)
        } else {
            stderr.to_string()
        }
    }
}

/// Run `command` with stdin closed, stopping it and its children once `limit` passes.
///
/// Output goes to unnamed temporary files instead of pipes, so a grandchild that keeps
/// its output open cannot hold this call past the limit.
pub(crate) fn run_limited(command: &mut Command, limit: Duration) -> io::Result<LimitedOutput> {
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    lead_own_group(command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()?;

    let started = Instant::now();
    let mut pause = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let elapsed = started.elapsed();
        if elapsed >= limit {
            stop(&mut child);
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("stopped after {} seconds", limit.as_secs_f32()),
            ));
        }
        thread::sleep(pause.min(limit - elapsed));
        pause = (pause * 2).min(Duration::from_millis(20));
    };

    Ok(LimitedOutput {
        status,
        stdout: read_back(&mut stdout)?,
        stderr: read_back(&mut stderr)?,
    })
}

/// Ask the child and everything it started to stop, then insist.
fn stop(child: &mut Child) {
    signal_group(child, false);
    let asked = Instant::now();
    while asked.elapsed() < STOP_GRACE && matches!(child.try_wait(), Ok(None)) {
        thread::sleep(Duration::from_millis(10));
    }
    signal_group(child, true);
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(unix)]
fn lead_own_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(unix)]
fn signal_group(child: &Child, insist: bool) {
    use rustix::process::{kill_process_group, Pid, Signal};
    // A stopped process cannot act on TERM until it continues.
    let signals: &[Signal] = if insist {
        &[Signal::KILL]
    } else {
        &[Signal::TERM, Signal::CONT]
    };
    let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    for signal in signals {
        let _ = group.map(|group| kill_process_group(group, *signal));
    }
}

#[cfg(not(unix))]
fn lead_own_group(_command: &mut Command) {}

#[cfg(not(unix))]
fn signal_group(_child: &Child, _insist: bool) {}

fn read_back(file: &mut File) -> io::Result<String> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0))?;
    file.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn captures_output_and_exit_status() {
        let output = run_limited(
            &mut sh("echo out; echo err >&2; exit 3"),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert_eq!(output.stdout, "out\n");
        assert_eq!(output.failure_detail(), "err");
    }

    #[test]
    fn stdin_is_closed_so_a_prompt_cannot_wait() {
        let output = run_limited(
            &mut sh("read answer || echo no-input"),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(output.stdout, "no-input\n");
    }

    #[test]
    fn a_slow_child_is_killed_even_when_a_grandchild_keeps_its_output_open() {
        let started = Instant::now();
        let error = run_limited(&mut sh("sleep 5 & sleep 5"), Duration::from_millis(100))
            .expect_err("the child must be stopped");
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn stopping_a_child_stops_what_it_started_after_letting_it_clean_up() {
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name).display().to_string();
        let script = format!(
            "trap 'echo done >{}; exit' TERM; (sleep 2; echo late >{}) & wait",
            path("cleaned"),
            path("late"),
        );
        run_limited(&mut sh(&script), Duration::from_millis(200)).expect_err("too slow");
        assert!(temp.path().join("cleaned").exists());
        thread::sleep(Duration::from_millis(2300));
        assert!(!temp.path().join("late").exists());
    }

    #[test]
    fn a_child_that_ignores_the_request_is_killed() {
        let started = Instant::now();
        run_limited(
            &mut sh("trap '' TERM; sleep 20; sleep 20"),
            Duration::from_millis(100),
        )
        .expect_err("too slow");
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
