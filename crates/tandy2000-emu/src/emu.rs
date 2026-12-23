//! The machine on its own thread, so that menus, file dialogs and a hidden
//! window never hold up the emulation or its sound. The window sends it
//! closures to run between two frames and reads its [`Status`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tandy2000::disk::Disk;
use tandy2000::hdc::HardDisk;
use tandy2000::kbd::Key;
use tandy2000::time::HZ;
use tandy2000::{Config, Machine};

use crate::fat::{self, Refused};
use crate::{keys, Args};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Floppy(usize),
    Hard(usize),
}

impl Slot {
    pub const ALL: [Slot; 4] = [
        Slot::Floppy(0),
        Slot::Floppy(1),
        Slot::Hard(0),
        Slot::Hard(1),
    ];

    pub fn name(self) -> &'static str {
        match self {
            Slot::Floppy(0) => "Drive A",
            Slot::Floppy(_) => "Drive B",
            Slot::Hard(0) => "Hard disk 1",
            Slot::Hard(_) => "Hard disk 2",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Slot::Floppy(d) => d,
            Slot::Hard(d) => d + 2,
        }
    }
}

/// What the window shows about a disk.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskInfo {
    pub name: String,
    pub protected: bool,
    /// Changed, and the changes will not reach a file by themselves.
    pub unsaved: bool,
}

#[derive(Clone, Default)]
pub struct Status {
    pub running: bool,
    pub paused: bool,
    pub disks: [Option<DiskInfo>; 4],
    pub lights: [bool; 4],
    pub caps: bool,
    pub num: bool,
    /// Emulated time over real time.
    pub speed: f32,
    pub printed: usize,
    pub typing: bool,
    pub errors: Vec<String>,
    /// The sound output stopped taking samples.
    #[cfg_attr(not(feature = "audio"), allow(dead_code))]
    pub sound_lost: bool,
}

#[derive(Default)]
pub struct Picture {
    pub fb: Vec<u32>,
    pub width: usize,
    pub height: usize,
    /// Counts the pictures.
    pub n: u64,
}

pub struct Emu {
    pub m: Option<Machine>,
    pub cfg: Config,
    files: [Option<PathBuf>; 4],
    pub write: bool,
    pub printer: Option<PathBuf>,
    pub loopback: bool,
    pub fast: bool,
    pub paused: bool,
    pub typing: VecDeque<keys::Event>,
    pub frame: u64,
    #[cfg(feature = "audio")]
    sink: Option<crate::sound::SoundSink>,
    sound_lost: bool,
    errors: Vec<String>,
    log: [bool; 3],
    stop: bool,
}

type Job = Box<dyn FnOnce(&mut Emu) + Send>;

impl Emu {
    fn new(a: &Args) -> Emu {
        Emu {
            m: None,
            cfg: a.cfg,
            files: Default::default(),
            write: a.write,
            printer: a.printer.clone(),
            loopback: a.loopback,
            fast: !a.real_floppy,
            paused: false,
            typing: a.keys.iter().copied().collect(),
            frame: 0,
            #[cfg(feature = "audio")]
            sink: None,
            sound_lost: false,
            errors: Vec::new(),
            log: [a.log_io, a.log_fdc, a.log_speed],
            stop: false,
        }
    }

    /// Start (again) with this hardware. Disks stay in their drives.
    pub fn start(&mut self, cfg: Config, rom: &[u8]) -> Result<(), String> {
        let mut m = Machine::new(cfg, rom).map_err(|e| e.to_string())?;
        if let Some(old) = &mut self.m {
            for d in 0..2 {
                m.board.fdc.mount(d, old.board.fdc.disks[d].take());
                m.board.hdc.disks[d] = old.board.hdc.disks[d].take();
            }
            m.board.printer.out = std::mem::take(&mut old.board.printer.out);
        }
        let b = &mut m.board;
        b.fdc.fast = self.fast;
        b.fdc.log = self.log[1];
        if self.log[0] {
            b.log_io = Some(Box::new(std::io::BufWriter::new(std::io::stdout())));
        }
        b.serial_loopback = self.loopback;
        m.reset();
        crate::set_clock(&mut m);
        self.cfg = cfg;
        self.m = Some(m);
        #[cfg(feature = "audio")]
        self.set_rate();
        Ok(())
    }

