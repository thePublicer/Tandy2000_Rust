//! Keyboard and mouse, taken from the window system before the menus see
//! them: egui does not know the keypad, the lock keys or left from right.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use eframe::{egui, EframeWinitApplication, UserEvent};
use tandy2000::kbd::{Key, EXT};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, MouseButton, StartCause, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{KeyCode as K, ModifiersState, PhysicalKey};
use winit::window::WindowId;

use crate::emu::Emu;

type Job = Box<dyn FnOnce(&mut Emu) + Send>;

/// Host key to PS/2 scan code set 2, which the machine's keyboard takes.
/// Apple's F13 to F15 sit where PRINT, HOLD and BREAK are on others.
fn map(k: K) -> Option<Key> {
    Some(match k {
        K::KeyA => 0x1C,
        K::KeyB => 0x32,
        K::KeyC => 0x21,
        K::KeyD => 0x23,
        K::KeyE => 0x24,
        K::KeyF => 0x2B,
        K::KeyG => 0x34,
        K::KeyH => 0x33,
        K::KeyI => 0x43,
        K::KeyJ => 0x3B,
        K::KeyK => 0x42,
        K::KeyL => 0x4B,
        K::KeyM => 0x3A,
        K::KeyN => 0x31,
        K::KeyO => 0x44,
        K::KeyP => 0x4D,
        K::KeyQ => 0x15,
        K::KeyR => 0x2D,
        K::KeyS => 0x1B,
        K::KeyT => 0x2C,
        K::KeyU => 0x3C,
        K::KeyV => 0x2A,
        K::KeyW => 0x1D,
        K::KeyX => 0x22,
        K::KeyY => 0x35,
        K::KeyZ => 0x1A,
        K::Digit0 => 0x45,
        K::Digit1 => 0x16,
        K::Digit2 => 0x1E,
        K::Digit3 => 0x26,
        K::Digit4 => 0x25,
        K::Digit5 => 0x2E,
        K::Digit6 => 0x36,
        K::Digit7 => 0x3D,
        K::Digit8 => 0x3E,
        K::Digit9 => 0x46,
        K::Minus => 0x4E,
        K::Equal | K::NumpadEqual => 0x55,
        K::BracketLeft => 0x54,
        K::BracketRight => 0x5B,
        K::Semicolon => 0x4C,
        K::Quote => 0x52,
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
        K::ScrollLock | K::F14 => 0x7E,
        K::ShiftLeft => 0x12,
        K::ShiftRight => 0x59,
        K::ControlLeft => 0x14,
        K::ControlRight => EXT | 0x14,
        K::AltLeft => 0x11,
        K::AltRight => EXT | 0x11,
        K::Pause | K::F15 => EXT | 0x77,
        K::ArrowUp => EXT | 0x75,
        K::ArrowDown => EXT | 0x72,
        K::ArrowLeft => EXT | 0x6B,
        K::ArrowRight => EXT | 0x74,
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
        K::PrintScreen | K::F13 => EXT | 0x7C,
        K::Numpad0 => 0x70,
        K::Numpad1 => 0x69,
        K::Numpad2 => 0x72,
        K::Numpad3 => 0x7A,
        K::Numpad4 => 0x6B,
        K::Numpad5 => 0x73,
        K::Numpad6 => 0x74,
        K::Numpad7 => 0x6C,
        K::Numpad8 => 0x75,
        K::Numpad9 => 0x7D,
        K::NumpadDecimal => 0x71,
        K::NumpadDivide => EXT | 0x4A,
        K::NumpadMultiply => 0x7C,
        K::NumpadSubtract => 0x7B,
        K::NumpadAdd => 0x79,
        K::NumpadEnter => EXT | 0x5A,
        _ => return None,
    })
}

/// Shortcuts of the window itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hot {
    Mouse,
    Reset,
    Pause,
    Screenshot,
    Monitor,
    FullScreen,
    Louder,
    Quieter,
    Paste,
    Quit,
}

