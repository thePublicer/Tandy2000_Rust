//! The window: the machine's picture with a menu bar above it and the
//! drives below it.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, Frame, Id, Key, KeyboardShortcut, Layout, MenuBar,
    Modal, Modifiers, Panel, Popup, Rect, RichText, Sense, Ui, Vec2, ViewportCommand,
};
use tandy2000::disk::Disk;
use tandy2000::hdc::HardDisk;
use tandy2000::video::Monitor;
use tandy2000::Config;
use winit::event_loop::{ControlFlow, EventLoop};

use crate::emu::{Handle, Slot, Status};
use crate::fat::{self, Refused};
use crate::input::{host_caps, Hot, Router, Shared, Shell};
use crate::{find_rom, settings, Args};

const LIT: Color32 = Color32::from_rgb(0xFF, 0x5A, 0x3C);

/// Something that may need a question first.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Insert(Slot, PathBuf),
    /// A blank disk of this many bytes.
    Blank(Slot, usize),
    Eject(Slot),
    Quit,
}

impl Action {
    fn slots(&self) -> Vec<Slot> {
        match self {
            Action::Insert(s, _) | Action::Blank(s, _) | Action::Eject(s) => vec![*s],
            Action::Quit => Slot::ALL.to_vec(),
        }
    }
}

enum Dialog {
    Message(String),
    /// Unsaved changes would be lost by this.
    Unsaved(Action),
    /// Changing hard disks restarts the machine. True: discard changes.
    Restart(Action, bool),
    /// Files with these names are on the floppy disk already.
    Replace(usize, Vec<PathBuf>, Vec<String>),
    Settings(Draft),
    Help,
}

/// Settings that take a restart.
#[derive(Clone, PartialEq)]
struct Draft {
    cfg: Config,
    loopback: bool,
    bios: Option<PathBuf>,
}

pub struct Gui {
    args: Args,
    /// Settings are saved (the program was started without options).
    keep: bool,
    /// As last saved.
    saved: Option<Args>,
    emu: Handle,
    shared: Arc<Shared>,
    dialogs: Vec<Dialog>,
    note: Option<(String, Instant)>,
    texture: Option<egui::TextureHandle>,
    drawn: u64,
    caps: Option<bool>,
    grabbed: bool,
    quitting: bool,
    #[cfg(feature = "audio")]
    sound: Option<crate::sound::SoundOut>,
    #[cfg(feature = "audio")]
    sound_tried: Option<Instant>,
}

fn read(p: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(p).map_err(|e| format!("{}\n{e}", p.display()))
}

/// Read a disk image, and check that it is one.
fn read_image(s: Slot, p: &Path) -> Result<Vec<u8>, String> {
    let len = std::fs::metadata(p)
        .map_err(|e| format!("{}\n{e}", p.display()))?
        .len();
    let no = |what: &str| Err(format!("{}\n{what}", p.display()));
    if len > 64 << 20 {
        return no("This file is too large for a disk image.");
    }
    let d = read(p)?;
    match s {
        Slot::Floppy(_) if d.starts_with(b"IMD ") => {
            if Disk::from_imd(&d).is_none() {
                return no("This ImageDisk file is damaged.");
            }
        }
        Slot::Floppy(_) => {
            let f = Disk::from_raw(d.clone());
            let size = f.cyls as usize * f.heads as usize * f.spt as usize * 512;
            if size != d.len() && d.len() != 409_600 {
                return no("This is not a floppy disk image.");
            }
        }
        Slot::Hard(_) => {
            let h = HardDisk::new(d.clone());
            if (h.cyls * h.heads) as usize * 17 * 512 != d.len() {
                return no("This is not a hard disk image of 5, 10, 15, 20 or 30 MB.");
            }
        }
    }
    Ok(d)
}

/// Read a file that is to go on a floppy disk.
fn read_file(p: &Path) -> Result<fat::File, String> {
    use chrono::{Datelike, Timelike};
    let no = |e: String| format!("{}\n{e}", p.display());
    let m = std::fs::metadata(p).map_err(|e| no(e.to_string()))?;
    if !m.is_file() {
        return Err(no("Only files can be added, not folders.".into()));
    }
    if m.len() > 1_474_560 {
        return Err(no("This file is too large for a floppy disk.".into()));
    }
    let t: chrono::DateTime<chrono::Local> = m
        .modified()
        .unwrap_or_else(|_| std::time::SystemTime::now())
        .into();
    let year = t.year().clamp(1980, 2107) - 1980;
    Ok(fat::File {
        name: p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        data: read(p)?,
        time: (t.hour() << 11 | t.minute() << 5 | (t.second() / 2)) as u16,
        date: ((year as u32) << 9 | t.month() << 5 | t.day()) as u16,
    })
}

fn image_dialog(s: Slot, dir: Option<&Path>) -> rfd::FileDialog {
    let mut f = rfd::FileDialog::new().set_title(s.name());
    f = match s {
        Slot::Floppy(_) => f.add_filter("Floppy disks", &["imd", "IMD", "img", "IMG", "dsk"]),
        Slot::Hard(_) => f.add_filter("Hard disks", &["img", "IMG", "hdv", "hdd"]),
    };
    f = f.add_filter("All files", &["*"]);
    match dir {
        Some(d) => f.set_directory(d),
        None => f,
    }
}

impl Gui {
    pub fn new(
        args: Args,
        keep: bool,
        problem: Option<String>,
        ctx: &egui::Context,
        shared: Arc<Shared>,
    ) -> Gui {
        *shared.ctx.lock().unwrap() = Some(ctx.clone());
        let c = ctx.clone();
        let emu = Handle::new(&args, move || c.request_repaint());
        let mut g = Gui {
            args,
            keep,
            saved: None,
            emu,
            shared,
            dialogs: problem.map(Dialog::Message).into_iter().collect(),
            note: None,
            texture: None,
            drawn: 0,
            caps: None,
            grabbed: false,
            quitting: false,
            #[cfg(feature = "audio")]
            sound: None,
            #[cfg(feature = "audio")]
            sound_tried: None,
        };
        if let Some(rom) = find_rom(&g.args) {
            g.power_on(rom);
        }
        g
    }

    fn message(&mut self, m: impl Into<String>) {
        self.dialogs.push(Dialog::Message(m.into()));
    }

    fn note(&mut self, s: impl Into<String>) {
        self.note = Some((s.into(), Instant::now()));
    }

    fn path(&mut self, s: Slot) -> &mut Option<PathBuf> {
        match s {
            Slot::Floppy(d) => &mut self.args.fdd[d],
            Slot::Hard(d) => &mut self.args.hdd[d],
        }
    }

