//! Fire-and-forget child processes without zombies.
//!
//! A `Command::spawn()`ed [`Child`] is not reaped on drop: a notification
//! helper or URL opener that fires a process and moves on leaves a defunct
//! entry in the process table until rift exits. Hundreds of desktop
//! notifications / clicked URLs over a long session add up. Spawn through
//! [`spawn_reaped`] instead: a detached thread waits on the child so the
//! kernel entry is released as soon as it exits.

use std::process::Command;

/// Spawn `cmd` fire-and-forget, reaping it on a detached thread (no zombie).
/// Spawn errors are returned as-is; `let _ =` callers keep working unchanged.
pub fn spawn_reaped(cmd: &mut Command) -> std::io::Result<()> {
    cmd.spawn().map(|child| {
        // One short-lived thread per fire-and-forget child: it lives at most
        // as long as the child (a notification banner, an URL opener). If the
        // thread cannot spawn (near-impossible), the child is dropped
        // unreaped — the old behaviour — rather than blocking the caller.
        let _ = std::thread::Builder::new()
            .name("cmd-reaper".into())
            .spawn(move || {
                let mut child = child;
                let _ = child.wait();
            });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawns_successfully_and_reports_spawn_errors() {
        // A real exit-0 child: spawn must succeed (reaping itself is `wait()`
        // on a detached thread — std semantics, nothing to assert racily).
        let ok = spawn_reaped(&mut Command::new("/bin/sh").arg("-c").arg("exit 0"));
        assert!(ok.is_ok(), "{ok:?}");
        // A binary that does not exist must surface the spawn error.
        let err = spawn_reaped(&mut Command::new("/nonexistent-binary-rift-test"));
        assert!(err.is_err());
    }
}
