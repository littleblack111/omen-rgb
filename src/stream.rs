use std::{
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crate::{
    controller::{Controller, Frame, FrameOptions},
    error::Error,
    outer::OuterPower,
};

pub const DEFAULT_FPS: u32 = 30;
pub const DEFAULT_STREAM_GPU_REPEATS: u32 = 2;

#[derive(Clone, Copy, Debug)]
pub struct StreamConfig {
    pub fps: u32,
    pub options: FrameOptions,
}

impl Default for StreamConfig {
    fn default() -> Self {
        Self {
            fps: DEFAULT_FPS,
            options: FrameOptions {
                gpu_repeats: DEFAULT_STREAM_GPU_REPEATS,
                gpu_repeat_delay: Duration::ZERO,
                gpu_brightness: 255,
                outer_power: OuterPower::On,
            },
        }
    }
}

struct Mailbox {
    pending: Option<Frame>,
}

struct Shared {
    mailbox: Mutex<Mailbox>,
    condvar: Condvar,
    stopped: AtomicBool,
    last_error: Mutex<Option<String>>,
}

#[derive(Clone)]
pub struct FrameSender {
    shared: Arc<Shared>,
}

impl FrameSender {
    /// Submit the newest frame. Any frame not yet rendered is replaced, so slow
    /// producers or consumers never build up a backlog.
    pub fn send(&self, frame: Frame) {
        let mut mailbox = self.shared.mailbox.lock().unwrap_or_else(|err| err.into_inner());
        mailbox.pending = Some(frame);
        self.shared.condvar.notify_one();
    }
}

pub struct Stream {
    shared: Arc<Shared>,
    sender: FrameSender,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    pub fn spawn(controller: Controller, config: StreamConfig) -> Result<Self, Error> {
        if config.fps == 0 {
            return Err(Error::InvalidArgument("stream fps must be at least 1".to_owned()));
        }
        let shared = Arc::new(
            Shared {
                mailbox: Mutex::new(
                    Mailbox {
                        pending: None,
                    },
                ),
                condvar: Condvar::new(),
                stopped: AtomicBool::new(false),
                last_error: Mutex::new(None),
            },
        );
        let worker_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("omen-rgb-stream".to_owned())
            .spawn(
                move || {
                    run_worker(
                        controller,
                        config,
                        &worker_shared,
                    )
                },
            )
            .map_err(Error::Io)?;
        let sender = FrameSender {
            shared: Arc::clone(&shared),
        };
        Ok(
            Self {
                shared,
                sender,
                thread: Some(thread),
            },
        )
    }

    pub fn sender(&self) -> FrameSender {
        self.sender.clone()
    }

    pub fn last_error(&self) -> Option<String> {
        self.shared.last_error.lock().unwrap_or_else(|err| err.into_inner()).clone()
    }

    pub fn stop(&mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.shared.stopped.store(
            true,
            Ordering::Release,
        );
        self.shared.condvar.notify_all();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_worker(mut controller: Controller, config: StreamConfig, shared: &Shared) {
    let interval = Duration::from_secs_f64(1.0 / f64::from(config.fps));
    let mut next_tick = Instant::now();
    let mut outer_cache = [None; 8];

    loop {
        let frame = {
            let mut mailbox = shared.mailbox.lock().unwrap_or_else(|err| err.into_inner());
            loop {
                if shared.stopped.load(Ordering::Acquire) {
                    return;
                }
                let now = Instant::now();
                if mailbox.pending.is_some() && now >= next_tick {
                    break mailbox.pending.take().expect("pending checked");
                }
                if mailbox.pending.is_none() {
                    mailbox = shared.condvar.wait(mailbox).unwrap_or_else(|err| err.into_inner());
                } else {
                    let timeout = next_tick.saturating_duration_since(now);
                    let (guard, _) = shared
                        .condvar
                        .wait_timeout(
                            mailbox, timeout,
                        )
                        .unwrap_or_else(|err| err.into_inner());
                    mailbox = guard;
                }
            }
        };

        if let Err(err) = controller.apply_frame_cached(
            &frame,
            &config.options,
            &mut outer_cache,
        ) {
            *shared.last_error.lock().unwrap_or_else(|err| err.into_inner()) =
                Some(err.to_string());
        }

        next_tick += interval;
        let now = Instant::now();
        if next_tick < now {
            next_tick = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Rgb;

    #[test]
    fn zero_fps_is_rejected() {
        let config = StreamConfig {
            fps: 0,
            ..StreamConfig::default()
        };
        assert!(
            Stream::spawn(
                Controller::from_parts(
                    None, None
                ),
                config
            )
            .is_err()
        );
    }

    #[test]
    fn stream_coalesces_and_stops() {
        let config = StreamConfig {
            fps: 240,
            options: FrameOptions {
                gpu_repeats: 1,
                gpu_repeat_delay: Duration::ZERO,
                ..FrameOptions::default()
            },
        };
        let mut stream = Stream::spawn(
            Controller::from_parts(
                None, None,
            ),
            config,
        )
        .expect("spawn stream");
        let sender = stream.sender();
        for value in 0..16u8 {
            sender.send(
                Frame::default().with_gpu(
                    Rgb::new(
                        value, 0, 0,
                    ),
                ),
            );
        }
        thread::sleep(Duration::from_millis(20));
        stream.stop();
        assert!(stream.last_error().is_none());
    }
}
