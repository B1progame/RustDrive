//! Pack mode: write everything into ONE store-only .zip as a single sequential stream.
//!
//! Creating tens of thousands of tiny files is limited by per-file work in the filesystem and
//! in antivirus filters, not by the drive's bandwidth. One big sequential write has none of
//! that overhead, so a flash drive can run at its full write speed. The result is a normal
//! ZIP (Explorer opens it) with no compression, so there is no CPU cost and nothing is lost.
//!
//! The writer is streaming (data descriptors, no seeking), supports Zip64 for archives over
//! 4 GB or 65,535 entries, and writes to the drive with sector-aligned direct I/O.

use crate::aligned::{AlignedBuf, ALIGN};
use std::fs::File;
use std::io::{self, Write};
use std::time::{SystemTime, UNIX_EPOCH};

const SAT32: u64 = 0xFFFF_FFFF;

// ---------------------------------------------------------------- direct, aligned sink

/// Buffers into sector-aligned blocks and writes them with direct I/O. The last partial block
/// is zero-padded and the file is truncated back to its real length in `finish`.
pub struct DirectWriter {
    file: File,
    buf: AlignedBuf,
    fill: usize,
    written: u64, // real bytes accepted so far
    direct: bool,
}

impl DirectWriter {
    pub fn new(file: File, block: usize, direct: bool) -> Self {
        let block = block.max(ALIGN).div_ceil(ALIGN) * ALIGN;
        Self { file, buf: AlignedBuf::new(block), fill: 0, written: 0, direct }
    }

    pub fn written(&self) -> u64 {
        self.written
    }

    fn flush_block(&mut self, n: usize) -> io::Result<()> {
        let out = if self.direct && n % ALIGN != 0 {
            let r = n.div_ceil(ALIGN) * ALIGN;
            self.buf.as_mut_slice()[n..r].fill(0);
            r
        } else {
            n
        };
        self.file.write_all(&self.buf.as_slice()[..out])
    }

    /// Flush the tail, drop the padding, and make the data durable on the device.
    pub fn finish(mut self) -> io::Result<File> {
        if self.fill > 0 {
            let n = self.fill;
            self.flush_block(n)?;
            self.fill = 0;
        }
        self.file.set_len(self.written)?;
        self.file.sync_all()?;
        Ok(self.file)
    }
}