    /// The first start: with the ROM, and the disks from the options.
    fn power_on(&mut self, rom: PathBuf) {
        let cfg = self.args.cfg;
        let r = read(&rom).and_then(|d| self.emu.ask(move |e| e.start(cfg, &d)));
        if let Err(e) = r {
            return self.message(format!("The boot ROM cannot be used.\n{e}"));
        }
        for s in Slot::ALL {
            if let Some(p) = self.path(s).clone() {
                if let Err(e) = self.insert(s, &p, true) {
                    *self.path(s) = None;
                    self.message(format!("{} is empty.\n{e}", s.name()));
                }
            }
        }
        // Nothing has run yet, or only without disks.
        self.emu.send(|e| {
            if let Some(m) = &mut e.m {
                m.reset();
            }
        });
    }

    fn insert(&mut self, s: Slot, p: &Path, discard: bool) -> Result<(), String> {
        let d = read_image(s, p)?;
        let to = p.to_path_buf();
        self.emu.ask(move |e| e.insert(s, d, Some(to), discard))?;
        *self.path(s) = Some(p.to_path_buf());
        Ok(())
    }

    /// Copy files of this computer onto a floppy disk.
    fn add_files(&mut self, drive: usize, paths: Vec<PathBuf>, replace: bool) {
        let files: Vec<_> = match paths.iter().map(|p| read_file(p)).collect() {
            Ok(f) => f,
            Err(e) => return self.message(format!("No files were added.\n{e}")),
        };
        let from: Vec<_> = files.iter().map(|f| f.name.clone()).collect();
        let to = Slot::Floppy(drive).name();
        match self.emu.ask(move |e| e.add_files(drive, &files, replace)) {
            Ok(names) => {
                let n = names.len();
                let s = if n == 1 { "" } else { "s" };
                let done = format!("Added {n} file{s} to {to}");
                let changed: Vec<_> = from
                    .iter()
                    .zip(&names)
                    .filter(|(a, b)| !a.eq_ignore_ascii_case(b))
                    .map(|(a, b)| format!("{b}: {a}"))
                    .collect();
                if changed.is_empty() {
                    self.note(done);
                } else {
                    self.message(format!(
                        "{done}. DOS needs shorter names for these:\n\n{}",
                        changed.join("\n")
                    ));
                }
            }
            Err(Refused::Exists(names)) => {
                self.dialogs.push(Dialog::Replace(drive, paths, names));
            }
            Err(Refused::Other(e)) => self.message(format!("No files were added.\n{e}")),
        }
    }

    /// Do something with disks, after the questions it needs.
    fn request(&mut self, a: Action) {
        self.emu.ask(|e| e.flush());
        let mut st = self.emu.fresh_status();
        self.emu.status.lock().unwrap().errors.clear();
        let lost = |s: &Slot| st.disks[s.index()].as_ref().is_some_and(|d| d.unsaved);
        for e in st.errors.drain(..) {
            self.message(e);
        }
        if a.slots().iter().any(lost) {
            self.dialogs.push(Dialog::Unsaved(a));
        } else {
            self.confirmed(a, false);
        }
    }

    /// Nothing is unsaved, or it may be discarded.
    fn confirmed(&mut self, a: Action, discard: bool) {
        if a != Action::Quit && matches!(a.slots()[..], [Slot::Hard(_)]) {
            self.dialogs.push(Dialog::Restart(a, discard));
        } else {
            self.perform(a, discard);
        }
    }

    fn perform(&mut self, a: Action, discard: bool) {
        let r = match a.clone() {
            Action::Insert(s, p) => self.insert(s, &p, discard),
            Action::Blank(s, size) => {
                let r = self
                    .emu
                    .ask(move |e| e.insert(s, vec![0; size], None, discard));
                if r.is_ok() {
                    *self.path(s) = None;
                }
                r
            }
            Action::Eject(s) => {
                let r = self.emu.ask(move |e| e.eject(s, discard));
                if r.is_ok() {
                    *self.path(s) = None;
                }
                r
            }
            Action::Quit => {
                self.quitting = true;
                Ok(())
            }
        };
        match r {
            Ok(()) if a != Action::Quit && matches!(a.slots()[..], [Slot::Hard(_)]) => self.reset(),
            Ok(()) => {}
            Err(e) => self.message(e),
        }
    }