    #[cfg(feature = "audio")]
    pub fn set_sink(&mut self, s: Option<crate::sound::SoundSink>) {
        self.sound_lost = false;
        self.sink = s;
        self.set_rate();
    }

    #[cfg(feature = "audio")]
    fn set_rate(&mut self) {
        if let (Some(m), Some(s)) = (&mut self.m, &self.sink) {
            m.set_audio_rate(s.rate);
        }
    }

    /// Get a disk ready to leave its drive. Fails if changes would be lost,
    /// unless they are to be discarded.
    fn release(&mut self, s: Slot, discard: bool) -> Result<(), String> {
        if !discard {
            self.flush();
            if self.info(s).is_some_and(|d| d.unsaved) {
                return Err(format!("The disk in {} has unsaved changes.", s.name()));
            }
        }
        Ok(())
    }

    /// Put a disk in a drive; `path` is where its changes go.
    pub fn insert(
        &mut self,
        s: Slot,
        data: Vec<u8>,
        path: Option<PathBuf>,
        discard: bool,
    ) -> Result<(), String> {
        self.release(s, discard)?;
        let m = self.m.as_mut().ok_or("The machine is not running.")?;
        match s {
            Slot::Floppy(d) => m.board.fdc.mount(d, Some(Disk::from_bytes(data))),
            Slot::Hard(d) => m.board.hdc.disks[d] = Some(HardDisk::new(data)),
        }
        self.files[s.index()] = path;
        Ok(())
    }

    pub fn eject(&mut self, s: Slot, discard: bool) -> Result<(), String> {
        self.release(s, discard)?;
        let m = self.m.as_mut().ok_or("The machine is not running.")?;
        match s {
            Slot::Floppy(d) => m.board.fdc.mount(d, None),
            Slot::Hard(d) => m.board.hdc.disks[d] = None,
        }
        self.files[s.index()] = None;
        Ok(())
    }

    /// Copy files onto the floppy disk in a drive, or onto a new one if it is
    /// empty. Gives the names they got.
    pub fn add_files(
        &mut self,
        drive: usize,
        files: &[fat::File],
        replace: bool,
    ) -> Result<Vec<String>, Refused> {
        let no = |s: &str| Err(Refused::Other(s.into()));
        let Some(m) = &mut self.m else {
            return no("The machine is not running.");
        };
        let fdc = &mut m.board.fdc;
        let mut disk = match &fdc.disks[drive] {
            Some(_) if fdc.light(drive) => {
                return no("The drive is busy. Try again when its light is off.");
            }
            Some(d) if d.write_protect => return no("The disk is write protected."),
            Some(d) => d.clone(),
            None => Disk::from_raw(vec![0; 737_280]),
        };
        if disk.data.iter().all(|&b| b == 0) {
            // Blank: DOS would want it formatted first.
            if let Some(d) = fat::format(disk.data.len()) {
                disk.data = d;
            }
        }
        let names = fat::add(&mut disk.data, files, replace)?;
        disk.dirty = true;
        // As if it had been taken out for this, so that DOS reads it again.
        fdc.mount(drive, Some(disk));
        Ok(names)
    }

    pub fn protect(&mut self, s: Slot, on: bool) {
        let Some(m) = &mut self.m else { return };
        match s {
            Slot::Floppy(d) => {
                if let Some(d) = &mut m.board.fdc.disks[d] {
                    d.write_protect = on;
                }
            }
            Slot::Hard(d) => {
                if let Some(d) = &mut m.board.hdc.disks[d] {
                    d.read_only = on;
                }
            }
        }
    }

    /// Sectors, changed, and whether the file is of a kind we can write.
    fn image(&mut self, s: Slot) -> Option<(&[u8], &mut bool, bool)> {
        let b = &mut self.m.as_mut()?.board;
        match s {
            Slot::Floppy(d) => {
                let d = b.fdc.disks[d].as_mut()?;
                Some((&d.data, &mut d.dirty, !d.imd))
            }
            Slot::Hard(d) => {
                let d = b.hdc.disks[d].as_mut()?;
                Some((&d.data, &mut d.dirty, true))
            }
        }
    }

