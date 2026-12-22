//! Real-time window (minifb): picture, keyboard, mouse, sound and pacing.

use std::time::{Duration, Instant};

use minifb::{Key as K, MouseButton, MouseMode, Scale, ScaleMode, Window, WindowOptions};
use tandy2000::kbd::{Key, EXT};
use tandy2000::time::HZ;
use tandy2000::video::Monitor;
use tandy2000::Machine;

use crate::{save_all, save_png, Args};

fn map(k: K) -> Option<Key> {
    Some(match k {
        K::A => 0x1C,
        K::B => 0x32,
        K::C => 0x21,
        K::D => 0x23,
        K::E => 0x24,
        K::F => 0x2B,
        K::G => 0x34,
        K::H => 0x33,
        K::I => 0x43,
        K::J => 0x3B,
        K::K => 0x42,
        K::L => 0x4B,
        K::M => 0x3A,
        K::N => 0x31,
        K::O => 0x44,
        K::P => 0x4D,
        K::Q => 0x15,
        K::R => 0x2D,
        K::S => 0x1B,
        K::T => 0x2C,
        K::U => 0x3C,
        K::V => 0x2A,
        K::W => 0x1D,
        K::X => 0x22,
        K::Y => 0x35,
        K::Z => 0x1A,
        K::Key0 => 0x45,
        K::Key1 => 0x16,
        K::Key2 => 0x1E,
        K::Key3 => 0x26,
        K::Key4 => 0x25,
        K::Key5 => 0x2E,
        K::Key6 => 0x36,
        K::Key7 => 0x3D,
        K::Key8 => 0x3E,
        K::Key9 => 0x46,
        K::Minus => 0x4E,
        K::Equal => 0x55,
        K::LeftBracket => 0x54,
        K::RightBracket => 0x5B,
        K::Semicolon => 0x4C,
        K::Apostrophe => 0x52,
        K::Comma => 0x41,
        K::Period => 0x49,
        K::Slash => 0x4A,
        K::Backslash => 0x5D,
        K::Backquote => 0x0E,
        K::Space => 0x29,
        K::Enter => 0x5A,
        K::Tab => 0x0D,
        K::Backspace => 0x66,
        K::Escape => 0x76,
        K::CapsLock => 0x58,
        K::NumLock => 0x77,
        K::ScrollLock => 0x7E,
        K::LeftShift => 0x12,
        K::RightShift => 0x59,
        K::LeftCtrl => 0x14,
        K::RightCtrl => EXT | 0x14,
        K::LeftAlt => 0x11,
        K::RightAlt => EXT | 0x11,
        K::Pause => EXT | 0x77,
        K::Up => EXT | 0x75,
        K::Down => EXT | 0x72,
        K::Left => EXT | 0x6B,
        K::Right => EXT | 0x74,
        K::Home => EXT | 0x6C,
        K::End => EXT | 0x69,
        K::Insert => EXT | 0x70,
        K::Delete => EXT | 0x71,
        K::PageUp => EXT | 0x7D,
        K::PageDown => EXT | 0x7A,
        K::F1 => 0x05,
        K::F2 => 0x06,
        K::F3 => 0x04,
        K::F4 => 0x0C,
        K::F5 => 0x03,
        K::F6 => 0x0B,
        K::F7 => 0x83,
        K::F8 => 0x0A,
        K::F9 => 0x01,
        K::F10 => 0x09,
        K::F11 => 0x78,
        K::F12 => 0x07,
        K::NumPad0 => 0x70,
        K::NumPad1 => 0x69,
        K::NumPad2 => 0x72,
        K::NumPad3 => 0x7A,
        K::NumPad4 => 0x6B,
        K::NumPad5 => 0x73,
        K::NumPad6 => 0x74,
        K::NumPad7 => 0x6C,
        K::NumPad8 => 0x75,
        K::NumPad9 => 0x7D,
        K::NumPadDot => 0x71,
        K::NumPadSlash => EXT | 0x4A,
        K::NumPadAsterisk => 0x7C,
        K::NumPadMinus => 0x7B,
        K::NumPadPlus => 0x79,
        K::NumPadEnter => EXT | 0x5A,
        _ => return None,
    })
}