    fn save_as(&mut self, s: Slot) {
        let dir = self
            .path(s)
            .as_ref()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf);
        let stem = self
            .path(s)
            .as_ref()
            .and_then(|p| p.file_stem())
            .map_or("disk".into(), |s| s.to_string_lossy().into_owned());
        let Some(p) = image_dialog(s, dir.as_deref())
            .set_file_name(format!("{stem}.img"))
            .save_file()
        else {
            return;
        };
        self.save_to(s, p);
    }

    fn save_to(&mut self, s: Slot, p: PathBuf) {
        let to = p.clone();
        match self.emu.ask(move |e| e.save_as(s, &to)) {
            Ok(()) => {
                self.note(format!("Saved {}", p.display()));
                *self.path(s) = Some(p);
            }
            Err(e) => self.message(format!("The disk was not saved.\n{e}")),
        }
    }

    fn reset(&mut self) {
        self.emu.send(|e| {
            e.stop_typing();
            if let Some(m) = &mut e.m {
                m.reset();
            }
        });
    }

    fn apply(&mut self, d: Draft) {
        let Some(p) = find_rom(&Args {
            bios: d.bios.clone(),
            ..Args::default()
        }) else {
            return self.message("There is no boot ROM. Choose its file first.");
        };
        if !self.emu.ask(|e| e.m.is_some()) {
            (self.args.cfg, self.args.loopback) = (d.cfg, d.loopback);
            self.args.bios = d.bios;
            self.emu.ask(move |e| e.loopback = d.loopback);
            return self.power_on(p);
        }
        let (cfg, loopback) = (d.cfg, d.loopback);
        let r = read(&p).and_then(|rom| {
            self.emu.ask(move |e| {
                let old = std::mem::replace(&mut e.loopback, loopback);
                e.stop_typing();
                e.start(cfg, &rom).inspect_err(|_| e.loopback = old)
            })
        });
        match r {
            Ok(()) => {
                (self.args.cfg, self.args.loopback) = (d.cfg, d.loopback);
                self.args.bios = d.bios;
            }
            Err(e) => self.message(format!("The boot ROM cannot be used.\n{e}")),
        }
    }

    fn set_monitor(&mut self, m: Monitor) {
        self.args.cfg.monitor = m;
        self.emu.send(move |e| {
            e.cfg.monitor = m;
            if let Some(x) = &mut e.m {
                x.board.video.set_monitor(m);
            }
        });
    }

    fn set_volume(&mut self, v: u32, mute: bool) {
        (self.args.volume, self.args.mute) = (v, mute);
        #[cfg(feature = "audio")]
        if let Some(s) = &self.sound {
            s.set_volume(if mute { 0 } else { v });
        }
    }

    fn screenshot(&mut self) {
        let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S%.3f");
        let p = settings::picture_dir().join(format!("Tandy 2000 {stamp}.png"));
        let r = {
            let f = self.emu.picture.lock().unwrap();
            crate::write_png(&f.fb, f.width, f.height, &p)
        };
        match r {
            Ok(()) => self.note(format!("Saved {}", p.display())),
            Err(e) => self.message(format!("The screenshot was not saved.\n{e}")),
        }
    }

    fn capture(&mut self, on: bool) {
        self.shared.captured.store(on, Relaxed);
    }

    fn paste(&mut self, text: &str) {
        let text = text.to_string();
        let skipped = self.emu.ask(move |e| {
            let at = e.typing.back().map_or(e.frame, |l| l.frame + 5);
            let (keys, skipped) = crate::keys::paste(at, &text);
            e.typing.extend(keys);
            skipped
        });
        if skipped > 0 {
            self.note(format!(
                "{skipped} characters are not on the Tandy's keyboard"
            ));
        }
    }

    fn hot(&mut self, h: Hot, ctx: &egui::Context) {
        match h {
            Hot::Mouse => {
                let on = !self.shared.captured.load(Relaxed);
                self.capture(on);
            }
            Hot::Reset => self.reset(),
            Hot::Pause => self.emu.send(|e| e.paused = !e.paused),
            Hot::Screenshot => self.screenshot(),
            Hot::Monitor => self.set_monitor(match self.args.cfg.monitor {
                Monitor::Color => Monitor::Green,
                Monitor::Green => Monitor::Amber,
                Monitor::Amber => Monitor::Vm1,
                Monitor::Vm1 => Monitor::Color,
            }),
            Hot::FullScreen => {
                let on = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(ViewportCommand::Fullscreen(!on));
            }
            Hot::Louder => self.set_volume((self.args.volume + 10).min(100), false),
            Hot::Quieter => self.set_volume(self.args.volume.saturating_sub(10), self.args.mute),
            Hot::Paste => ctx.send_viewport_cmd(ViewportCommand::RequestPaste),
            Hot::Quit => ctx.send_viewport_cmd(ViewportCommand::Close),
        }
    }

    /// Open the sound output, and again if it goes away.
    #[cfg(feature = "audio")]
    fn keep_sound(&mut self, st: &Status) {
        if st.sound_lost {
            self.sound = None;
        }
        let due = self
            .sound_tried
            .is_none_or(|t| t.elapsed() > Duration::from_secs(3));
        if self.sound.is_some() || !due {
            return;
        }
        let first = self.sound_tried.is_none();
        self.sound_tried = Some(Instant::now());
        match crate::sound::SoundOut::open() {
            Ok(s) => {
                let sink = s.sink();
                self.sound = Some(s);
                self.set_volume(self.args.volume, self.args.mute);
                self.emu.ask(move |e| e.set_sink(Some(sink)));
            }
            Err(e) if first => self.note(format!("No sound: {e}")),
            Err(_) => {}
        }
    }

    /// Everything that is not drawing; also runs while the window is hidden.
    pub fn logic(&mut self, ctx: &egui::Context) {
        let mut st = std::mem::take(&mut self.emu.status.lock().unwrap().errors);
        for e in st.drain(..) {
            self.args.write = self.emu.ask(|e| e.write);
            self.message(e);
        }
        #[cfg(feature = "audio")]
        {
            let st = self.emu.status.lock().unwrap().clone();
            self.keep_sound(&st);
        }
        let hot = std::mem::take(&mut *self.shared.hot.lock().unwrap());
        for h in hot {
            self.hot(h, ctx);
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            // Asked already?
            if !self
                .dialogs
                .iter()
                .any(|d| matches!(d, Dialog::Unsaved(Action::Quit)))
            {
                self.request(Action::Quit);
            }
            if self.quitting {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        }
        if self.keep {
            self.keep_settings();
        }
    }

    fn keep_settings(&mut self) {
        let a = &self.args;
        let same = self.saved.as_ref().is_some_and(|s| {
            s.fdd == a.fdd
                && s.hdd == a.hdd
                && s.bios == a.bios
                && s.cfg == a.cfg
                && (
                    s.loopback,
                    s.real_floppy,
                    s.write,
                    s.mute,
                    s.volume,
                    s.square,
                ) == (
                    a.loopback,
                    a.real_floppy,
                    a.write,
                    a.mute,
                    a.volume,
                    a.square,
                )
        });
        if same {
            return;
        }
        // The first time is what was just loaded.
        if self.saved.is_some() {
            if let Err(e) = settings::save(&settings::path(), a) {
                self.keep = false;
                let p = settings::path();
                self.message(format!("Settings are not saved.\n{}: {e}", p.display()));
                return;
            }
        }
        self.saved = Some(self.args.clone());
    }

    /// Caps Lock on a Mac: press the Tandy's when the host's changes.
    fn follow_caps(&mut self, focused: bool, typing: bool) {
        let now = host_caps();
        if focused && !typing && self.caps.is_some() && self.caps != now {
            self.emu.send(|e| {
                e.key(0x58, true);
                e.key(0x58, false);
            });
        }
        self.caps = now;
    }

    pub fn ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let st = self.emu.status.lock().unwrap().clone();

        let (dropped, pasted, focused) = ctx.input(|i| {
            let paste: Option<String> = i.events.iter().find_map(|e| match e {
                egui::Event::Paste(t) => Some(t.to_string()),
                _ => None,
            });
            let files: Vec<_> = i
                .raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect();
            (files, paste, i.focused)
        });
        if self.dialogs.is_empty() {
            if let Some(t) = pasted {
                self.paste(&t);
            }
            for (d, p) in dropped.into_iter().take(2).enumerate() {
                if st.running {
                    self.request(Action::Insert(Slot::Floppy(d), p));
                }
            }
        }

        let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        // In full screen the bars come out at the edges.
        let at_edge = ctx.input(|i| {
            let r = i.content_rect();
            i.pointer
                .hover_pos()
                .is_some_and(|p| p.y < r.top() + 30.0 || p.y > r.bottom() - 30.0)
        });
        let captured = self.shared.captured.load(Relaxed);
        if !full || (at_edge && !captured) || Popup::is_any_open(&ctx) {
            Panel::top("menu").show(ui, |ui| {
                MenuBar::new().ui(ui, |ui| self.menus(ui, &st));
            });
            Panel::bottom("status").show(ui, |ui| self.status_bar(ui, &st));
        }
        CentralPanel::no_frame()
            .frame(Frame::NONE.fill(Color32::BLACK))
            .show(ui, |ui| {
                if st.running {
                    self.screen(ui, st.paused);
                } else {
                    self.welcome(ui);
                }
            });
        self.dialog(&ctx, &st);

        let busy = !self.dialogs.is_empty() || Popup::is_any_open(&ctx) || !st.running;
        self.shared.ui_keys.store(busy, Relaxed);
        if busy {
            self.capture(false);
        }
        self.follow_caps(focused, busy);
        let captured = self.shared.captured.load(Relaxed);
        if captured != self.grabbed {
            self.grabbed = captured;
            // X11 and Windows can only keep the pointer inside the window.
            let how = if cfg!(target_os = "macos") {
                egui::CursorGrab::Locked
            } else {
                egui::CursorGrab::Confined
            };
            ctx.send_viewport_cmd(ViewportCommand::CursorGrab(if captured {
                how
            } else {
                egui::CursorGrab::None
            }));
            ctx.send_viewport_cmd(ViewportCommand::CursorVisible(!captured));
        }
    }

    fn welcome(&mut self, ui: &mut Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            ui.heading("Tandy 2000");
            ui.add_space(8.0);
            ui.label("The emulator needs the machine's boot ROM, a file of 8192 bytes.");
            ui.label("It is copyrighted and does not come with the emulator.");
            ui.add_space(12.0);
            if ui.button("Choose the boot ROM...").clicked() {
                if let Some(p) = rfd::FileDialog::new().set_title("Boot ROM").pick_file() {
                    self.power_on(p.clone());
                    if self.emu.fresh_status().running {
                        self.args.bios = Some(p);
                    }
                }
            }
        });
    }

    fn screen(&mut self, ui: &mut Ui, paused: bool) {
        let (w, h) = {
            let f = self.emu.picture.lock().unwrap();
            if f.width == 0 || f.height == 0 || f.fb.len() < f.width * f.height {
                return;
            }
            if f.n != self.drawn || self.texture.is_none() {
                self.drawn = f.n;
                // Doubled, so that smoothing only softens the dots' edges.
                let mut px = Vec::with_capacity(f.width * f.height * 4);
                for row in f.fb.chunks_exact(f.width).take(f.height) {
                    let start = px.len();
                    for &c in row {
                        let c = Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
                        px.extend([c, c]);
                    }
                    px.extend_from_within(start..);
                }
                let image = egui::ColorImage::new([f.width * 2, f.height * 2], px);
                match &mut self.texture {
                    Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                    None => {
                        let t =
                            ui.ctx()
                                .load_texture("screen", image, egui::TextureOptions::LINEAR);
                        self.texture = Some(t);
                    }
                }
            }
            (f.width as f32, f.height as f32)
        };
        let shape = if self.args.square { w / h } else { 4.0 / 3.0 };
        let room = ui.available_rect_before_wrap();
        let height = room.height().min(room.width() / shape);
        let rect = Rect::from_center_size(room.center(), Vec2::new(height * shape, height));
        let tint = if paused {
            Color32::GRAY
        } else {
            Color32::WHITE
        };
        if let Some(t) = &self.texture {
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            ui.painter().image(t.id(), rect, uv, tint);
        }
        ui.allocate_rect(room, Sense::hover());
    }

    fn drive_menu(&mut self, ui: &mut Ui, s: Slot, d: Option<&crate::emu::DiskInfo>) {
        let hard = matches!(s, Slot::Hard(_));
        if ui.button("Insert...").clicked() {
            ui.close();
            let dir = self
                .path(s)
                .clone()
                .or_else(|| self.args.fdd[0].clone())
                .and_then(|p| p.parent().map(Path::to_path_buf));
            if let Some(p) = image_dialog(s, dir.as_deref()).pick_file() {
                self.request(Action::Insert(s, p));
            }
        }
        ui.menu_button("Insert a blank disk", |ui| {
            let sizes: &[(&str, usize)] = if hard {
                &[
                    ("5 MB (2 heads, 306 cylinders)", 5_326_848),
                    ("10 MB (4 heads, 306 cylinders)", 10_653_696),
                    ("20 MB (8 heads, 306 cylinders)", 21_307_392),
                ]
            } else {
                &[("720 KB", 737_280), ("360 KB", 368_640)]
            };
            for (name, size) in sizes {
                if ui.button(*name).clicked() {
                    ui.close();
                    self.request(Action::Blank(s, *size));
                }
            }
        });
        if let Slot::Floppy(drive) = s {
            let b = ui.button("Add files...").on_hover_text(
                "Copy files from this computer onto the disk, \
                 or onto a new one if the drive is empty.",
            );
            if b.clicked() {
                ui.close();
                let title = format!("Add files to {}", s.name());
                if let Some(p) = rfd::FileDialog::new().set_title(title).pick_files() {
                    self.add_files(drive, p, false);
                }
            }
        }
        ui.separator();
        ui.add_enabled_ui(d.is_some(), |ui| {
            if ui.button("Save as...").clicked() {
                ui.close();
                self.save_as(s);
            }
            let mut p = d.is_some_and(|d| d.protected);
            if ui.checkbox(&mut p, "Write protected").changed() {
                self.emu.send(move |e| e.protect(s, p));
            }
            if ui.button(if hard { "Remove" } else { "Eject" }).clicked() {
                ui.close();
                self.request(Action::Eject(s));
            }
        });
    }

    fn menus(&mut self, ui: &mut Ui, st: &Status) {
        let item = |ui: &mut Ui, text: &str, keys: &str| {
            let hit = ui.add(Button::new(text).shortcut_text(keys)).clicked();
            if hit {
                ui.close();
            }
            hit
        };
        let ctx = ui.ctx().clone();
        ui.menu_button("Machine", |ui| {
            ui.add_enabled_ui(st.running, |ui| {
                let t = if st.paused { "Continue" } else { "Pause" };
                if item(ui, t, "Ctrl+Alt+P") {
                    self.hot(Hot::Pause, &ctx);
                }
                if item(ui, "Reset", "Ctrl+Alt+R") {
                    self.reset();
                }
            });
            ui.separator();
            if item(ui, "Settings...", "") {
                self.dialogs.push(Dialog::Settings(Draft {
                    cfg: self.args.cfg,
                    loopback: self.args.loopback,
                    bios: self.args.bios.clone(),
                }));
            }
            ui.separator();
            let quit = KeyboardShortcut::new(Modifiers::COMMAND, Key::Q);
            let keys = if cfg!(target_os = "macos") {
                ctx.format_shortcut(&quit)
            } else {
                String::new()
            };
            if item(ui, "Quit", &keys) {
                self.hot(Hot::Quit, &ctx);
            }
        });
        ui.menu_button("Disks", |ui| {
            ui.add_enabled_ui(st.running, |ui| {
                for s in Slot::ALL {
                    if matches!(s, Slot::Hard(_)) && !self.args.cfg.hdc {
                        continue;
                    }
                    let d = st.disks[s.index()].as_ref();
                    ui.menu_button(s.name(), |ui| {
                        ui.label(RichText::new(d.map_or("empty", |d| &d.name)).weak());
                        self.drive_menu(ui, s, d);
                    });
                }
            });
            ui.separator();
            let b = ui
                .checkbox(&mut self.args.write, "Save changes to the disk files")
                .on_hover_text("Only raw images. Save an .IMD disk with \"Save as...\" first.");
            if b.changed() {
                let on = self.args.write;
                self.emu.send(move |e| {
                    e.write = on;
                    e.flush();
                });
            }
            if ui
                .checkbox(&mut self.args.real_floppy, "Real floppy speed")
                .changed()
            {
                let fast = !self.args.real_floppy;
                self.emu.send(move |e| {
                    e.fast = fast;
                    if let Some(m) = &mut e.m {
                        m.board.fdc.fast = fast;
                    }
                });
            }
        });
        ui.menu_button("Input", |ui| {
            ui.add_enabled_ui(st.running, |ui| {
                let keys = if cfg!(target_os = "macos") {
                    ctx.format_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::V))
                } else {
                    String::new()
                };
                if item(ui, "Type the clipboard's text", &keys) {
                    self.hot(Hot::Paste, &ctx);
                }
                ui.add_enabled_ui(st.typing, |ui| {
                    if item(ui, "Stop typing", "") {
                        self.emu.send(|e| e.stop_typing());
                    }
                });
                ui.separator();
                if item(ui, "Give the mouse to the machine", "Ctrl+Alt+G") {
                    // Once the menu is closed.
                    self.shared.hot.lock().unwrap().push(Hot::Mouse);
                }
                ui.separator();
                ui.label(RichText::new("Press a key").weak());
                for (name, keys) in [
                    ("HOLD", &[0x7E][..]),
                    ("BREAK", &[0x177]),
                    ("PRINT", &[0x17C]),
                    ("INSERT", &[0x170]),
                    ("DELETE", &[0x171]),
                    ("CAPS", &[0x58]),
                    ("NUM LOCK", &[0x77]),
                    ("F11", &[0x78]),
                    ("F12", &[0x07]),
                    ("Ctrl+Alt+Delete", &[0x14, 0x11, 0x171]),
                ] {
                    if item(ui, name, "") {
                        self.emu.send(move |e| e.chord(keys));
                    }
                }
            });
        });
        ui.menu_button("View", |ui| {
            for (m, name) in [
                (Monitor::Color, "Color monitor"),
                (Monitor::Green, "Green monitor"),
                (Monitor::Amber, "Amber monitor"),
                (Monitor::Vm1, "VM-1 monitor"),
            ] {
                if ui.radio(self.args.cfg.monitor == m, name).clicked() {
                    self.set_monitor(m);
                }
            }
            ui.separator();
            ui.checkbox(&mut self.args.square, "Square dots");
            for (name, height) in [("Small", 400.0), ("Medium", 600.0), ("Large", 800.0)] {
                if item(ui, &format!("{name} window"), "") {
                    let shape = if self.args.square { 1.6 } else { 4.0 / 3.0 };
                    let bars = Vec2::new(0.0, BARS);
                    ctx.send_viewport_cmd(ViewportCommand::InnerSize(
                        Vec2::new(height * shape, height) + bars,
                    ));
                }
            }
            if item(ui, "Full screen", "Ctrl+Alt+F") {
                self.hot(Hot::FullScreen, &ctx);
            }
            ui.separator();
            ui.add_enabled_ui(st.running, |ui| {
                if item(ui, "Save a screenshot", "Ctrl+Alt+S") {
                    self.screenshot();
                }
            });
        });
        ui.menu_button("Sound", |ui| {
            let (mut v, mut mute) = (self.args.volume, self.args.mute);
            let a = ui.add(
                egui::Slider::new(&mut v, 0..=100)
                    .suffix("%")
                    .text("Volume"),
            );
            let b = ui.checkbox(&mut mute, "Mute");
            if a.changed() || b.changed() {
                self.set_volume(v, mute);
            }
        });
        ui.menu_button("Printer", |ui| {
            ui.label(RichText::new(format!("{} bytes printed", st.printed)).weak());
            ui.add_enabled_ui(st.printed > 0, |ui| {
                if item(ui, "Save the printed text...", "") {
                    self.save_printed();
                }
                if item(ui, "Tear off the paper", "") {
                    self.emu.send(|e| {
                        if let Some(m) = &mut e.m {
                            m.board.printer.out.clear();
                        }
                    });
                }
            });
        });
        ui.menu_button("Help", |ui| {
            if item(ui, "Getting started", "") {
                self.dialogs.push(Dialog::Help);
            }
        });
    }

    fn save_printed(&mut self) {
        let Some(p) = rfd::FileDialog::new()
            .set_title("Printed text")
            .set_file_name("printer.txt")
            .save_file()
        else {
            return;
        };
        let out = self
            .emu
            .ask(|e| e.m.as_ref().map(|m| m.board.printer.out.clone()));
        match std::fs::write(&p, out.unwrap_or_default()) {
            Ok(()) => self.note(format!("Saved {}", p.display())),
            Err(e) => self.message(format!("{}\n{e}", p.display())),
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, st: &Status) {
        ui.horizontal(|ui| {
            ui.add_enabled_ui(st.running, |ui| {
                for s in Slot::ALL {
                    let d = st.disks[s.index()].as_ref();
                    if matches!(s, Slot::Hard(_)) && d.is_none() {
                        continue;
                    }
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                    let on = st.lights[s.index()];
                    let c = if on { LIT } else { Color32::from_gray(70) };
                    ui.painter().circle_filled(r.center(), 4.0, c);
                    let mut name = d.map_or("empty".to_string(), |d| d.name.clone());
                    if name.chars().count() > 22 {
                        name = name.chars().take(20).chain("...".chars()).collect();
                    }
                    let short = ["A", "B", "HD 1", "HD 2"][s.index()];
                    let star = if d.is_some_and(|d| d.unsaved) {
                        " *"
                    } else {
                        ""
                    };
                    let b = ui.menu_button(format!("{short}: {name}{star}"), |ui| {
                        self.drive_menu(ui, s, d);
                    });
                    if !star.is_empty() {
                        b.response.on_hover_text("Changed, and not saved to a file");
                    }
                }
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if st.paused {
                    ui.label("Paused");
                } else if st.running {
                    ui.label(format!("{:.0}%", st.speed * 100.0))
                        .on_hover_text("Speed");
                }
                for (on, name) in [(st.num, "NUM"), (st.caps, "CAPS")] {
                    if on {
                        ui.label(RichText::new(name).color(LIT));
                    }
                }
                if self.shared.captured.load(Relaxed) {
                    ui.label("Ctrl+Alt+G frees the mouse");
                } else if let Some((n, t)) = &self.note {
                    if t.elapsed() < Duration::from_secs(5) {
                        ui.add(egui::Label::new(n).truncate());
                    } else {
                        self.note = None;
                    }
                }
            });
        });
    }

    fn dialog(&mut self, ctx: &egui::Context, st: &Status) {
        // What was just saved or not must not be guessed from an old status.
        let fresh = matches!(self.dialogs.last(), Some(Dialog::Unsaved(_)))
            .then(|| self.emu.fresh_status());
        let st = fresh.as_ref().unwrap_or(st);
        let Some(d) = self.dialogs.last_mut() else {
            return;
        };
        /// What a dialog's buttons lead to.
        enum Then {
            Save(Slot),
            Request(Action),
            Discard(Action),
            Perform(Action, bool),
            Replace(usize, Vec<PathBuf>),
            Apply(Draft),
            PickRom,
            Nothing,
        }
        let mut then = Then::Nothing;
        let r = Modal::new(Id::unique("dialog")).show(ctx, |ui| {
            ui.set_width(400.0);
            let mut close = false;
            match d {
                Dialog::Message(m) => {
                    ui.label(m.as_str());
                    ui.add_space(8.0);
                    close = ui.button("OK").clicked();
                }
                Dialog::Unsaved(a) => {
                    ui.heading("Unsaved changes");
                    ui.add_space(4.0);
                    let mut any = false;
                    for s in a.slots() {
                        let Some(d) = st.disks[s.index()].as_ref().filter(|d| d.unsaved) else {
                            continue;
                        };
                        any = true;
                        ui.horizontal(|ui| {
                            if ui.button("Save as...").clicked() {
                                then = Then::Save(s);
                            }
                            ui.label(format!("{}: {}", s.name(), d.name));
                        });
                    }
                    if !any {
                        // All saved.
                        then = Then::Request(a.clone());
                        close = true;
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Discard the changes").clicked() {
                            then = Then::Discard(a.clone());
                            close = true;
                        }
                        close |= ui.button("Cancel").clicked();
                    });
                }
                Dialog::Restart(a, discard) => {
                    ui.label("Changing a hard disk restarts the machine.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Restart").clicked() {
                            then = Then::Perform(a.clone(), *discard);
                            close = true;
                        }
                        close |= ui.button("Cancel").clicked();
                    });
                }
                Dialog::Replace(drive, paths, names) => {
                    ui.label(format!(
                        "On the disk in {} already:\n\n{}",
                        Slot::Floppy(*drive).name(),
                        names.join("\n")
                    ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Replace").clicked() {
                            then = Then::Replace(*drive, std::mem::take(paths));
                            close = true;
                        }
                        close |= ui.button("Cancel").clicked();
                    });
                }
                Dialog::Settings(d) => {
                    ui.heading("Settings");
                    ui.add_space(4.0);
                    egui::Grid::new("settings")
                        .num_columns(2)
                        .spacing([16.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("Memory");
                            egui::ComboBox::from_id_salt("ram")
                                .selected_text(format!("{} KB", d.cfg.ram_kb))
                                .show_ui(ui, |ui| {
                                    for kb in (128..=896).step_by(128) {
                                        ui.selectable_value(
                                            &mut d.cfg.ram_kb,
                                            kb,
                                            format!("{kb} KB"),
                                        );
                                    }
                                });
                            ui.end_row();
                            ui.label("Boards");
                            ui.vertical(|ui| {
                                ui.checkbox(&mut d.cfg.hires, "Hi-Res graphics");
                                ui.checkbox(&mut d.cfg.hdc, "Hard disk controller");
                                ui.checkbox(&mut d.loopback, "Loopback plug on the serial port");
                            });
                            ui.end_row();
                            ui.label("Boot ROM");
                            ui.horizontal(|ui| {
                                if ui.button("Choose...").clicked() {
                                    then = Then::PickRom;
                                }
                                let p = d.bios.as_deref().map_or("roms/boot.rom".into(), |p| {
                                    p.to_string_lossy().into_owned()
                                });
                                ui.add(egui::Label::new(&p).truncate()).on_hover_text(&p);
                            });
                            ui.end_row();
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Restart with these settings").clicked() {
                            then = Then::Apply(d.clone());
                            close = true;
                        }
                        close |= ui.button("Cancel").clicked();
                    });
                }
                Dialog::Help => {
                    ui.heading("Getting started");
                    ui.add_space(4.0);
                    for t in [
                        "Insert an MS-DOS disk in drive A and choose Machine > Reset. \
                         DOS asks for the date and time: press Enter twice.",
                        "Most programs start from the DOS prompt, not by booting their \
                         disk. For Flight Simulator, start DOS, put its disk in drive A \
                         and type FS.",
                        "To use files of this computer, choose Disks > Drive B > Add \
                         files... and type DIR B: in DOS.",
                        "To make a hard disk, insert a blank one and type HFORMAT C:/S/B/P. \
                         Give it the heads and cylinders shown in the menu.",
                        "Changes to disks last until you quit, unless \"Save changes to \
                         the disk files\" is on or you save the disk yourself.",
                        "The Tandy's HOLD key is Scroll Lock, and is in the Input menu.",
                    ] {
                        ui.label(t);
                        ui.add_space(6.0);
                    }
                    close = ui.button("OK").clicked();
                }
            }
            close
        });
        if r.inner || r.should_close() {
            self.dialogs.pop();
        }
        match then {
            Then::Nothing => {}
            Then::Save(s) => {
                self.save_as(s);
                self.emu.fresh_status();
            }
            Then::Request(a) => self.request(a),
            Then::Discard(a) => self.confirmed(a, true),
            Then::Perform(a, discard) => self.perform(a, discard),
            Then::Replace(drive, paths) => self.add_files(drive, paths, true),
            Then::Apply(d) => self.apply(d),
            Then::PickRom => {
                let p = rfd::FileDialog::new().set_title("Boot ROM").pick_file();
                if let (Some(p), Some(Dialog::Settings(d))) = (p, self.dialogs.last_mut()) {
                    d.bios = Some(p);
                }
            }
        }
        if self.quitting {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

/// Height of the menu and status bars together.
const BARS: f32 = 52.0;

impl eframe::App for Gui {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        Gui::logic(self, ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        Gui::ui(self, ui);
    }
}

/// Drawn by `packaging/icon.py`.
fn icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()
}

