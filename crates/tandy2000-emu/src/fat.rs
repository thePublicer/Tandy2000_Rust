//! Puts files of this computer on MS-DOS floppy disks (FAT12), in the main
//! directory.

/// A file to add.
pub struct File {
    pub name: String,
    pub data: Vec<u8>,
    /// As a directory entry has them.
    pub time: u16,
    pub date: u16,
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    /// These are on the disk already.
    Exists(Vec<String>),
    Other(String),
}

fn no<T>(s: impl Into<String>) -> Result<T, Refused> {
    Err(Refused::Other(s.into()))
}

const ENTRY: usize = 32;
const READ_ONLY_HIDDEN_SYSTEM: u8 = 0x07;
const LABEL: u8 = 0x08;
const FOLDER: u8 = 0x10;

/// An empty disk of this many bytes, laid out as Tandy's FORMAT does it, but
/// without its program for booting.
pub fn format(size: usize) -> Option<Vec<u8>> {
    let per_cluster = match size {
        737_280 => 4,
        368_640 => 2,
        _ => return None,
    };
    let mut d = vec![0; size];
    d[..11].copy_from_slice(b"\xEB\x20\x90TANDY2.1");
    let mut at = 11;
    let mut put = |b: &[u8]| {
        d[at..at + b.len()].copy_from_slice(b);
        at += b.len();
    };
    put(&512u16.to_le_bytes());
    put(&[per_cluster, 1, 0, 2, 112, 0]);
    put(&((size / 512) as u16).to_le_bytes());
    put(&[0xFD, 2, 0, 9, 0, 2, 0]);
    for fat in [512, 512 * 3] {
        d[fat..fat + 3].copy_from_slice(&[0xFD, 0xFF, 0xFF]);
    }
    Some(d)
}

/// Where things are on a disk, in bytes.
struct Layout {
    cluster: usize,
    fat: usize,
    fat_size: usize,
    fats: usize,
    root: usize,
    entries: usize,
    files: usize,
    /// Clusters are 2 up to this, exclusive.
    end: usize,
}

impl Layout {
    fn of(d: &[u8]) -> Option<Layout> {
        let word = |i: usize| Some(u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]) as usize);
        let (per_cluster, fats) = (*d.get(13)? as usize, *d.get(16)? as usize);
        let (reserved, entries, total, fat_size) = (word(14)?, word(17)?, word(19)?, word(22)?);
        let files = reserved + fats * fat_size + (entries * ENTRY).div_ceil(512);
        if word(11)? != 512
            || !per_cluster.is_power_of_two()
            || !(1..=2).contains(&fats)
            || reserved == 0
            || entries == 0
            || fat_size == 0
            || total <= files
            || total * 512 > d.len()
        {
            return None;
        }
        let clusters = (total - files) / per_cluster;
        // More would be FAT16, or not fit in the table.
        if clusters >= 4085 || (clusters + 2) * 3 > fat_size * 512 * 2 {
            return None;
        }
        Some(Layout {
            cluster: per_cluster * 512,
            fat: reserved * 512,
            fat_size: fat_size * 512,
            fats,
            root: (reserved + fats * fat_size) * 512,
            entries,
            files: files * 512,
            end: clusters + 2,
        })
    }

    fn next(&self, d: &[u8], n: usize) -> usize {
        let i = self.fat + n * 3 / 2;
        let w = u16::from_le_bytes([d[i], d[i + 1]]) as usize;
        w >> (n % 2 * 4) & 0xFFF
    }

    fn set_next(&self, d: &mut [u8], n: usize, to: usize) {
        for f in 0..self.fats {
            let i = self.fat + f * self.fat_size + n * 3 / 2;
            let (shift, w) = (n % 2 * 4, u16::from_le_bytes([d[i], d[i + 1]]) as usize);
            let w = w & !(0xFFF << shift) | to << shift;
            d[i..i + 2].copy_from_slice(&(w as u16).to_le_bytes());
        }
    }

    fn entry(&self, i: usize) -> usize {
        self.root + i * ENTRY
    }

    /// The entries in use, up to the end of the directory.
    fn used<'a>(&'a self, d: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
        (0..self.entries)
            .map(|i| self.entry(i))
            .take_while(|&e| d[e] != 0)
            .filter(|&e| d[e] != 0xE5)
    }

    fn find(&self, d: &[u8], name: &[u8; 11]) -> Option<usize> {
        self.used(d)
            .find(|&e| d[e..e + 11] == *name && d[e + 11] & LABEL == 0)
    }

    fn delete(&self, d: &mut [u8], entry: usize) {
        let mut n = u16::from_le_bytes([d[entry + 26], d[entry + 27]]) as usize;
        d[entry] = 0xE5;
        // Freed clusters read 0, so a damaged chain that loops ends as well.
        while (2..self.end).contains(&n) {
            let next = self.next(d, n);
            self.set_next(d, n, 0);
            n = next;
        }
    }

    fn free(&self, d: &[u8]) -> Vec<usize> {
        (2..self.end).filter(|&n| self.next(d, n) == 0).collect()
    }
}

