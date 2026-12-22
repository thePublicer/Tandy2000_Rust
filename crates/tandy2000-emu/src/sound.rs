//! Host audio output (cpal). The emulator pushes samples into a shared
//! queue; the window loop paces itself on the queue depth, so emulation
//! speed is locked to the sound card's clock and the queue never drifts.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

pub struct SoundOut {
    _stream: cpal::Stream,
    queue: Arc<Mutex<VecDeque<[f32; 2]>>>,
    /// Percent.
    volume: Arc<AtomicU32>,
    gaps: Arc<AtomicU32>,
    pub rate: u32,
}

impl SoundOut {
    pub fn open() -> Result<Self, String> {
        let host = cpal::default_host();
        let dev = host
            .default_output_device()
            .ok_or("no audio output device")?;
        let cfg = dev.default_output_config().map_err(|e| e.to_string())?;
        if cfg.sample_format() != cpal::SampleFormat::F32 {
            return Err(format!(
                "unsupported sample format {:?}",
                cfg.sample_format()
            ));
        }
        let rate = cfg.sample_rate().0;
        let channels = cfg.channels() as usize;
        let queue = Arc::new(Mutex::new(VecDeque::<[f32; 2]>::new()));
        let q = queue.clone();
        let volume = Arc::new(AtomicU32::new(100));
        let vol = volume.clone();
        let gaps = Arc::new(AtomicU32::new(0));
        let missed = gaps.clone();
        let mut dry = true; // Nothing has come yet: not a gap.
        let mut last = [0.0f32; 2];
        let stream = dev
            .build_output_stream(
                &cfg.into(),
                move |out: &mut [f32], _| {
                    let v = vol.load(Ordering::Relaxed) as f32 / 100.0;
                    let mut q = q.lock().unwrap();
                    for frame in out.chunks_mut(channels) {
                        // On underrun hold the last value (no click).
                        if let Some(s) = q.pop_front() {
                            last = s;
                            dry = false;
                        } else if !dry {
                            dry = true;
                            missed.fetch_add(1, Ordering::Relaxed);
                        }
                        for (i, o) in frame.iter_mut().enumerate() {
                            *o = last[i.min(1)] * v;
                        }
                    }
                },
                |e| eprintln!("audio: {e}"),
                None,
            )
            .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        Ok(SoundOut {
            _stream: stream,
            queue,
            volume,
            gaps,
            rate,
        })
    }

    /// Set the volume in percent.
    pub fn set_volume(&self, percent: u32) {
        self.volume.store(percent, Ordering::Relaxed);
    }

    /// A handle to the queue that can move to the emulation thread (the
    /// stream itself stays where it was opened).
    pub fn sink(&self) -> SoundSink {
        SoundSink {
            queue: self.queue.clone(),
            gaps: self.gaps.clone(),
            rate: self.rate,
        }
    }
}

/// The sending side of [`SoundOut`]'s queue.
#[derive(Clone)]
pub struct SoundSink {
    queue: Arc<Mutex<VecDeque<[f32; 2]>>>,
    gaps: Arc<AtomicU32>,
    pub rate: u32,
}

impl SoundSink {
    /// How often the queue ran dry.
    pub fn gaps(&self) -> u32 {
        self.gaps.load(Ordering::Relaxed)
    }

    pub fn push(&self, s: &[[i16; 2]]) {
        let mut q = self.queue.lock().unwrap();
        q.extend(
            s.iter()
                .map(|[l, r]| [*l as f32 / 32768.0, *r as f32 / 32768.0]),
        );
        // Never let latency grow past ~250 ms (e.g. after a stall).
        let cap = self.rate as usize / 4;
        if q.len() > cap {
            let drop = q.len() - cap;
            q.drain(..drop);
        }
    }

    /// Samples queued but not yet played.
    pub fn queued(&self) -> usize {
        self.queue.lock().unwrap().len()
    }
}