/// Shared between the event loop and the window's contents.
#[derive(Default)]
pub struct Shared {
    /// A menu or dialog is open: keys are for it.
    pub ui_keys: AtomicBool,
    /// The mouse belongs to the machine.
    pub captured: AtomicBool,
    pub hot: Mutex<Vec<Hot>>,
    pub ctx: Mutex<Option<egui::Context>>,
}

/// What to do with keys and the mouse. Apart from the event loop for tests.
pub struct Router {
    pub shared: Arc<Shared>,
    tx: Sender<Job>,
    mods: ModifiersState,
    /// Keys the machine holds down.
    held: Vec<(K, Key)>,
    moved: (f64, f64),
    buttons: u8,
}

impl Router {
    pub fn new(shared: Arc<Shared>, tx: Sender<Job>) -> Router {
        Router {
            shared,
            tx,
            mods: ModifiersState::empty(),
            held: Vec::new(),
            moved: (0.0, 0.0),
            buttons: 0,
        }
    }

    fn send(&self, f: impl FnOnce(&mut Emu) + Send + 'static) {
        let _ = self.tx.send(Box::new(f));
    }

    fn shortcut(&self, k: K) -> Option<Hot> {
        if self.mods.super_key() && cfg!(target_os = "macos") {
            return match k {
                K::KeyV => Some(Hot::Paste),
                K::KeyQ | K::KeyW => Some(Hot::Quit),
                _ => None,
            };
        }
        if !(self.mods.control_key() && self.mods.alt_key()) {
            return None;
        }
        Some(match k {
            K::KeyG => Hot::Mouse,
            K::KeyR => Hot::Reset,
            K::KeyP => Hot::Pause,
            K::KeyS => Hot::Screenshot,
            K::KeyM => Hot::Monitor,
            K::KeyF => Hot::FullScreen,
            K::ArrowUp => Hot::Louder,
            K::ArrowDown => Hot::Quieter,
            _ => return None,
        })
    }

    /// A key went down or up. Returns whether the menus get it.
    pub fn key(&mut self, k: K, press: bool, repeat: bool) -> bool {
        let ui = self.shared.ui_keys.load(Relaxed);
        if !press {
            if let Some(i) = self.held.iter().position(|h| h.0 == k) {
                let (_, c) = self.held.swap_remove(i);
                self.send(move |e| e.key(c, false));
            }
            return ui;
        }
        if repeat {
            return ui; // The Tandy's keyboard repeats by itself.
        }
        if let Some(h) = self.shortcut(k) {
            // Command+V in a dialog is the dialog's.
            if ui && h == Hot::Paste {
                return true;
            }
            self.shared.hot.lock().unwrap().push(h);
            return false;
        }
        if ui {
            return true;
        }
        // Command and Windows key combinations are the host's.
        if let (Some(c), false) = (map(k), self.mods.super_key()) {
            if !self.held.iter().any(|h| h.0 == k) {
                self.held.push((k, c));
            }
            self.send(move |e| e.key(c, true));
        }
        false
    }

    /// The window lost the keyboard, and will not hear of releases.
    fn release_all(&mut self) {
        for (_, c) in std::mem::take(&mut self.held) {
            self.send(move |e| e.key(c, false));
        }
        self.mods = ModifiersState::empty();
        self.shared.captured.store(false, Relaxed);
        self.buttons = 0;
        self.mouse(0, 0);
    }

    fn mouse(&self, dx: i16, dy: i16) {
        let b = self.buttons;
        self.send(move |e| {
            if let Some(m) = &mut e.m {
                m.board.clkmouse.mouse(dx, dy, b);
            }
        });
    }

    pub fn motion(&mut self, dx: f64, dy: f64) {
        // Two counts for three points of the host's pointer.
        self.moved.0 += dx * 2.0 / 3.0;
        self.moved.1 += dy * 2.0 / 3.0;
        let (x, y) = (self.moved.0.trunc(), self.moved.1.trunc());
        self.moved = (self.moved.0 - x, self.moved.1 - y);
        if (x, y) != (0.0, 0.0) {
            self.mouse(x as i16, y as i16);
        }
    }

