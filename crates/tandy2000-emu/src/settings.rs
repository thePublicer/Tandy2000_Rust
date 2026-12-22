//! Saved settings: a text file of command-line options, one per line.
//! `tandy2000` without options starts from it, and the window writes it.

use std::path::{Path, PathBuf};

use tandy2000::video::Monitor;

use crate::Args;

fn var(v: &str) -> Option<PathBuf> {
    std::env::var_os(v)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn home() -> Option<PathBuf> {
    var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
}

pub fn path() -> PathBuf {
    let base = if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support"))
    } else if cfg!(windows) {
        var("APPDATA")
    } else {
        var("XDG_CONFIG_HOME").or_else(|| home().map(|h| h.join(".config")))
    };
    base.unwrap_or_default().join("tandy2000/settings.txt")
}

/// Where screenshots go.
pub fn picture_dir() -> PathBuf {
    home()
        .map(|h| h.join("Pictures"))
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

fn split(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .flat_map(|l| match l.split_once(' ') {
            Some((o, v)) => vec![o.to_string(), v.trim().to_string()],
            None => vec![l.to_string()],
        })
        .collect()
}

/// The saved settings, or the usual ones and what is wrong with the file.
pub fn load() -> (Args, Option<String>) {
    let usual = || crate::parse([]).unwrap_or_default();
    let p = path();
    let bad = |e: String| {
        (
            usual(),
            Some(format!(
                "The saved settings are not used.\n{}: {e}",
                p.display()
            )),
        )
    };
    match std::fs::read_to_string(&p) {
        Ok(t) => crate::parse(split(&t)).map_or_else(bad, |a| (a, None)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (usual(), None),
        Err(e) => bad(e.to_string()),
    }
}

pub fn monitor_name(m: Monitor) -> &'static str {
    match m {
        Monitor::Color => "color",
        Monitor::Green => "green",
        Monitor::Amber => "amber",
        Monitor::Vm1 => "vm1",
    }
}

fn text(a: &Args) -> String {
    let mut s = String::from("# Tandy 2000 emulator: options, one per line\n");
    let mut file = |opt: &str, p: &Option<PathBuf>| {
        if let Some(p) = p {
            // Must not depend on the folder the emulator is started from.
            let p = std::path::absolute(p).unwrap_or_else(|_| p.clone());
            s += &format!("{opt} {}\n", p.display());
        }
    };
    file("--bios", &a.bios);
    file("--fdd0", &a.fdd[0]);
    file("--fdd1", &a.fdd[1]);
    file("--hdd", &a.hdd[0]);
    file("--hdd2", &a.hdd[1]);
    s += &format!("--ram {}\n", a.cfg.ram_kb);
    s += &format!("--monitor {}\n", monitor_name(a.cfg.monitor));
    s += &format!("--volume {}\n", a.volume);
    for (on, opt) in [
        (!a.cfg.hires, "--no-hires"),
        (!a.cfg.hdc, "--no-hdc"),
        (a.loopback, "--serial-loopback"),
        (a.real_floppy, "--real-floppy"),
        (a.write, "--write"),
        (a.mute, "--mute"),
        (a.square, "--square"),
    ] {
        if on {
            s += opt;
            s.push('\n');
        }
    }
    s
}

pub fn save(p: &Path, a: &Args) -> std::io::Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, text(a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_saving() {
        let mut a = crate::parse([]).unwrap();
        a.fdd[0] = Some("/disks/My DOS disk.imd".into());
        a.hdd[1] = Some("/disks/d.img".into());
        a.cfg.ram_kb = 256;
        a.cfg.hires = false;
        a.cfg.monitor = Monitor::Amber;
        (a.write, a.mute, a.volume, a.square) = (true, true, 40, true);
        let b = crate::parse(split(&text(&a))).unwrap();
        assert_eq!(b.fdd, a.fdd);
        assert_eq!(text(&b), text(&a));
        assert_eq!((b.cfg.ram_kb, b.cfg.hires, b.volume), (256, false, 40));
        assert!(b.write && b.mute && b.square && !b.real_floppy);
    }
}
