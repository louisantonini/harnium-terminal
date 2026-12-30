//! Test-only pipe to a raw PTY. No Host, emulator or workspace.
use harnium_pty::{Event, Pty};
use std::{
    io::{self, Read, Write},
    process::Command,
};
fn main() -> anyhow::Result<()> {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "stty raw -echo; printf ready; exec cat"]);
    let p = Pty::spawn(command, (80, 24), |event| match event {
        Event::Output(bytes) => io::stdout()
            .write_all(&bytes)
            .and_then(|_| io::stdout().flush())
            .is_ok(),
        _ => false,
    })?;
    let mut buf = [0; 4096];
    loop {
        let n = io::stdin().read(&mut buf)?;
        if n == 0 {
            return Ok(());
        }
        p.write(buf[..n].to_vec())?;
    }
}
