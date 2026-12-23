//! Tandy 2000 emulator: command line, headless runs, and the window.

#[cfg(feature = "window")]
mod emu;
#[cfg(feature = "window")]
mod fat;
#[cfg(feature = "window")]
mod gui;
#[cfg(feature = "window")]
mod input;
mod keys;
#[cfg(feature = "window")]
mod settings;
#[cfg(feature = "audio")]
mod sound;
mod wav;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use tandy2000::disk::Disk;
use tandy2000::hdc::HardDisk;
use tandy2000::video::Monitor;
use tandy2000::{Config, Machine};

const USAGE: &str = "\
Tandy 2000 / 2000HD emulator

Usage: tandy2000 [options] [floppy A image] [floppy B image]

Machine:
  --bios FILE          Boot ROM, 8 KB interleaved (default: roms/boot.rom)
  --ram KB             128, 256, 384, 512, 640, 768 or 896 (default: 768)
  --no-hires           No Hi-Res graphics board (monochrome main board only)
  --no-hdc             No hard disk controller
  --monitor NAME       color, green, amber or vm1
  --serial-loopback    Loopback plug on the serial port

Disks (raw sectors or ImageDisk .IMD):
  --fdd0 FILE, --fdd1 FILE   Floppy drives A and B
  --hdd FILE, --hdd2 FILE    Hard disks, raw images of 5 to 30 MB
  --real-floppy        Floppy drives at their real speed
  --write              Save changes to raw images (default: discard them)

Headless:
  --headless           No window: run --frames, as fast as possible
  --frames N           Frames to run (default: 600)
  --screenshot FILE    Save the last frame as PNG
  --shot-frames N,N    ... and these, as FILE_f<N>.png
  --keys F:KEY,...     Press keys at frames; +KEY holds, -KEY releases
  --type [F:]TEXT      Type TEXT from frame F (default 0); \\n is ENTER,
                       \\pN waits N frames, \\<f1> is a named key
  --mouse F:DX:DY:B,...  Move the mouse (B: 1 left, 2 right, 4 middle)
  --reset-at N         Press reset at frame N
  --swap-fdd0 F:FILE   Change the disk in drive A at frame F
  --wav FILE           Save the sound

Output and logs:
  --printer FILE       Save what is printed
  --log-io             I/O cycles on standard output
  --log-fdc            Floppy commands on standard error
  --log-speed          Window: speed and gaps in the sound, once a second

Window (everything is in its menus; without options it starts as last left):
  --mute, --volume N   Sound off, or N percent
  --square             Square dots instead of the 4:3 shape of a monitor
  Ctrl+Alt with G mouse, R reset, P pause, S screenshot, M monitor,
  F full screen, Up/Down volume. HOLD is Scroll Lock.
";

#[derive(Clone, Default)]
pub struct Args {
    bios: Option<PathBuf>,
    cfg: Config,
    fdd: [Option<PathBuf>; 2],
    hdd: [Option<PathBuf>; 2],
    real_floppy: bool,
    write: bool,
    loopback: bool,
    headless: bool,
    frames: u64,
    screenshot: Option<PathBuf>,
    shots: Vec<u64>,
    keys: Vec<keys::Event>,
    mouse: Vec<(u64, i16, i16, u8)>,
    reset_at: Option<u64>,
    swap: Option<(u64, PathBuf)>,
    wav: Option<PathBuf>,
    printer: Option<PathBuf>,
    log_io: bool,
    log_fdc: bool,
    mute: bool,
    volume: u32,
    square: bool,
    log_speed: bool,
}