/// The picture on a 4:3 screen: 640 x 400 is shown 480 lines high.
const W: usize = 960;
const H: usize = 720;

/// Scale the picture to the window's buffer. Columns are repeated; lines
/// are blended, so that all of them look equally high.
fn scale(m: &Machine, out: &mut [u32]) {
    let v = &m.board.video;
    if v.width == 0 || v.height == 0 {
        return out.fill(0);
    }
    for y in 0..H {
        // In 1/256 of a source line.
        let pos = y * v.height * 256 / H;
        let end = pos + v.height * 256 / H;
        let (a, b) = (pos / 256, (end.saturating_sub(1) / 256).min(v.height - 1));
        let (ra, rb) = (
            &v.fb[a * v.width..][..v.width],
            &v.fb[b * v.width..][..v.width],
        );
        let share = if a == b {
            0
        } else {
            ((end - b * 256) * 256 / (end - pos).max(1)) as u32
        };
        let row = &mut out[y * W..][..W];
        for (x, px) in row.iter_mut().enumerate() {
            let sx = x * v.width / W;
            let (p, q) = (ra[sx], rb[sx]);
            *px = if share == 0 || p == q {
                p
            } else {
                let mix = |mask: u32| {
                    ((p & mask) as u64 * (256 - share) as u64 + (q & mask) as u64 * share as u64)
                        / 256
                };
                (mix(0xFF00FF) as u32 & 0xFF00FF) | (mix(0x00FF00) as u32 & 0x00FF00)
            };
        }
    }
}

fn title(m: &Machine) -> String {
    let b = &m.board;
    let light = |on: bool, s: &str| if on { format!(" [{s}]") } else { String::new() };
    let hd = b.hdc.activity();
    format!(
        "Tandy 2000{}{}{}{}{}",
        light(b.fdc.light(0), "A"),
        light(b.fdc.light(1), "B"),
        light(hd.is_some(), "HD"),
        light(b.kbd.caps, "CAPS"),
        light(b.kbd.num, "NUM"),
    )
}

