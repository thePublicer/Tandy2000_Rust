//! Minimal 16-bit stereo PCM WAV writer.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;

pub struct WavWriter {
    f: BufWriter<File>,
    frames: u32,
}

impl WavWriter {
    pub fn create(path: &Path, rate: u32) -> std::io::Result<Self> {
        let mut f = BufWriter::new(File::create(path)?);
        let mut h = Vec::with_capacity(44);
        h.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt ");
        h.extend_from_slice(&16u32.to_le_bytes());
        h.extend_from_slice(&1u16.to_le_bytes()); // PCM
        h.extend_from_slice(&2u16.to_le_bytes()); // channels
        h.extend_from_slice(&rate.to_le_bytes());
        h.extend_from_slice(&(rate * 4).to_le_bytes());
        h.extend_from_slice(&4u16.to_le_bytes());
        h.extend_from_slice(&16u16.to_le_bytes());
        h.extend_from_slice(b"data\0\0\0\0");
        f.write_all(&h)?;
        Ok(WavWriter { f, frames: 0 })
    }

    pub fn write(&mut self, s: &[[i16; 2]]) -> std::io::Result<()> {
        for [l, r] in s {
            self.f.write_all(&l.to_le_bytes())?;
            self.f.write_all(&r.to_le_bytes())?;
        }
        self.frames += s.len() as u32;
        Ok(())
    }

    pub fn finish(mut self) -> std::io::Result<()> {
        let data = self.frames * 4;
        self.f.seek(SeekFrom::Start(4))?;
        self.f.write_all(&(36 + data).to_le_bytes())?;
        self.f.seek(SeekFrom::Start(40))?;
        self.f.write_all(&data.to_le_bytes())?;
        self.f.flush()
    }
}