fn parse(args: impl IntoIterator<Item = String>) -> Result<Args, String> {
    let mut a = Args {
        frames: 600,
        volume: 100,
        ..Args::default()
    };
    let mut it = args.into_iter();
    let mut drive = 0;
    while let Some(arg) = it.next() {
        let mut val = || it.next().ok_or(format!("{arg} needs a value"));
        fn num<T: std::str::FromStr>(s: String) -> Result<T, String> {
            s.parse().map_err(|_| format!("bad number '{s}'"))
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            "--bios" => a.bios = Some(val()?.into()),
            "--ram" => {
                a.cfg.ram_kb = num(val()?)?;
                if !(128..=896).contains(&a.cfg.ram_kb) || !a.cfg.ram_kb.is_multiple_of(128) {
                    return Err("--ram must be 128 to 896 in steps of 128".into());
                }
            }
            "--no-hires" => a.cfg.hires = false,
            "--no-hdc" => a.cfg.hdc = false,
            "--monitor" => {
                a.cfg.monitor = match val()?.as_str() {
                    "color" => Monitor::Color,
                    "green" => Monitor::Green,
                    "amber" => Monitor::Amber,
                    "vm1" => Monitor::Vm1,
                    m => return Err(format!("unknown monitor '{m}'")),
                }
            }
            "--serial-loopback" => a.loopback = true,
            "--fdd0" => a.fdd[0] = Some(val()?.into()),
            "--fdd1" => a.fdd[1] = Some(val()?.into()),
            "--hdd" => a.hdd[0] = Some(val()?.into()),
            "--hdd2" => a.hdd[1] = Some(val()?.into()),
            "--real-floppy" => a.real_floppy = true,
            "--write" => a.write = true,
            "--headless" => a.headless = true,
            "--frames" => a.frames = num(val()?)?,
            "--screenshot" => a.screenshot = Some(val()?.into()),
            "--shot-frames" => {
                for f in val()?.split(',') {
                    a.shots.push(num(f.into())?);
                }
            }
            "--keys" => a.keys.extend(keys::script(&val()?)?),
            "--type" => {
                let v = val()?;
                let (at, text) = match v.split_once(':') {
                    Some((f, t)) if f.parse::<u64>().is_ok() => (f.parse().unwrap(), t),
                    _ => (0, v.as_str()),
                };
                a.keys.extend(keys::typed(at, text)?);
            }
            "--mouse" => {
                for e in val()?.split(',') {
                    let v: Vec<i32> = e.split(':').filter_map(|n| n.parse().ok()).collect();
                    let [f, x, y, b] = v[..] else {
                        return Err(format!("bad mouse event '{e}'"));
                    };
                    a.mouse.push((f as u64, x as i16, y as i16, b as u8));
                }
            }
            "--reset-at" => a.reset_at = Some(num(val()?)?),
            "--swap-fdd0" => {
                let v = val()?;
                let (f, p) = v.split_once(':').ok_or("--swap-fdd0 needs F:FILE")?;
                a.swap = Some((num(f.into())?, p.into()));
            }
            "--wav" => a.wav = Some(val()?.into()),
            "--printer" => a.printer = Some(val()?.into()),
            "--log-io" => a.log_io = true,
            "--log-fdc" => a.log_fdc = true,
            "--mute" => a.mute = true,
            "--volume" => a.volume = num::<u32>(val()?)?.min(100),
            "--square" => a.square = true,
            "--log-speed" => a.log_speed = true,
            s if s.starts_with('-') => return Err(format!("unknown option {s} (see --help)")),
            _ if drive < 2 => {
                a.fdd[drive] = Some(arg.into());
                drive += 1;
            }
            _ => return Err("more than two floppy images".into()),
        }
    }
    a.keys.sort_by_key(|e| e.frame);
    Ok(a)
}