pub fn run(a: &Args, m: &mut Machine) -> Result<(), String> {
    let mut w = Window::new(
        "Tandy 2000",
        W,
        H,
        WindowOptions {
            resize: true,
            scale: Scale::X1,
            scale_mode: ScaleMode::AspectRatioStretch,
            ..WindowOptions::default()
        },
    )
    .map_err(|e| e.to_string())?;
    // The frame loop below paces itself.
    w.set_target_fps(0);

    #[cfg(feature = "audio")]
    let out = if a.mute {
        None
    } else {
        crate::sound::SoundOut::open()
            .map_err(|e| eprintln!("No sound: {e}"))
            .ok()
    };
    #[cfg(feature = "audio")]
    let sink = out.as_ref().map(|o| o.sink());
    #[cfg(feature = "audio")]
    if let Some(s) = &sink {
        m.set_audio_rate(s.rate);
    }

    #[cfg(feature = "audio")]
    let mut volume = 100u32;

    let mut buf = vec![0; W * H];
    let mut held: Vec<K> = Vec::new();
    let mut hot: Vec<K> = Vec::new();
    let mut shots = 0;
    let mut mouse: Option<(f32, f32)> = None;
    let mut grab = false;
    let mut acc = (0.0f32, 0.0f32);
    let mut buttons = 0;
    let mut next = Instant::now();
    let mut shown = String::new();
    let mut last_save = Instant::now();
    while w.is_open() {
        let keys = w.get_keys();
        let ctrl = keys.contains(&K::LeftCtrl) || keys.contains(&K::RightCtrl);
        let alt = keys.contains(&K::LeftAlt) || keys.contains(&K::RightAlt);
        let active = w.is_active();
        if !active {
            m.board.kbd.stop_repeat();
        }
        for &k in &keys {
            if held.contains(&k) || hot.contains(&k) || !active {
                continue;
            }
            if ctrl && alt {
                let used = match k {
                    K::Q => return Ok(()),
                    K::R => {
                        m.reset();
                        true
                    }
                    K::S => {
                        shots += 1;
                        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
                        let p = format!("tandy2000-{stamp}-{shots}.png");
                        if let Err(e) = save_png(m, p.as_ref()) {
                            eprintln!("{e}");
                        }
                        true
                    }
                    K::M => {
                        let next = match m.board.video.monitor {
                            Monitor::Color => Monitor::Green,
                            Monitor::Green => Monitor::Amber,
                            Monitor::Amber => Monitor::Vm1,
                            Monitor::Vm1 => Monitor::Color,
                        };
                        println!("Monitor: {next:?}");
                        m.board.video.set_monitor(next);
                        true
                    }
                    K::F => {
                        let f = &mut m.board.fdc.fast;
                        *f = !*f;
                        println!("Floppy speed: {}", if *f { "fast" } else { "real" });
                        true
                    }
                    #[cfg(feature = "audio")]
                    K::Up | K::Down => {
                        volume = match k {
                            K::Up => (volume + 10).min(100),
                            _ => volume.saturating_sub(10),
                        };
                        if let Some(o) = &out {
                            o.set_volume(volume);
                        }
                        println!("Volume: {volume}%");
                        true
                    }
                    K::G => {
                        grab = !grab;
                        w.set_cursor_visibility(!grab);
                        mouse = None;
                        true
                    }
                    _ => false,
                };
                if used {
                    hot.push(k);
                    continue;
                }
            }
            held.push(k);
            if let Some(c) = map(k) {
                m.key(c, true);
                // macOS reports CAPS LOCK as down for as long as it is on;
                // the Tandy's is a push button that toggles.
                if k == K::CapsLock {
                    m.key(c, false);
                }
            }
        }
        held.retain(|k| {
            let down = active && keys.contains(k);
            if !down {
                if let Some(c) = map(*k) {
                    if *k == K::CapsLock {
                        m.key(c, true);
                    }
                    m.key(c, false);
                }
            }
            down
        });
        hot.retain(|k| keys.contains(k));

        if grab {
            // Counts per host point: a 640-dot screen 960 points wide.
            if let Some(p) = w.get_unscaled_mouse_pos(MouseMode::Pass) {
                if let Some(o) = mouse {
                    acc.0 += (p.0 - o.0) * 2.0 / 3.0;
                    acc.1 += (p.1 - o.1) * 2.0 / 3.0;
                }
                mouse = Some(p);
            }
            let (dx, dy) = (acc.0.trunc(), acc.1.trunc());
            acc = (acc.0 - dx, acc.1 - dy);
            let b = w.get_mouse_down(MouseButton::Left) as u8
                | (w.get_mouse_down(MouseButton::Right) as u8) << 1
                | (w.get_mouse_down(MouseButton::Middle) as u8) << 2;
            if (dx, dy) != (0.0, 0.0) || b != buttons {
                m.board.clkmouse.mouse(dx as i16, dy as i16, b);
                buttons = b;
            }
        }

        let before = m.board.now;
        m.run_frame();
        let took = (m.board.now - before) as f64 / HZ as f64;

        scale(m, &mut buf);
        w.update_with_buffer(&buf, W, H)
            .map_err(|e| e.to_string())?;
        let t = title(m);
        if t != shown {
            w.set_title(&t);
            shown = t;
        }
        if last_save.elapsed() > Duration::from_secs(5) {
            last_save = Instant::now();
            if let Err(e) = save_all(a, m) {
                eprintln!("{e}");
            }
        }

        // Pace on the sound card when there is one: keep about 50 ms queued.
        #[cfg(feature = "audio")]
        if let Some(s) = &sink {
            let pcm: Vec<[i16; 2]> = m.board.audio.drain(..).map(|v| [v, v]).collect();
            s.push(&pcm);
            let goal = s.rate as usize / 20;
            let start = Instant::now();
            while s.queued() > goal && start.elapsed() < Duration::from_millis(100) {
                std::thread::sleep(Duration::from_millis(1));
            }
            continue;
        }
        m.board.audio.clear();
        next += Duration::from_secs_f64(took);
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else if now - next > Duration::from_millis(100) {
            next = now;
        }
    }
    Ok(())
}