    /// Save a disk as a raw image. From now on it belongs to that file.
    pub fn save_as(&mut self, s: Slot, p: &Path) -> Result<(), String> {
        let (data, dirty, _) = self.image(s).ok_or("There is no disk in the drive.")?;
        put(p, data)?;
        *dirty = false;
        if let (Slot::Floppy(d), Some(m)) = (s, &mut self.m) {
            if let Some(d) = &mut m.board.fdc.disks[d] {
                d.imd = false;
            }
        }
        self.files[s.index()] = Some(p.to_path_buf());
        Ok(())
    }

    /// Write changed disks and printed text to their files. If that fails,
    /// saving is switched off, which makes the window ask before the
    /// changes are lost.
    pub fn flush(&mut self) {
        if let (Some(p), Some(m)) = (&self.printer, &self.m) {
            if !m.board.printer.out.is_empty() {
                if let Err(e) = put(p, &m.board.printer.out) {
                    self.errors
                        .push(format!("Printed text was not saved.\n{e}"));
                    self.printer = None;
                }
            }
        }
        for s in Slot::ALL {
            if !self.write {
                return;
            }
            let Some(p) = self.files[s.index()].clone() else {
                continue;
            };
            let Some((data, dirty, raw)) = self.image(s) else {
                continue;
            };
            if *dirty && raw {
                match put(&p, data) {
                    Ok(()) => *dirty = false,
                    Err(e) => {
                        self.write = false;
                        self.errors.push(format!(
                            "{} could not be saved, so saving changes is now off.\n{e}",
                            s.name()
                        ));
                    }
                }
            }
        }
    }

    fn info(&mut self, s: Slot) -> Option<DiskInfo> {
        let write = self.write && self.files[s.index()].is_some();
        let (_, dirty, raw) = self.image(s)?;
        let unsaved = *dirty && !(write && raw);
        let b = &self.m.as_ref()?.board;
        Some(DiskInfo {
            name: match &self.files[s.index()] {
                Some(p) => p
                    .file_name()
                    .unwrap_or(p.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
                None => "new disk".into(),
            },
            protected: match s {
                Slot::Floppy(d) => b.fdc.disks[d].as_ref().is_some_and(|d| d.write_protect),
                Slot::Hard(d) => b.hdc.disks[d].as_ref().is_some_and(|d| d.read_only),
            },
            unsaved,
        })
    }

    pub fn status(&mut self) -> Status {
        let mut st = Status {
            running: self.m.is_some(),
            paused: self.paused,
            disks: Slot::ALL.map(|s| self.info(s)),
            typing: !self.typing.is_empty(),
            errors: std::mem::take(&mut self.errors),
            sound_lost: self.sound_lost,
            ..Status::default()
        };
        if let Some(m) = &self.m {
            let b = &m.board;
            let hd = b.hdc.activity().map(|a| a.0);
            st.lights = [b.fdc.light(0), b.fdc.light(1), hd == Some(0), hd == Some(1)];
            (st.caps, st.num) = (b.kbd.caps, b.kbd.num);
            st.printed = b.printer.out.len();
        }
        st
    }

    pub fn key(&mut self, k: Key, press: bool) {
        if let Some(m) = &mut self.m {
            m.key(k, press);
        }
    }

    /// Press and release keys together, the first one longest.
    pub fn chord(&mut self, keys: &[Key]) {
        let at = self.frame;
        let n = keys.len() as u64;
        let mut e: Vec<_> = (0..)
            .zip(keys)
            .flat_map(|(i, &key)| {
                [(at + 2 * i, true), (at + 4 * n + 4 - 2 * i, false)]
                    .map(|(frame, press)| keys::Event { frame, key, press })
            })
            .collect();
        e.sort_by_key(|e| e.frame);
        self.typing.extend(e);
    }

    /// Stop typing, and let go of keys it holds.
    pub fn stop_typing(&mut self) {
        for e in std::mem::take(&mut self.typing) {
            if !e.press {
                self.key(e.key, false);
            }
        }
    }

    fn run_frame(&mut self) {
        while let Some(e) = self.typing.front().copied() {
            if e.frame > self.frame {
                break;
            }
            self.typing.pop_front();
            self.key(e.key, e.press);
        }
        if let Some(m) = &mut self.m {
            m.run_frame();
        }
        self.frame += 1;
    }
}

fn put(p: &Path, d: &[u8]) -> Result<(), String> {
    std::fs::write(p, d).map_err(|e| format!("{}: {e}", p.display()))
}

/// The window's side.
pub struct Handle {
    tx: Sender<Job>,
    thread: Option<JoinHandle<()>>,
    pub status: Arc<Mutex<Status>>,
    pub picture: Arc<Mutex<Picture>>,
}

impl Handle {
    /// `repaint` is called after every frame.
    pub fn new(a: &Args, repaint: impl Fn() + Send + 'static) -> Handle {
        let (tx, rx) = channel();
        let status = Arc::<Mutex<Status>>::default();
        let picture = Arc::<Mutex<Picture>>::default();
        let mut e = Emu::new(a);
        let (st, pic) = (status.clone(), picture.clone());
        let thread = std::thread::Builder::new()
            .name("emulation".into())
            .spawn(move || work(&mut e, &rx, &st, &pic, &repaint))
            .expect("cannot start a thread");
        Handle {
            tx,
            thread: Some(thread),
            status,
            picture,
        }
    }

