//! Unix process and byte stream. One reader and one bounded, ordered writer.
use anyhow::{Result, anyhow, ensure};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Command, Stdio},
    sync::mpsc::SyncSender,
};
fn dimensions(size: (u16, u16)) -> libc::winsize {
    libc::winsize {
        ws_row: size.1,
        ws_col: size.0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

pub enum Event {
    Output(Vec<u8>),
    Error(std::io::Error),
    Exit(i32),
}

/// Borrowed only for one ordered operation, never exposed as a file descriptor.
pub struct Writer<'a> {
    file: &'a mut File,
    alive: &'a AtomicBool,
}
impl Writer<'_> {
    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        ensure!(self.alive.load(Ordering::Acquire), "Session ended");
        self.file.write_all(data)?;
        Ok(())
    }
    pub fn attributes(&self) -> std::io::Result<libc::termios> {
        unsafe {
            let mut mode = std::mem::zeroed();
            if libc::tcgetattr(self.file.as_raw_fd(), &mut mode) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(mode)
        }
    }
}

type Operation = Box<dyn FnOnce(&mut Writer<'_>) -> Result<()> + Send>;
struct Input {
    operation: Operation,
    receipt: Option<Box<dyn FnOnce(Result<()>) + Send>>,
}
pub struct Pty {
    pub pid: i32,
    master: File,
    writer: SyncSender<Input>,
    closed: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
}
impl Pty {
    pub fn directory(&self) -> Option<PathBuf> {
        if !self.alive.load(Ordering::Acquire) {
            return None;
        }
        #[cfg(target_os = "macos")]
        {
            use std::{ffi::OsStr, mem::MaybeUninit, os::unix::ffi::OsStrExt};
            let mut paths = MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
            let size = size_of::<libc::proc_vnodepathinfo>() as i32;
            // Read the controlling process without spawning lsof on each redraw.
            let got = unsafe {
                libc::proc_pidinfo(
                    self.pid,
                    libc::PROC_PIDVNODEPATHINFO,
                    0,
                    paths.as_mut_ptr().cast(),
                    size,
                )
            };
            if got != size {
                return None;
            }
            let raw = unsafe { paths.assume_init() }.pvi_cdir.vip_path;
            let bytes = raw
                .into_iter()
                .flatten()
                .take_while(|c| *c != 0)
                .map(|c| c as u8)
                .collect::<Vec<_>>();
            if bytes.first() != Some(&b'/') {
                return None;
            }
            Some(PathBuf::from(OsStr::from_bytes(&bytes)))
        }
        #[cfg(target_os = "linux")]
        {
            std::fs::read_link(format!("/proc/{}/cwd", self.pid)).ok()
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        {
            None
        }
    }

    pub fn spawn(
        mut cmd: Command,
        initial: (u16, u16),
        emit: impl Fn(Event) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        let (mut master, mut slave) = (-1, -1);
        // The slave becomes the controlling terminal in the new session, never in the host.
        let mut size = dimensions(initial);
        if unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &raw mut size,
            )
        } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for fd in [&master, &slave] {
            if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        cmd.stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(Stdio::from(slave));
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut reader = master.try_clone()?;
        let mut writer = master.try_clone()?;
        let mut child = cmd.spawn()?;
        let pid = child.id() as i32;
        let alive = Arc::new(AtomicBool::new(true));
        let running = alive.clone();
        let (send, recv) = std::sync::mpsc::sync_channel::<Input>(128);
        let closed = Arc::new(AtomicBool::new(false));
        let failed = closed.clone();
        thread::spawn(move || {
            for input in recv {
                let result = if failed.load(Ordering::Acquire) {
                    Err(anyhow!("Terminal input closed"))
                } else {
                    (input.operation)(&mut Writer {
                        file: &mut writer,
                        alive: &running,
                    })
                };
                if result.as_ref().is_err_and(|e| e.is::<std::io::Error>()) {
                    failed.store(true, Ordering::Release);
                }
                if let Some(done) = input.receipt {
                    done(result)
                }
            }
        });
        let emit = Arc::new(emit);
        let flag = alive.clone();
        let output = emit.clone();
        let drain = thread::spawn(move || {
            let mut buf = [0; 16384];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if !output(Event::Output(buf[..n].to_vec())) {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    // Linux reports EIO when the slave closes.
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                    Err(e) => {
                        output(Event::Error(e));
                        break;
                    }
                }
            }
        });
        thread::spawn(move || {
            let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
            flag.store(false, Ordering::Release);
            // Drain bytes already emitted, even on a short-lived command.
            for _ in 0..50 {
                if drain.is_finished() {
                    break;
                }
                thread::sleep(Duration::from_millis(5))
            }
            emit(Event::Exit(code));
        });
        Ok(Self {
            pid,
            master,
            writer: send,
            closed,
            alive,
        })
    }
    pub fn write(&self, data: Vec<u8>) -> Result<()> {
        self.queue(Input {
            operation: Box::new(move |w| w.write(&data)),
            receipt: None,
        })
    }
    /// A successful enqueue is distinct from delivery. Completion runs on the writer thread.
    pub fn transaction(
        &self,
        operation: impl FnOnce(&mut Writer<'_>) -> Result<()> + Send + 'static,
        done: impl FnOnce(Result<()>) + Send + 'static,
    ) -> Result<()> {
        self.queue(Input {
            operation: Box::new(operation),
            receipt: Some(Box::new(done)),
        })
    }
    fn queue(&self, input: Input) -> Result<()> {
        ensure!(
            !self.closed.load(Ordering::Acquire),
            "Terminal input closed"
        );
        self.writer
            .try_send(input)
            .map_err(|_| anyhow!("terminal input queue full or closed"))
    }
    pub fn resize(&self, size: (u16, u16)) -> Result<()> {
        if unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &dimensions(size)) } < 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    }
    pub fn terminate(self) {
        drop(self)
    }
}
impl Drop for Pty {
    fn drop(&mut self) {
        if self.alive.load(Ordering::Acquire) {
            unsafe {
                libc::kill(-self.pid, libc::SIGHUP);
            }
            let pid = self.pid;
            let alive = self.alive.clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_secs(2));
                if alive.load(Ordering::Acquire) {
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                    }
                }
            });
        }
    }
}