/// The name DOS can use, and whether it is the same but for capitals.
fn dos_name(name: &str) -> ([u8; 11], bool) {
    let clean = |s: &str, len: usize| -> Vec<u8> {
        s.chars()
            // Macs write accents as characters of their own.
            .filter(|c| *c != ' ' && !('\u{300}'..='\u{36F}').contains(c))
            .map(|c| match c.to_ascii_uppercase() {
                c if c.is_ascii_alphanumeric() || "!#$%&'()-@^_`{}~".contains(c) => c as u8,
                _ => b'_',
            })
            .take(len)
            .collect()
    };
    let (stem, ext) = match name.trim_start_matches('.').rsplit_once('.') {
        Some(p) => p,
        None => (name.trim_start_matches('.'), ""),
    };
    let (mut stem, ext) = (clean(stem, 8), clean(ext, 3));
    if stem.is_empty() {
        stem = b"FILE".to_vec();
    }
    let device = matches!(
        &stem[..],
        b"CON"
            | b"PRN"
            | b"AUX"
            | b"NUL"
            | b"CLOCK$"
            | [b'C', b'O', b'M', b'1'..=b'9']
            | [b'L', b'P', b'T', b'1'..=b'9']
    );
    if device {
        stem.insert(0, b'_');
    }
    let mut n = [b' '; 11];
    n[..stem.len()].copy_from_slice(&stem);
    n[8..8 + ext.len()].copy_from_slice(&ext);
    (n, shown(&n).eq_ignore_ascii_case(name))
}

/// The same name with a number at the end of its first part.
fn numbered(name: &[u8; 11], i: usize) -> [u8; 11] {
    let tail = format!("~{i}");
    let len = name[..8].iter().position(|&c| c == b' ').unwrap_or(8);
    let at = len.min(8 - tail.len());
    let mut n = *name;
    n[at..at + tail.len()].copy_from_slice(tail.as_bytes());
    n
}

fn shown(n: &[u8; 11]) -> String {
    let part = |b: &[u8]| String::from_utf8_lossy(b).trim_end().to_string();
    match (part(&n[..8]), part(&n[8..])) {
        (a, b) if b.is_empty() => a,
        (a, b) => format!("{a}.{b}"),
    }
}