    pub fn button(&mut self, b: MouseButton, press: bool) {
        let bit = match b {
            MouseButton::Left => 1,
            MouseButton::Right => 2,
            MouseButton::Middle => 4,
            _ => return,
        };
        self.buttons = if press {
            self.buttons | bit
        } else {
            self.buttons & !bit
        };
        self.mouse(0, 0);
    }

    /// Returns whether the menus get the event.
    fn event(&mut self, e: &WindowEvent) -> bool {
        let captured = self.shared.captured.load(Relaxed);
        match e {
            WindowEvent::KeyboardInput {
                event,
                is_synthetic,
                ..
            } => match event.physical_key {
                // Made up for keys already down when the window gets focus.
                _ if *is_synthetic && event.state == ElementState::Pressed => false,
                PhysicalKey::Code(k) => {
                    self.key(k, event.state == ElementState::Pressed, event.repeat)
                }
                _ => self.shared.ui_keys.load(Relaxed),
            },
            WindowEvent::ModifiersChanged(m) => {
                self.mods = m.state();
                true
            }
            WindowEvent::Focused(false) => {
                self.release_all();
                true
            }
            WindowEvent::MouseInput { state, button, .. } if captured => {
                self.button(*button, *state == ElementState::Pressed);
                false
            }
            WindowEvent::CursorMoved { .. } | WindowEvent::MouseWheel { .. } if captured => false,
            _ => true,
        }
    }
}

/// eframe's event loop with the [`Router`] in front of it.
pub struct Shell<'a> {
    pub inner: EframeWinitApplication<'a>,
    pub router: Router,
}

impl ApplicationHandler<UserEvent> for Shell<'_> {
    fn resumed(&mut self, l: &ActiveEventLoop) {
        self.inner.resumed(l);
    }

    fn window_event(&mut self, l: &ActiveEventLoop, id: WindowId, e: WindowEvent) {
        if self.router.event(&e) {
            self.inner.window_event(l, id, e);
        } else if let Some(c) = &*self.router.shared.ctx.lock().unwrap() {
            c.request_repaint();
        }
    }

    fn device_event(&mut self, l: &ActiveEventLoop, id: DeviceId, e: DeviceEvent) {
        if let DeviceEvent::MouseMotion { delta } = e {
            if self.router.shared.captured.load(Relaxed) {
                self.router.motion(delta.0, delta.1);
                return;
            }
        }
        self.inner.device_event(l, id, e);
    }

    fn new_events(&mut self, l: &ActiveEventLoop, c: StartCause) {
        self.inner.new_events(l, c);
    }

    fn user_event(&mut self, l: &ActiveEventLoop, e: UserEvent) {
        self.inner.user_event(l, e);
    }

    fn about_to_wait(&mut self, l: &ActiveEventLoop) {
        self.inner.about_to_wait(l);
    }

    fn suspended(&mut self, l: &ActiveEventLoop) {
        self.inner.suspended(l);
    }

    fn exiting(&mut self, l: &ActiveEventLoop) {
        self.inner.exiting(l);
    }

    fn memory_warning(&mut self, l: &ActiveEventLoop) {
        self.inner.memory_warning(l);
    }
}

/// The host's Caps Lock. winit does not report that key on macOS.
#[cfg(target_os = "macos")]
pub fn host_caps() -> Option<bool> {
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventSourceFlagsState(state: i32) -> u64;
    }
    // kCGEventSourceStateCombinedSessionState, kCGEventFlagMaskAlphaShift.
    // SAFETY: takes and returns plain numbers.
    Some(unsafe { CGEventSourceFlagsState(0) } & 0x10000 != 0)
}

#[cfg(not(target_os = "macos"))]
pub fn host_caps() -> Option<bool> {
    None
}