impl Write for DirectWriter {
    fn write(&mut self, mut data: &[u8]) -> io::Result<usize> {
        let total = data.len();
        while !data.is_empty() {
            let room = self.buf.len() - self.fill;
            let n = room.min(data.len());
            let at = self.fill;
            self.buf.as_mut_slice()[at..at + n].copy_from_slice(&data[..n]);
            self.fill += n;
            self.written += n as u64;
            data = &data[n..];
            if self.fill == self.buf.len() {
                let full = self.fill;
                self.flush_block(full)?;
                self.fill = 0;
            }
        }
        Ok(total)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ---------------------------------------------------------------- zip writer

struct CEnt {
    name: Vec<u8>,
    crc: u32,
    size: u64,
    off: u64,
    time: u16,
    date: u16,
    z64: bool,
    dir: bool,
}

pub struct Open {
    name: Vec<u8>,
    off: u64,
    crc: crc32fast::Hasher,
    len: u64,
    time: u16,
    date: u16,
    z64: bool,
    dir: bool,
}

pub struct ZipOut<W: Write> {
    w: W,
    off: u64,
    ents: Vec<CEnt>,
}

fn dos_datetime(t: Option<SystemTime>) -> (u16, u16) {
    let secs = t.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(315_532_800); // 1980-01-01
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let year = y.clamp(1980, 2107) as u16;
    let date = ((year - 1980) << 9) | ((m as u16) << 5) | d as u16;
    let time = (((rem / 3600) as u16) << 11) | ((((rem % 3600) / 60) as u16) << 5) | ((rem % 60 / 2) as u16);
    (time, date)
}

impl<W: Write> ZipOut<W> {
    pub fn new(w: W) -> Self {
        Self { w, off: 0, ents: Vec::new() }
    }

    fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.w.write_all(b)?;
        self.off += b.len() as u64;
        Ok(())
    }

    pub fn entries(&self) -> usize {
        self.ents.len()
    }

    /// Start an entry. `size` is the expected size (used only to decide on Zip64). A name
    /// ending in '/' makes a directory entry.
    pub fn begin(&mut self, name: &str, mtime: Option<SystemTime>, size: u64) -> io::Result<Open> {
        let (time, date) = dos_datetime(mtime);
        let z64 = size >= SAT32;
        let dir = name.ends_with('/');
        let off = self.off;
        let nb = name.as_bytes();
        let mut h = Vec::with_capacity(30 + nb.len() + 20);
        h.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        h.extend_from_slice(&(if z64 { 45u16 } else { 20u16 }).to_le_bytes());
        h.extend_from_slice(&0x0808u16.to_le_bytes()); // data descriptor + UTF-8 names
        h.extend_from_slice(&0u16.to_le_bytes()); // stored
        h.extend_from_slice(&time.to_le_bytes());
        h.extend_from_slice(&date.to_le_bytes());
        h.extend_from_slice(&0u32.to_le_bytes()); // crc, in the descriptor
        let sz32: u32 = if z64 { 0xFFFF_FFFF } else { 0 };
        h.extend_from_slice(&sz32.to_le_bytes());
        h.extend_from_slice(&sz32.to_le_bytes());
        h.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        h.extend_from_slice(&(if z64 { 20u16 } else { 0u16 }).to_le_bytes());
        h.extend_from_slice(nb);
        if z64 {
            h.extend_from_slice(&1u16.to_le_bytes());
            h.extend_from_slice(&16u16.to_le_bytes());
            h.extend_from_slice(&0u64.to_le_bytes());
            h.extend_from_slice(&0u64.to_le_bytes());
        }
        self.put(&h)?;
        Ok(Open { name: nb.to_vec(), off, crc: crc32fast::Hasher::new(), len: 0, time, date, z64, dir })
    }

    pub fn write(&mut self, o: &mut Open, data: &[u8]) -> io::Result<()> {
        o.crc.update(data);
        o.len += data.len() as u64;
        self.put(data)
    }

    pub fn end(&mut self, o: Open) -> io::Result<()> {
        let crc = o.crc.finalize();
        let z64 = o.z64 || o.len >= SAT32;
        let mut d = Vec::with_capacity(24);
        d.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
        d.extend_from_slice(&crc.to_le_bytes());
        if o.z64 {
            d.extend_from_slice(&o.len.to_le_bytes());
            d.extend_from_slice(&o.len.to_le_bytes());
        } else {
            d.extend_from_slice(&(o.len as u32).to_le_bytes());
            d.extend_from_slice(&(o.len as u32).to_le_bytes());
        }
        self.put(&d)?;
        self.ents.push(CEnt { name: o.name, crc, size: o.len, off: o.off, time: o.time, date: o.date, z64, dir: o.dir });
        Ok(())
    }

    /// Write the central directory and return the underlying writer.
    pub fn finish(mut self) -> io::Result<W> {
        let cd_start = self.off;
        let ents = std::mem::take(&mut self.ents);
        for e in &ents {
            let big_size = e.z64 || e.size >= SAT32;
            let big_off = e.off >= SAT32;
            let mut extra: Vec<u8> = Vec::new();
            if big_size || big_off {
                let mut body: Vec<u8> = Vec::new();
                if big_size {
                    body.extend_from_slice(&e.size.to_le_bytes());
                    body.extend_from_slice(&e.size.to_le_bytes());
                }
                if big_off {
                    body.extend_from_slice(&e.off.to_le_bytes());
                }
                extra.extend_from_slice(&1u16.to_le_bytes());
                extra.extend_from_slice(&(body.len() as u16).to_le_bytes());
                extra.extend_from_slice(&body);
            }
            let need: u16 = if big_size || big_off { 45 } else { 20 };
            let mut c = Vec::with_capacity(46 + e.name.len() + extra.len());
            c.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            c.extend_from_slice(&((45u16)).to_le_bytes()); // made by: DOS, 4.5
            c.extend_from_slice(&need.to_le_bytes());
            c.extend_from_slice(&0x0808u16.to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes());
            c.extend_from_slice(&e.time.to_le_bytes());
            c.extend_from_slice(&e.date.to_le_bytes());
            c.extend_from_slice(&e.crc.to_le_bytes());
            let s32 = if big_size { 0xFFFF_FFFFu32 } else { e.size as u32 };
            c.extend_from_slice(&s32.to_le_bytes());
            c.extend_from_slice(&s32.to_le_bytes());
            c.extend_from_slice(&(e.name.len() as u16).to_le_bytes());
            c.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            c.extend_from_slice(&0u16.to_le_bytes()); // comment
            c.extend_from_slice(&0u16.to_le_bytes()); // disk
            c.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
            c.extend_from_slice(&(if e.dir { 0x10u32 } else { 0x20u32 }).to_le_bytes()); // DOS dir / archive
            let o32 = if big_off { 0xFFFF_FFFFu32 } else { e.off as u32 };
            c.extend_from_slice(&o32.to_le_bytes());
            c.extend_from_slice(&e.name);
            c.extend_from_slice(&extra);
            self.put(&c)?;
        }
        let cd_size = self.off - cd_start;
        let n = ents.len() as u64;
        let need64 = n >= 0xFFFF || cd_start >= SAT32 || cd_size >= SAT32;
        if need64 {
            let z64_off = self.off;
            let mut r = Vec::with_capacity(56 + 20);
            r.extend_from_slice(&0x0606_4b50u32.to_le_bytes());
            r.extend_from_slice(&44u64.to_le_bytes());
            r.extend_from_slice(&45u16.to_le_bytes());
            r.extend_from_slice(&45u16.to_le_bytes());
            r.extend_from_slice(&0u32.to_le_bytes());
            r.extend_from_slice(&0u32.to_le_bytes());
            r.extend_from_slice(&n.to_le_bytes());
            r.extend_from_slice(&n.to_le_bytes());
            r.extend_from_slice(&cd_size.to_le_bytes());
            r.extend_from_slice(&cd_start.to_le_bytes());
            r.extend_from_slice(&0x0706_4b50u32.to_le_bytes());
            r.extend_from_slice(&0u32.to_le_bytes());
            r.extend_from_slice(&z64_off.to_le_bytes());
            r.extend_from_slice(&1u32.to_le_bytes());
            self.put(&r)?;
        }
        let mut e = Vec::with_capacity(22);
        e.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        e.extend_from_slice(&0u16.to_le_bytes());
        e.extend_from_slice(&0u16.to_le_bytes());
        let n16 = if need64 { 0xFFFFu16 } else { n as u16 };
        e.extend_from_slice(&n16.to_le_bytes());
        e.extend_from_slice(&n16.to_le_bytes());
        e.extend_from_slice(&(if need64 { 0xFFFF_FFFFu32 } else { cd_size as u32 }).to_le_bytes());
        e.extend_from_slice(&(if need64 { 0xFFFF_FFFFu32 } else { cd_start as u32 }).to_le_bytes());
        e.extend_from_slice(&0u16.to_le_bytes());
        self.put(&e)?;
        Ok(self.w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dos_time_known_value() {
        // 2024-02-29 12:34:56 UTC = 1709210096
        let t = UNIX_EPOCH + std::time::Duration::from_secs(1_709_210_096);
        let (time, date) = dos_datetime(Some(t));
        assert_eq!(date, ((2024 - 1980) << 9) | (2 << 5) | 29);
        assert_eq!(time, (12 << 11) | (34 << 5) | (56 / 2));
    }

    #[test]
    fn writes_a_valid_archive() {
        let mut z = ZipOut::new(Vec::new());
        let mut o = z.begin("dir/", None, 0).unwrap();
        z.write(&mut o, b"").unwrap();
        z.end(o).unwrap();
        for (name, data) in [("dir/a.txt", b"hello world".to_vec()), ("dir/b.bin", vec![7u8; 100_000]), ("empty", vec![])] {
            let mut o = z.begin(name, None, data.len() as u64).unwrap();
            z.write(&mut o, &data[..data.len() / 2]).unwrap();
            z.write(&mut o, &data[data.len() / 2..]).unwrap();
            z.end(o).unwrap();
        }
        let bytes = z.finish().unwrap();
        // end-of-central-directory record is present and counts 4 entries
        let eocd = bytes.len() - 22;
        assert_eq!(&bytes[eocd..eocd + 4], &0x0605_4b50u32.to_le_bytes());
        assert_eq!(u16::from_le_bytes([bytes[eocd + 10], bytes[eocd + 11]]), 4);
    }
}