    pub fn jobs(&self) -> Sender<Job> {
        self.tx.clone()
    }

    /// Run `f` between two frames.
    pub fn send(&self, f: impl FnOnce(&mut Emu) + Send + 'static) {
        let _ = self.tx.send(Box::new(f));
    }

    /// Run `f` between two frames and wait for its result.
    pub fn ask<R: Send + 'static>(&self, f: impl FnOnce(&mut Emu) -> R + Send + 'static) -> R {
        let (tx, rx) = channel();
        self.send(move |e| {
            let _ = tx.send(f(e));
        });
        rx.recv().expect("the emulation has stopped")
    }

    /// The status now, after everything sent before.
    pub fn fresh_status(&self) -> Status {
        let mut s = self.ask(Emu::status);
        let mut shown = self.status.lock().unwrap();
        s.errors.splice(0..0, std::mem::take(&mut shown.errors));
        s.speed = shown.speed;
        *shown = s.clone();
        s
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.send(|e| {
            e.flush();
            e.stop = true;
        });
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn work(
    e: &mut Emu,
    jobs: &Receiver<Job>,
    status: &Mutex<Status>,
    picture: &Mutex<Picture>,
    repaint: &dyn Fn(),
) {
    urgent();
    let mut next = Instant::now();
    let mut saved = Instant::now();
    let mut measured = (Instant::now(), 0u64);
    let mut speed = 0.0;
    loop {
        for j in jobs.try_iter() {
            j(e);
        }
        if e.stop {
            for err in &e.errors {
                eprintln!("{err}");
            }
            return;
        }
        let idle = e.paused || e.m.is_none();
        let mut ran = 0;
        if idle {
            // Wait for something to do.
            match jobs.recv_timeout(Duration::from_millis(50)) {
                Ok(j) => j(e),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            next = Instant::now();
        } else {
            let before = e.m.as_ref().map_or(0, |m| m.board.now);
            e.run_frame();
            ran = e.m.as_ref().map_or(0, |m| m.board.now) - before;
        }
        measured.1 += ran;
        let t = measured.0.elapsed().as_secs_f64();
        if t >= 1.0 {
            let new = (measured.1 as f64 / HZ as f64 / t) as f32;
            // Steady, unless it really changes: a second is only 60 frames.
            speed = if (new - speed).abs() < 0.1 {
                speed * 0.8 + new * 0.2
            } else {
                new
            };
            measured = (Instant::now(), 0);
            if e.log[2] {
                #[cfg(feature = "audio")]
                let gaps = e.sink.as_ref().map(|s| (s.gaps(), s.queued()));
                #[cfg(not(feature = "audio"))]
                let gaps = ();
                eprintln!("speed {new:.4}, sound gaps and queue {gaps:?}");
            }
        }
        {
            let mut new = e.status();
            new.speed = speed;
            let mut s = status.lock().unwrap();
            new.errors.splice(0..0, std::mem::take(&mut s.errors));
            *s = new;
        }
        if ran > 0 {
            if let Some(m) = &e.m {
                let v = &m.board.video;
                let mut p = picture.lock().unwrap();
                p.fb.clone_from(&v.fb);
                (p.width, p.height) = (v.width, v.height);
                p.n += 1;
            }
        }
        repaint();
        if saved.elapsed() > Duration::from_secs(5) {
            saved = Instant::now();
            e.flush();
        }
        if ran > 0 {
            pace(e, ran, &mut next);
        }
    }
}

/// Ask for a fast core at once, also while other programs are busy or in
/// front: late samples are gaps in the sound.
fn urgent() {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn pthread_set_qos_class_self_np(class: u32, priority: i32) -> i32;
        }
        // QOS_CLASS_USER_INTERACTIVE. SAFETY: only affects this thread.
        unsafe { pthread_set_qos_class_self_np(0x21, 0) };
    }
}

/// Wait until the frame just run (`ran` long) is over in real time too.
fn pace(e: &mut Emu, ran: u64, next: &mut Instant) {
    let Some(m) = &mut e.m else { return };
    // The sound card sets the pace when there is one: keep 60 ms queued.
    #[cfg(feature = "audio")]
    if let Some(s) = &e.sink {
        let pcm: Vec<[i16; 2]> = m.board.audio.drain(..).map(|v| [v, v]).collect();
        s.push(&pcm);
        let goal = s.rate as usize * 60 / 1000;
        let start = Instant::now();
        while s.queued() > goal {
            if start.elapsed() > Duration::from_millis(250) {
                // Nothing takes the samples (output device gone?).
                e.sink = None;
                e.sound_lost = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        *next = Instant::now();
        return;
    }
    m.board.audio.clear();
    *next += Duration::from_secs_f64(ran as f64 / HZ as f64);
    let now = Instant::now();
    if *next > now {
        std::thread::sleep(*next - now);
    } else if now - *next > Duration::from_millis(100) {
        *next = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fat::tests::{file, get};

    /// Files come and go while DOS runs and writes to the same disk. Needs
    /// the ROM and DOS disk in `roms/`.
    #[test]
    fn dos_uses_added_files() {
        let roms = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../roms");
        let (Ok(rom), Ok(dos)) = (
            std::fs::read(roms.join("boot.rom")),
            std::fs::read(roms.join("DOS02112.IMD")),
        ) else {
            return;
        };
        for blank in [None, Some(368_640)] {
            let mut e = Emu::new(&crate::parse([]).unwrap());
            e.start(Config::default(), &rom).unwrap();
            e.insert(Slot::Floppy(0), dos.clone(), None, true).unwrap();
            if let Some(size) = blank {
                e.insert(Slot::Floppy(1), vec![0; size], None, true)
                    .unwrap();
            }
            let run = |e: &mut Emu, text: &str, frames: u64| {
                let (keys, _) = keys::paste(e.frame, text);
                e.typing.extend(keys);
                for _ in 0..frames {
                    e.run_frame();
                }
            };
            let add = |e: &mut Emu, f: &[fat::File], replace| {
                e.add_files(1, f, replace).unwrap();
            };
            let disk = |e: &Emu| {
                let d = &e.m.as_ref().unwrap().board.fdc.disks[1];
                d.as_ref().unwrap().data.clone()
            };
            let (a, b, c) = (
                file("a.bin", 30_000, 1),
                file("b.bin", 20_000, 2),
                file("a.bin", 40_000, 3),
            );
            run(&mut e, "", 700);
            run(&mut e, "\n", 60);
            run(&mut e, "\n", 240);
            add(&mut e, &[a], false);
            run(&mut e, "copy b:a.bin b:a2.bin\n", 400);
            // DOS has the disk's tables in memory now, but must read them again.
            add(&mut e, &[b], false);
            run(&mut e, "copy b:b.bin b:b2.bin\n", 400);
            add(&mut e, &[c], true);
            run(&mut e, "copy b:a.bin b:a3.bin\n", 400);
            run(&mut e, "del b:b.bin\n", 200);
            let d = disk(&e);
            let old = file("", 30_000, 1).data;
            let new = file("", 40_000, 3).data;
            let b = file("", 20_000, 2).data;
            assert!(get(&d, "B.BIN").is_none());
            for (name, want) in [
                ("A.BIN", &new),
                ("A2.BIN", &old),
                ("A3.BIN", &new),
                ("B2.BIN", &b),
            ] {
                assert!(get(&d, name).as_ref() == Some(want), "{name} {blank:?}");
            }
        }
    }
}