/// Add files to a disk, all or none. Gives the names they got. A file whose
/// name had to be changed never takes the place of another.
pub fn add(disk: &mut Vec<u8>, files: &[File], replace: bool) -> Result<Vec<String>, Refused> {
    let Some(l) = Layout::of(disk) else {
        return no("The disk in the drive is not an MS-DOS disk.");
    };
    let mut d = disk.clone();
    let mut names: Vec<[u8; 11]> = Vec::new();
    let mut exists = Vec::new();
    for f in files {
        let (plain, same) = dos_name(&f.name);
        let mut name = plain;
        let mut i = 0;
        while names.contains(&name) || !(same && i == 0) && l.find(&d, &name).is_some() {
            i += 1;
            name = numbered(&plain, i);
        }
        if let Some(e) = l.find(&d, &name) {
            let kind = d[e + 11];
            if kind & (FOLDER | READ_ONLY_HIDDEN_SYSTEM) != 0 {
                return no(format!(
                    "{} is on the disk already, and is a folder or a protected file.",
                    shown(&name)
                ));
            }
            exists.push(e);
        }
        names.push(name);
    }
    if !exists.is_empty() && !replace {
        let name = |&e: &usize| shown(d[e..e + 11].try_into().unwrap());
        return Err(Refused::Exists(exists.iter().map(name).collect()));
    }
    for e in exists {
        l.delete(&mut d, e);
    }

    let mut free = l.free(&d).into_iter();
    let need: usize = files.iter().map(|f| f.data.len().div_ceil(l.cluster)).sum();
    if need > free.len() {
        return no(format!(
            "There is not enough room: the files need {} KB and the disk has {} KB.",
            (need * l.cluster).div_ceil(1024),
            free.len() * l.cluster / 1024
        ));
    }
    for (f, name) in files.iter().zip(&names) {
        let Some(i) = (0..l.entries).find(|&i| matches!(d[l.entry(i)], 0 | 0xE5)) else {
            return no("The disk's main directory is full.");
        };
        let e = l.entry(i);
        if d[e] == 0 && i + 1 < l.entries {
            // Still the end of the directory.
            d[e + ENTRY] = 0;
        }
        let mut last = 0;
        let mut first = 0;
        for part in f.data.chunks(l.cluster) {
            let n = free.next().unwrap();
            l.set_next(&mut d, n, 0xFFF);
            if last == 0 {
                first = n;
            } else {
                l.set_next(&mut d, last, n);
            }
            last = n;
            let at = l.files + (n - 2) * l.cluster;
            d[at..at + l.cluster].fill(0);
            d[at..at + part.len()].copy_from_slice(part);
        }
        d[e..e + ENTRY].fill(0);
        d[e..e + 11].copy_from_slice(name);
        d[e + 11] = 0x20; // Not backed up
        d[e + 22..e + 24].copy_from_slice(&f.time.to_le_bytes());
        d[e + 24..e + 26].copy_from_slice(&f.date.to_le_bytes());
        d[e + 26..e + 28].copy_from_slice(&(first as u16).to_le_bytes());
        d[e + 28..]
            .iter_mut()
            .zip((f.data.len() as u32).to_le_bytes())
            .for_each(|(a, b)| *a = b);
    }
    *disk = d;
    Ok(names.iter().map(shown).collect())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn file(name: &str, len: usize, seed: u8) -> File {
        File {
            name: name.into(),
            data: (0..len).map(|i| (i / 7) as u8 ^ i as u8 ^ seed).collect(),
            time: 0,
            date: 0x21,
        }
    }

    pub fn get(d: &[u8], name: &str) -> Option<Vec<u8>> {
        let l = Layout::of(d).unwrap();
        let e = l.find(d, &dos_name(name).0)?;
        let mut n = u16::from_le_bytes([d[e + 26], d[e + 27]]) as usize;
        let len = u32::from_le_bytes(d[e + 28..e + 32].try_into().unwrap()) as usize;
        let mut out = Vec::new();
        while (2..l.end).contains(&n) {
            out.extend(&d[l.files + (n - 2) * l.cluster..][..l.cluster]);
            n = l.next(d, n);
        }
        assert_eq!(out.len(), len.next_multiple_of(l.cluster));
        out.truncate(len);
        Some(out)
    }

    fn free(d: &[u8]) -> usize {
        Layout::of(d).unwrap().free(d).len()
    }

    #[test]
    fn files_come_back_the_same() {
        for size in [737_280, 368_640] {
            let mut d = format(size).unwrap();
            let files = [
                file("a.txt", 5000, 1),
                file("EMPTY", 0, 0),
                file("b.bin", 2048, 2),
            ];
            add(&mut d, &files, false).unwrap();
            add(&mut d, &[file("c.com", 100_001, 3)], false).unwrap();
            assert_eq!(get(&d, "A.TXT").unwrap(), files[0].data);
            assert_eq!(get(&d, "EMPTY").unwrap(), []);
            assert_eq!(get(&d, "B.BIN").unwrap(), files[2].data);
            assert_eq!(get(&d, "C.COM").unwrap(), file("", 100_001, 3).data);
            let l = Layout::of(&d).unwrap();
            let (a, b) = d[l.fat..l.root].split_at(l.fat_size);
            assert_eq!(a, b);
        }
    }

    #[test]
    fn replacing_is_asked_and_frees_the_old_file() {
        let mut d = format(737_280).unwrap();
        add(&mut d, &[file("a.txt", 50_000, 1)], false).unwrap();
        let before = d.clone();
        let new = [file("A.txt", 10, 2)];
        let r = add(&mut d, &new, false);
        assert_eq!(r, Err(Refused::Exists(vec!["A.TXT".into()])));
        assert_eq!(d, before);
        add(&mut d, &new, true).unwrap();
        assert_eq!(get(&d, "A.TXT").unwrap(), new[0].data);
        assert_eq!(free(&d), free(&format(737_280).unwrap()) - 1);
        // Not DOS's own files.
        let e = Layout::of(&d).unwrap().root;
        d[e + 11] = 0x01;
        assert!(matches!(add(&mut d, &new, true), Err(Refused::Other(_))));
    }

    #[test]
    fn names_fit_dos() {
        for (name, dos, same) in [
            ("readme.txt", "README.TXT", true),
            ("My long report.text", "MYLONGRE.TEX", false),
            ("archive.tar.gz", "ARCHIVE_.GZ", false),
            ("cafe\u{301}.txt", "CAFE.TXT", false),
            (".profile", "PROFILE", false),
            ("con.txt", "_CON.TXT", false),
            ("日本", "__", false),
            ("...", "FILE", false),
        ] {
            let (n, s) = dos_name(name);
            assert_eq!((shown(&n).as_str(), s), (dos, same), "{name}");
        }
    }

    #[test]
    fn shortened_names_never_replace() {
        let mut d = format(737_280).unwrap();
        let files = [file("report 2025.txt", 1, 1), file("report 2026.txt", 1, 2)];
        let n = add(&mut d, &files, true).unwrap();
        assert_eq!(n, ["REPORT20.TXT", "REPORT~1.TXT"]);
        let n = add(&mut d, &files[..1], true).unwrap();
        assert_eq!(n, ["REPORT~2.TXT"]);
    }

    #[test]
    fn a_full_disk_stays_as_it_was() {
        let mut d = format(737_280).unwrap();
        let room = free(&d) * 2048;
        let before = d.clone();
        let two = [file("a", 1, 0), file("b", room, 0)];
        assert!(matches!(add(&mut d, &two, false), Err(Refused::Other(_))));
        let many: Vec<_> = (0..113).map(|i| file(&format!("{i}"), 0, 0)).collect();
        assert!(matches!(add(&mut d, &many, false), Err(Refused::Other(_))));
        assert_eq!(d, before);
        add(&mut d, &many[..112], false).unwrap();
        d = before;
        add(&mut d, &two[1..], false).unwrap();
        assert_eq!(
            (free(&d), get(&d, "B").unwrap()),
            (0, file("", room, 0).data)
        );
    }

    #[test]
    fn other_disks_are_refused() {
        for mut d in [vec![0; 737_280], vec![0xFF; 737_280], vec![0; 10]] {
            assert!(add(&mut d, &[file("a", 1, 0)], false).is_err());
        }
    }
}