pub fn run(args: Args, keep: bool, problem: Option<String>) -> Result<(), String> {
    let mut b = EventLoop::<eframe::UserEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        // The standard menu's Quit ends the program without asking us.
        use winit::platform::macos::EventLoopBuilderExtMacOS;
        b.with_default_menu(false);
    }
    let events = b.build().map_err(|e| e.to_string())?;
    events.set_control_flow(ControlFlow::Wait);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([800.0, 600.0 + BARS])
            .with_min_inner_size([480.0, 360.0])
            .with_icon(icon()),
        ..Default::default()
    };
    let shared = Arc::<Shared>::default();
    let (tx, rx) = std::sync::mpsc::channel();
    let s = shared.clone();
    let inner = eframe::create_native(
        "Tandy 2000",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_theme(egui::Theme::Dark);
            let g = Gui::new(args, keep, problem, &cc.egui_ctx, s);
            // Keys go straight to the machine, past the window's frames.
            let jobs = g.emu.jobs();
            std::thread::spawn(move || {
                for j in rx {
                    if jobs.send(j).is_err() {
                        return;
                    }
                }
            });
            Ok(Box::new(g))
        }),
        &events,
    );
    let mut shell = Shell {
        inner,
        router: Router::new(shared, tx),
    };
    events.run_app(&mut shell).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;
    use winit::event::MouseButton;
    use winit::keyboard::KeyCode as K;

    struct Folder(PathBuf);

    impl Folder {
        /// With a boot ROM that does nothing, and a DOS-sized floppy.
        fn new(name: &str) -> Folder {
            let d = std::env::temp_dir().join(format!("tandy2000-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&d).unwrap();
            let mut rom = vec![0; 8192];
            rom[0x1FF0..0x1FF2].copy_from_slice(&[0xEB, 0xFE]); // JMP $
            std::fs::write(d.join("boot.rom"), rom).unwrap();
            std::fs::write(d.join("a.img"), vec![0; 737_280]).unwrap();
            Folder(d)
        }

        fn args(&self) -> Args {
            let mut a = crate::parse(["--mute".into()]).unwrap();
            a.bios = Some(self.0.join("boot.rom"));
            a.fdd[0] = Some(self.0.join("a.img"));
            a
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The window's contents, without a window and without sound.
    fn window(a: Args) -> Harness<'static, Option<Gui>> {
        let mut a = Some(a);
        let mut h = Harness::builder().with_size([800.0, 652.0]).build_ui_state(
            move |ui, g: &mut Option<Gui>| {
                let ctx = ui.ctx().clone();
                let g = g.get_or_insert_with(|| {
                    let a = a.take().unwrap();
                    #[allow(unused_mut)]
                    let mut g = Gui::new(a, false, None, &ctx, Arc::default());
                    #[cfg(feature = "audio")]
                    {
                        g.sound_tried = Some(Instant::now() + Duration::from_secs(3600));
                    }
                    g
                });
                g.logic(&ctx);
                g.ui(ui);
            },
            None,
        );
        settle(&mut h);
        h
    }

    fn gui<'a>(h: &'a mut Harness<'static, Option<Gui>>) -> &'a mut Gui {
        h.state_mut().as_mut().unwrap()
    }

    /// Let the machine and the window catch up with each other.
    fn settle(h: &mut Harness<'static, Option<Gui>>) {
        for _ in 0..4 {
            h.step();
            gui(h).emu.fresh_status();
        }
        h.step();
    }

    fn click(h: &mut Harness<'static, Option<Gui>>, label: &str) {
        h.get_by_label(label).click();
        settle(h);
    }

    fn change_disk(h: &mut Harness<'static, Option<Gui>>) {
        gui(h).emu.ask(|e| {
            let d = &mut e.m.as_mut().unwrap().board.fdc.disks[0];
            let d = d.as_mut().unwrap();
            d.data[0] = 0x42;
            d.dirty = true;
        });
        settle(h);
    }

    fn in_drive(h: &mut Harness<'static, Option<Gui>>, s: Slot) -> bool {
        gui(h).emu.fresh_status().disks[s.index()].is_some()
    }

    #[test]
    fn icon_loads() {
        let i = icon();
        assert_eq!((i.width, i.height), (256, 256));
        assert_eq!(i.rgba[3], 0); // Clear in the corner
    }

    #[test]
    fn menus_control_the_machine() {
        let f = Folder::new("menus");
        let mut h = window(f.args());
        assert!(gui(&mut h).emu.fresh_status().running);
        click(&mut h, "Machine");
        assert!(gui(&mut h).shared.ui_keys.load(Relaxed));
        click(&mut h, "Pause Ctrl+Alt+P");
        assert!(gui(&mut h).emu.fresh_status().paused);
        assert!(!gui(&mut h).shared.ui_keys.load(Relaxed));
        click(&mut h, "View");
        click(&mut h, "Amber monitor");
        let m = gui(&mut h)
            .emu
            .ask(|e| e.m.as_ref().unwrap().board.video.monitor);
        assert_eq!(m, Monitor::Amber);
    }

    #[test]
    fn unsaved_changes_are_not_lost_unasked() {
        let f = Folder::new("unsaved");
        let mut h = window(f.args());
        change_disk(&mut h);
        gui(&mut h).request(Action::Eject(Slot::Floppy(0)));
        settle(&mut h);
        h.get_by_label("Unsaved changes");
        assert!(in_drive(&mut h, Slot::Floppy(0)));
        click(&mut h, "Cancel");
        assert!(in_drive(&mut h, Slot::Floppy(0)));

        // Quitting asks as well, and saving everything lets it go on.
        gui(&mut h).request(Action::Quit);
        settle(&mut h);
        assert!(!gui(&mut h).quitting);
        let p = f.0.join("copy.img");
        gui(&mut h).save_to(Slot::Floppy(0), p.clone());
        settle(&mut h);
        assert!(gui(&mut h).quitting);
        assert_eq!(std::fs::read(p).unwrap()[0], 0x42);
        assert_eq!(std::fs::read(f.0.join("a.img")).unwrap()[0], 0);
    }

    #[test]
    fn changes_are_saved_when_asked_to() {
        let f = Folder::new("saved");
        let mut a = f.args();
        a.write = true;
        let mut h = window(a);
        change_disk(&mut h);
        gui(&mut h).request(Action::Eject(Slot::Floppy(0)));
        assert!(!in_drive(&mut h, Slot::Floppy(0)));
        assert_eq!(std::fs::read(f.0.join("a.img")).unwrap()[0], 0x42);
    }

    #[test]
    fn closing_saves_changes() {
        let f = Folder::new("closing");
        let mut a = f.args();
        a.write = true;
        let mut h = window(a);
        change_disk(&mut h);
        drop(h);
        assert_eq!(std::fs::read(f.0.join("a.img")).unwrap()[0], 0x42);
    }

    #[test]
    fn failed_saving_keeps_the_disk() {
        let f = Folder::new("failed");
        let mut a = f.args();
        a.write = true;
        let mut h = window(a);
        // A folder in the file's place cannot be written.
        std::fs::remove_file(f.0.join("a.img")).unwrap();
        std::fs::create_dir(f.0.join("a.img")).unwrap();
        change_disk(&mut h);
        gui(&mut h).request(Action::Eject(Slot::Floppy(0)));
        settle(&mut h);
        assert!(in_drive(&mut h, Slot::Floppy(0)));
        h.get_by_label("Unsaved changes");
        // Only the user can decide to lose them.
        click(&mut h, "Discard the changes");
        assert!(!in_drive(&mut h, Slot::Floppy(0)));
    }

    #[test]
    fn files_are_added_to_a_disk() {
        let f = Folder::new("files");
        let mut h = window(f.args());
        let p = f.0.join("note.txt");
        std::fs::write(&p, "one").unwrap();
        let find = |h: &mut Harness<'static, Option<Gui>>, text: &'static [u8]| {
            gui(h).emu.ask(move |e| {
                let d = &e.m.as_ref().unwrap().board.fdc.disks[1];
                let d = &d.as_ref().unwrap().data;
                d.windows(text.len()).any(|w| w == text)
            })
        };
        // An empty drive gets a new disk, which is not lost unasked.
        gui(&mut h).add_files(1, vec![p.clone()], false);
        assert!(gui(&mut h).note.is_some());
        assert!(find(&mut h, b"NOTE    TXT"));
        assert!(find(&mut h, b"one\0"));
        let st = gui(&mut h).emu.fresh_status();
        assert!(st.disks[1].as_ref().unwrap().unsaved);

        std::fs::write(&p, "two").unwrap();
        gui(&mut h).add_files(1, vec![p.clone()], false);
        settle(&mut h);
        click(&mut h, "Cancel");
        assert!(!find(&mut h, b"two\0"));
        gui(&mut h).add_files(1, vec![p.clone()], false);
        settle(&mut h);
        click(&mut h, "Replace");
        assert!(find(&mut h, b"two\0"));

        // Changed names are shown.
        let long = f.0.join("a long name.txt");
        std::fs::write(&long, "x").unwrap();
        gui(&mut h).add_files(1, vec![long], false);
        assert!(matches!(
            gui(&mut h).dialogs.pop(),
            Some(Dialog::Message(_))
        ));

        // Folders and protected disks are refused.
        gui(&mut h).add_files(1, vec![f.0.clone()], false);
        assert!(gui(&mut h).dialogs.pop().is_some());
        gui(&mut h).emu.send(|e| e.protect(Slot::Floppy(1), true));
        gui(&mut h).add_files(1, vec![p], true);
        assert!(gui(&mut h).dialogs.pop().is_some());
    }

    #[test]
    fn hard_disks_and_settings_restart_the_machine() {
        let f = Folder::new("restart");
        let mut h = window(f.args());
        gui(&mut h).request(Action::Blank(Slot::Hard(0), 5_326_848));
        settle(&mut h);
        assert!(!in_drive(&mut h, Slot::Hard(0)));
        click(&mut h, "Restart");
        assert!(in_drive(&mut h, Slot::Hard(0)));

        change_disk(&mut h);
        let mut d = Draft {
            cfg: gui(&mut h).args.cfg,
            loopback: true,
            bios: gui(&mut h).args.bios.clone(),
        };
        d.cfg.ram_kb = 256;
        gui(&mut h).apply(d.clone());
        let g = gui(&mut h);
        let (ram, plug, kept) = g.emu.ask(|e| {
            let b = &e.m.as_ref().unwrap().board;
            let kept = b.fdc.disks[0].as_ref().map(|d| (d.data[0], d.dirty));
            (b.ram.len(), b.serial_loopback, kept)
        });
        assert_eq!((ram, plug, kept), (256 << 10, true, Some((0x42, true))));

        // A wrong ROM changes nothing.
        d.cfg.ram_kb = 512;
        d.bios = Some(f.0.join("a.img"));
        g.apply(d);
        assert!(matches!(g.dialogs.last(), Some(Dialog::Message(_))));
        assert_eq!(g.args.cfg.ram_kb, 256);
        assert_eq!(
            g.emu.ask(|e| e.m.as_ref().unwrap().board.ram.len()),
            256 << 10
        );
    }

    #[test]
    fn wrong_files_are_refused() {
        let f = Folder::new("wrong");
        let mut h = window(f.args());
        let p = f.0.join("boot.rom");
        gui(&mut h).request(Action::Insert(Slot::Floppy(1), p.clone()));
        settle(&mut h);
        assert!(!in_drive(&mut h, Slot::Floppy(1)));
        assert!(read_image(Slot::Hard(0), &p).is_err());
        assert!(read_image(Slot::Floppy(0), &f.0.join("none")).is_err());
    }

    #[test]
    fn without_a_rom_it_asks_for_one() {
        let mut a = crate::parse([]).unwrap();
        a.bios = Some("/nowhere/boot.rom".into());
        let mut h = window(a);
        click(&mut h, "OK");
        h.get_by_label("Choose the boot ROM...");
    }

    #[test]
    fn keys_reach_the_machine() {
        let f = Folder::new("keys");
        let mut h = window(f.args());
        let g = gui(&mut h);
        let shared = g.shared.clone();
        let mut r = Router::new(shared.clone(), g.emu.jobs());
        g.emu.ask(|e| e.m.as_mut().unwrap().board.kbd.enable(true));
        let caps = |g: &Gui| g.emu.fresh_status().caps;
        assert!(!r.key(K::CapsLock, true, false));
        assert!(caps(g));
        r.key(K::CapsLock, false, false);
        // Keys are for an open menu.
        shared.ui_keys.store(true, Relaxed);
        assert!(r.key(K::CapsLock, true, false));
        assert!(caps(g));
        shared.ui_keys.store(false, Relaxed);
        // Two thirds of a count each, and none lost.
        for _ in 0..30 {
            r.motion(1.0, 0.0);
        }
        r.button(MouseButton::Left, true);
        g.paste("dir\n€");
        assert!(g.emu.ask(|e| e.typing.len()) > 0);
        assert!(g.note.is_some());
    }
}