fn read(p: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn load_floppy(p: &Path) -> Result<Disk, String> {
    let d = Disk::from_bytes(read(p)?);
    println!(
        "{}: {} cylinders, {} head(s), {} sectors",
        p.display(),
        d.cyls,
        d.heads,
        d.spt
    );
    Ok(d)
}

/// The boot ROM's file: the one named, or one in the usual places.
fn find_rom(a: &Args) -> Option<PathBuf> {
    a.bios.clone().or_else(|| {
        ["roms/boot.rom", "../roms/boot.rom", "boot.rom"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.exists())
    })
}

/// Set the battery clock to the host's time.
#[cfg(feature = "window")]
fn set_clock(m: &mut Machine) {
    use chrono::{Datelike, Timelike};
    let t = chrono::Local::now();
    let now = m.board.now;
    m.board.clkmouse.set_clock(
        t.month() as u8,
        t.day() as u8,
        t.hour() as u8,
        t.minute() as u8,
        t.second() as u8,
        now,
    );
}

/// The machine for a headless run.
fn build(a: &Args) -> Result<Machine, String> {
    let rom = find_rom(a)
        .ok_or("no boot ROM: put it at roms/boot.rom or use --bios (see roms/README.md)")?;
    let mut m = Machine::new(a.cfg, &read(&rom)?).map_err(|e| e.to_string())?;
    let b = &mut m.board;
    for d in 0..2 {
        if let Some(p) = &a.fdd[d] {
            b.fdc.mount(d, Some(load_floppy(p)?));
        }
        if let Some(p) = &a.hdd[d] {
            let h = HardDisk::new(read(p)?);
            println!("{}: {} cylinders, {} heads", p.display(), h.cyls, h.heads);
            b.hdc.disks[d] = Some(h);
        }
    }
    b.fdc.fast = !a.real_floppy;
    b.fdc.log = a.log_fdc;
    if a.log_io {
        b.log_io = Some(Box::new(std::io::BufWriter::new(std::io::stdout())));
    }
    if a.loopback {
        b.serial_loopback = true;
        m.reset();
    }
    // Runs always start at the same time.
    m.board.clkmouse.set_clock(1, 1, 0, 0, 0, 0);
    Ok(m)
}

fn save_png(m: &Machine, p: &Path) -> Result<(), String> {
    let v = &m.board.video;
    write_png(&v.fb, v.width, v.height, p)?;
    println!("Screenshot: {}", p.display());
    Ok(())
}

fn write_png(fb: &[u32], width: usize, height: usize, p: &Path) -> Result<(), String> {
    let f = std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut e = png::Encoder::new(std::io::BufWriter::new(f), width as u32, height as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    let data: Vec<u8> = fb
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    e.write_header()
        .and_then(|mut w| w.write_image_data(&data))
        .map_err(|e| format!("{}: {e}", p.display()))
}

/// Save what was printed, and with --write the changed disk images.
fn save_all(a: &Args, m: &mut Machine) -> Result<(), String> {
    let put =
        |p: &Path, d: &[u8]| std::fs::write(p, d).map_err(|e| format!("{}: {e}", p.display()));
    if let Some(p) = &a.printer {
        if !m.board.printer.out.is_empty() {
            put(p, &m.board.printer.out)?;
        }
    }
    if !a.write {
        return Ok(());
    }
    for d in 0..2 {
        if let (Some(p), Some(h)) = (&a.hdd[d], m.board.hdc.disks[d].as_mut()) {
            if h.dirty {
                put(p, &h.data)?;
                h.dirty = false;
            }
        }
        // A disk swapped in with --swap-fdd0 is not the one named here.
        let swapped = d == 0 && a.swap.is_some();
        if let (Some(p), Some(f)) = (&a.fdd[d], m.board.fdc.disks[d].as_mut()) {
            if f.dirty && !f.imd && !swapped {
                put(p, &f.data)?;
                f.dirty = false;
            } else if f.dirty {
                eprintln!("{}: changes were not saved", p.display());
            }
        }
    }
    Ok(())
}

fn headless(a: &Args, m: &mut Machine) -> Result<(), String> {
    let rate = 48_000;
    m.set_audio_rate(rate);
    let mut wav = match &a.wav {
        Some(p) => Some(wav::WavWriter::create(p, rate).map_err(|e| e.to_string())?),
        None => None,
    };
    let start = std::time::Instant::now();
    let mut keys = a.keys.iter().peekable();
    let mut mouse = a.mouse.iter().peekable();
    for frame in 0..=a.frames {
        // `frame` frames are complete.
        if let Some(p) = &a.screenshot {
            if a.shots.contains(&frame) {
                let stem = p.with_extension("");
                save_png(
                    m,
                    &PathBuf::from(format!("{}_f{frame}.png", stem.display())),
                )?;
            }
        }
        if frame == a.frames {
            break;
        }
        while let Some(e) = keys.next_if(|e| e.frame <= frame) {
            m.key(e.key, e.press);
        }
        while let Some(&(_, x, y, b)) = mouse.next_if(|e| e.0 <= frame) {
            m.board.clkmouse.mouse(x, y, b);
        }
        if a.reset_at == Some(frame) {
            m.reset();
        }
        if let Some((f, p)) = &a.swap {
            if *f == frame {
                let d = load_floppy(p)?;
                m.board.fdc.mount(0, Some(d));
            }
        }
        m.run_frame();
        if let Some(w) = &mut wav {
            let s: Vec<[i16; 2]> = m.board.audio.iter().map(|&s| [s, s]).collect();
            w.write(&s).map_err(|e| e.to_string())?;
        }
        m.board.audio.clear();
    }
    if let Some(w) = wav {
        w.finish().map_err(|e| e.to_string())?;
    }
    if let Some(p) = &a.screenshot {
        save_png(m, p)?;
    }
    let emulated = m.board.now as f64 / 56e6;
    let real = start.elapsed().as_secs_f64();
    println!(
        "{} frames, {emulated:.2} s emulated in {real:.2} s ({:.0}x), {}",
        a.frames,
        emulated / real,
        m.chip.cpu.state()
    );
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = parse(args.iter().cloned())?;
    if a.headless {
        let mut m = build(&a)?;
        headless(&a, &mut m)?;
        return save_all(&a, &mut m);
    }
    #[cfg(feature = "window")]
    return if args.is_empty() {
        let (a, problem) = settings::load();
        gui::run(a, true, problem)
    } else {
        gui::run(a, false, None)
    };
    #[cfg(not(feature = "window"))]
    Err("built without a window: use --headless".into())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("tandy2000: {e}");
            ExitCode::FAILURE
        }
    }
}
