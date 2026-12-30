pub mod playback;
pub mod screen;
#[cfg(not(target_os = "ios"))]
pub use harnium_pty as pty;
pub use screen::{Screen, Size};

use anyhow::{Result, ensure};
use std::io::{Read, Write};

pub const RECORD_VERSION: u8 = 1;
pub const CHECKPOINT_VERSION: u8 = 1;
pub const MAX_RECORD: usize = 64 * 1024 * 1024;
#[derive(Clone, Debug)]
pub enum Body {
    Checkpoint(Vec<u8>),
    Output(Vec<u8>),
    Resize(Size),
    Exit(i32),
}
#[derive(Clone, Debug)]
pub struct Record {
    pub seq: u64,
    pub micros: u64,
    pub body: Body,
}
impl Size {
    pub fn valid(self) -> Result<Self> {
        ensure!(
            (2..600).contains(&self.0) && (2..300).contains(&self.1),
            "invalid dimensions"
        );
        Ok(self)
    }
}
impl Record {
    pub fn write(&self, mut to: impl Write) -> Result<()> {
        let (kind, bytes): (u8, &[u8]) = match &self.body {
            Body::Checkpoint(b) => (0, b),
            Body::Output(b) => (1, b),
            Body::Resize(Size(x, y)) => (2, &[x.to_be_bytes(), y.to_be_bytes()].concat()),
            Body::Exit(n) => (3, &n.to_be_bytes()),
        };
        ensure!(bytes.len() <= MAX_RECORD, "record capacity");
        let mut h = [0; 22];
        h[0] = RECORD_VERSION;
        h[1] = kind;
        h[2..10].copy_from_slice(&self.seq.to_be_bytes());
        h[10..18].copy_from_slice(&self.micros.to_be_bytes());
        h[18..].copy_from_slice(&(bytes.len() as u32).to_be_bytes());
        to.write_all(&h)?;
        to.write_all(bytes)?;
        Ok(())
    }
    pub fn read(mut from: impl Read) -> Result<Self> {
        let mut h = [0; 22];
        from.read_exact(&mut h)?;
        ensure!(h[0] == RECORD_VERSION, "terminal version mismatch");
        let seq = u64::from_be_bytes(h[2..10].try_into()?);
        let micros = u64::from_be_bytes(h[10..18].try_into()?);
        let n = u32::from_be_bytes(h[18..].try_into()?) as usize;
        ensure!(
            match h[1] {
                0 => n <= MAX_RECORD,
                1 => n <= 16384,
                2 | 3 => n == 4,
                _ => false,
            },
            "invalid terminal record"
        );
        let mut b = vec![0; n];
        from.read_exact(&mut b)?;
        let body = match h[1] {
            0 => Body::Checkpoint(b),
            1 => Body::Output(b),
            2 => Body::Resize(
                Size(
                    u16::from_be_bytes(b[..2].try_into()?),
                    u16::from_be_bytes(b[2..].try_into()?),
                )
                .valid()?,
            ),
            _ => Body::Exit(i32::from_be_bytes(b[..].try_into()?)),
        };
        Ok(Self { seq, micros, body })
    }
}
