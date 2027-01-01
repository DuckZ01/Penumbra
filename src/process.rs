use std::io;
use std::os::unix::process::CommandExt;
use std::process::Command;

/// Configures a `Command` so the Linux kernel automatically sends `SIGTERM` to the
/// child process if its spawning parent thread/process dies (even on `SIGKILL` or crash).
///
/// Only use this on long-lived child processes spawned from threads that live as long
/// as the application (because `PR_SET_PDEATHSIG` triggers when the spawning *thread*
/// exits on Linux).
pub fn die_with_parent(cmd: &mut Command) -> &mut Command {
    // Capture PID in the parent before fork so we can detect if the parent exited
    // in the narrow window between fork() and prctl().
    let parent_pid = unsafe { libc::getpid() };

    // SAFETY: The pre_exec closure only invokes async-signal-safe syscalls
    // (`prctl`, `getppid`, `_exit`) and performs no allocations or locking.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent_pid {
                libc::_exit(1);
            }
            Ok(())
        });
    }

    cmd
}

#[cfg(test)]
mod tests {
    use super::die_with_parent;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn child_receives_sigterm_when_spawning_thread_exits() {
        let (tx, rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let mut cmd = Command::new("sleep");
            cmd.arg("30")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            die_with_parent(&mut cmd);
            let child = cmd.spawn().expect("failed to spawn sleep");
            tx.send(child).expect("failed to send child");
            // Spawning thread exits immediately here -> kernel sends SIGTERM to child.
        });

        let mut child = rx.recv().expect("failed to receive child");
        handle.join().expect("spawning thread panicked");

        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(status) = child.try_wait().expect("try_wait failed") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "child did not terminate after spawning thread exited"
            );
            thread::sleep(Duration::from_millis(10));
        };

        assert_eq!(status.signal(), Some(libc::SIGTERM));
    }
}
