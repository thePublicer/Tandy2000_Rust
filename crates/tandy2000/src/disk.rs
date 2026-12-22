//! Floppy disk images: raw sectors, or ImageDisk (.IMD) decoded to them.
//! Geometries and the Flight Simulator layout are those of
//! `rtl/i8272_fdc.sv` and `sim/sim_main.cpp`.

#[derive(Clone)]
pub struct Disk {
    pub data: Vec<u8>,
    pub cyls: u8,
    pub heads: u8,
    pub spt: u8,
    /// MS Flight Simulator: 8 x 512 bytes on the first track, then 5 x 1024
    /// (sectors 101-105) on the others.
    pub fs2k: bool,
    pub write_protect: bool,
    pub dirty: bool,
    /// Decoded from an .IMD file, which is never written back.
    pub imd: bool,
}

struct Sector {
    /// Cylinder the drive was on, and the one in the sector's ID.
    phys: u8,
    cyl: u8,
    head: u8,
    id: u8,
    kind: u8,
    data: Vec<u8>,
}

impl Disk {
    pub fn from_raw(data: Vec<u8>) -> Disk {
        let (cyls, heads, spt) = match data.len() {
            163_840 => (40, 1, 8),
            184_320 => (40, 1, 9),
            204_800 => (40, 1, 10),
            327_680 => (40, 2, 8),
            409_600 => (40, 2, 5),
            737_280 => (80, 2, 9),
            1_228_800 => (80, 2, 15),
            1_474_560 => (80, 2, 18),
            n if n < 262_144 => (42, 1, 9),
            _ => (40, 2, 9),
        };
        Disk {
            fs2k: data.len() == 409_600,
            data,
            cyls,
            heads,
            spt,
            write_protect: false,
            dirty: false,
            imd: false,
        }
    }

    pub fn from_imd(f: &[u8]) -> Option<Disk> {
        if !f.starts_with(b"IMD ") {
            return None;
        }
        let secs = Self::imd_sectors(&f[f.iter().position(|&b| b == 0x1A)? + 1..]);
        if secs.is_empty() {
            return None;
        }
        let raw = if secs
            .iter()
            .any(|s| s.data.len() == 1024 && (101..=105).contains(&s.id))
        {
            Self::fs2k_layout(&secs)
        } else {
            let cyls = if secs.iter().any(|s| s.phys >= 44) {
                80
            } else {
                40
            };
            let heads = 1 + secs.iter().any(|s| s.head > 0) as usize;
            let mut per_track = std::collections::HashMap::new();
            for s in &secs {
                *per_track.entry((s.phys, s.head)).or_insert(0usize) += 1;
            }
            let spt = per_track.values().copied().max().unwrap_or(9);
            let mut raw = vec![0xF6; cyls * heads * spt * 512];
            for s in &secs {
                let (c, h, r) = (s.phys as usize, s.head as usize, s.id as usize);
                if r == 0 || r > spt || c >= cyls || h >= heads {
                    continue;
                }
                let at = ((c * heads + h) * spt + r - 1) * 512;
                let n = s.data.len().min(512);
                raw[at..at + n].copy_from_slice(&s.data[..n]);
            }
            raw
        };
        Some(Disk {
            imd: true,
            ..Disk::from_raw(raw)
        })
    }

    fn imd_sectors(mut f: &[u8]) -> Vec<Sector> {
        fn take<'a>(f: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
            let (a, b) = (f.get(..n)?, f.get(n..)?);
            *f = b;
            Some(a)
        }
        let mut secs = Vec::new();
        let mut track = || -> Option<()> {
            let h = take(&mut f, 5)?;
            let (phys, hb, n) = (h[1], h[2], h[3] as usize);
            let size = if h[4] <= 6 { 128usize << h[4] } else { 512 };
            let ids = take(&mut f, n)?;
            let cyls = (hb & 0x80 != 0).then(|| take(&mut f, n));
            let heads = (hb & 0x40 != 0).then(|| take(&mut f, n));
            for i in 0..n {
                let kind = take(&mut f, 1)?[0];
                let data = match kind {
                    0 => vec![0; size],
                    1 | 3 | 5 | 7 => take(&mut f, size)?.to_vec(),
                    2 | 4 | 6 | 8 => vec![take(&mut f, 1)?[0]; size],
                    _ => return None,
                };
                secs.push(Sector {
                    phys,
                    cyl: cyls.flatten().map_or(phys, |m| m[i]),
                    head: heads.flatten().map_or(hb & 0x3F, |m| m[i]),
                    id: ids[i],
                    kind,
                    data,
                });
            }
            Some(())
        };
        while track().is_some() {}
        secs
    }

    /// Dumps of the Flight Simulator disk hold its double-stepped tracks
    /// twice: prefer clean sectors read on the centre of the track.
    fn fs2k_layout(secs: &[Sector]) -> Vec<u8> {
        let mut raw = vec![0xF6; 409_600];
        let mut best = [0u8; 800];
        for s in secs.iter().filter(|s| s.kind != 0) {
            let clean = s.kind <= 2;
            let centred = s.phys as u16 == s.cyl as u16 * 2 || s.phys == s.cyl;
            let prio = 1 + clean as u8 + (clean && centred) as u8;
            let lba = match (s.cyl, s.head, s.id, s.data.len()) {
                (0, 0, r @ 1..=8, 512) => r as usize - 1,
                (c @ 0..=39, h @ 0..=1, r @ 101..=105, 1024) => {
                    (c as usize * 2 + h as usize) * 10 + (r as usize - 101) * 2
                }
                _ => continue,
            };
            if prio > best[lba] {
                best[lba] = prio;
                raw[lba * 512..][..s.data.len()].copy_from_slice(&s.data);
            }
        }
        raw
    }

    pub fn from_bytes(d: Vec<u8>) -> Disk {
        Disk::from_imd(&d).unwrap_or_else(|| Disk::from_raw(d))
    }

    /// Does this sector exist?
    pub fn has(&self, c: u8, h: u8, r: u8) -> bool {
        if c >= self.cyls || h >= self.heads {
            return false;
        }
        match (self.fs2k, c, h) {
            (false, ..) => (1..=self.spt).contains(&r),
            (true, 0, 0) => (1..=8).contains(&r),
            (true, ..) => (101..=105).contains(&r),
        }
    }

    /// Byte offset of a sector that [`Disk::has`].
    pub fn offset(&self, c: u8, h: u8, r: u8) -> usize {
        let track = c as usize * self.heads as usize + h as usize;
        512 * match (self.fs2k, track) {
            (false, t) => t * self.spt as usize + r as usize - 1,
            (true, 0) => r as usize - 1,
            (true, t) => t * 10 + (r as usize - 101) * 2,
        }
    }
}
