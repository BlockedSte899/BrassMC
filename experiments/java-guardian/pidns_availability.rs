//! Standalone Linux CI diagnostic. Never create a child, even on success.
use std::io::{self, Write};
use std::os::raw::c_int;

// Linux UAPI <linux/sched.h>. No CLONE_NEWUSER or other namespace changes.
const CLONE_NEWPID: c_int = 0x2000_0000;

unsafe extern "C" {
    fn unshare(flags: c_int) -> c_int;
}

fn main() -> io::Result<()> {
    if !matches!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true")) {
        return Err(io::Error::other("CI-only diagnostic"));
    }

    // SAFETY: Linux unshare takes one integer flag and no pointers. Only
    // request a PID namespace for this disposable caller's future children.
    // No fork, exec, wait, signal, persistent namespace handle or retry.
    let result = unsafe { unshare(CLONE_NEWPID) };
    let outcome = match result {
        0 => "accepted".to_owned(),
        -1 => {
            let errno = io::Error::last_os_error()
                .raw_os_error()
                .filter(|n| *n > 0)
                .ok_or_else(|| io::Error::other("unshare failed without errno"))?;
            format!("unavailable errno={errno}")
        }
        _ => return Err(io::Error::other("unexpected unshare return value")),
    };
    writeln!(
        io::stdout().lock(),
        "unshare(CLONE_NEWPID)={outcome} teardown=NOT_TESTED native_harness=BLOCKED"
    )
}
