use std::{
    io::Cursor,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use pipewire as pw;
use pw::{
    spa::{
        param::{
            ParamType,
            audio::{AudioFormat, AudioInfoRaw},
            format::{MediaSubtype, MediaType},
            format_utils,
        },
        pod::{self, Pod, Value, serialize::PodSerializer},
        utils::{Direction, SpaTypes},
    },
    stream::{StreamFlags, StreamState},
};

use crate::{
    color::Rgb,
    controller::Frame,
    error::Error,
    outer::OuterLed,
    reactive::{SourceHandle, SourceState},
    stream::FrameSender,
};

const DEFAULT_SENSITIVITY: f32 = 8.0;
const LOW_HUE: f32 = 12.0;
const MID_HUE: f32 = 125.0;
const HIGH_HUE: f32 = 225.0;

#[derive(Clone, Copy, Debug)]
pub struct MusicConfig {
    pub fps: u32,
    pub sensitivity: f32,
}

impl Default for MusicConfig {
    fn default() -> Self {
        Self {
            fps: 30,
            sensitivity: DEFAULT_SENSITIVITY,
        }
    }
}

pub fn spawn(sender: FrameSender, config: MusicConfig) -> Result<SourceHandle, Error> {
    if config.fps == 0 || config.fps > 240 {
        return Err(
            Error::InvalidArgument(
                format!(
                    "music fps must be between 1 and 240, got {}",
                    config.fps
                ),
            ),
        );
    }
    if !config.sensitivity.is_finite() || config.sensitivity <= 0.0 {
        return Err(
            Error::InvalidArgument("music sensitivity must be a positive number".to_owned()),
        );
    }
    let state = SourceState::new();
    let worker_state = state.clone();
    let (stop_tx, stop_rx) = pw::channel::channel::<()>();
    let quit_tx = stop_tx.clone();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), Error>>(1);
    let thread = thread::Builder::new()
        .name("omen-rgb-music".to_owned())
        .spawn(
            move || {
                let result = run(
                    sender,
                    config,
                    worker_state.clone(),
                    stop_rx,
                    quit_tx,
                    init_tx.clone(),
                );
                if let Err(err) = result {
                    let message = err.to_string();
                    worker_state.set_error(message);
                    let _ = init_tx.try_send(Err(err));
                }
            },
        )
        .map_err(Error::Io)?;
    match init_rx.recv() {
        Ok(Ok(())) => Ok(
            SourceHandle::new(
                move || {
                    let _ = stop_tx.send(());
                },
                thread,
                state,
            ),
        ),
        Ok(Err(err)) => {
            let _ = stop_tx.send(());
            let _ = thread.join();
            Err(err)
        }
        Err(_) => {
            let _ = stop_tx.send(());
            let _ = thread.join();
            Err(Error::PipeWire("music source thread exited before starting".to_owned()))
        }
    }
}

struct MusicData {
    format: AudioInfoRaw,
    analyzer: Analyzer,
    sender: FrameSender,
    state: SourceState,
    quit: pw::channel::Sender<()>,
    init: Option<mpsc::SyncSender<Result<(), Error>>>,
    ready: bool,
    streaming: bool,
    period: Duration,
    next_emit: Instant,
}

fn run(
    sender: FrameSender,
    config: MusicConfig,
    state: SourceState,
    stop_rx: pw::channel::Receiver<()>,
    quit_tx: pw::channel::Sender<()>,
    init_tx: mpsc::SyncSender<Result<(), Error>>,
) -> Result<(), Error> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(pw_error)?;
    let _stop = stop_rx.attach(
        mainloop.loop_(),
        {
            let mainloop = mainloop.clone();
            move |_| mainloop.quit()
        },
    );
    let context = pw::context::ContextRc::new(
        &mainloop, None,
    )
    .map_err(pw_error)?;
    let core = context.connect_rc(None).map_err(pw_error)?;
    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Music",
        *pw::keys::STREAM_CAPTURE_SINK => "true",
        *pw::keys::NODE_NAME => "omen-rgb-music",
    };
    let stream = pw::stream::StreamRc::new(
        core,
        "omen-rgb-music",
        props,
    )
    .map_err(pw_error)?;
    let mut audio_info = AudioInfoRaw::new();
    audio_info.set_format(AudioFormat::F32LE);
    audio_info.set_rate(48000);
    audio_info.set_channels(2);
    let obj = pod::Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: audio_info.into(),
    };
    let values = PodSerializer::serialize(
        Cursor::new(Vec::new()),
        &Value::Object(obj),
    )
    .map_err(|err| Error::PipeWire(format!("failed to serialize audio format: {err:?}")))?
    .0
    .into_inner();
    let pod = Pod::from_bytes(&values)
        .ok_or_else(|| Error::PipeWire("invalid audio format pod".to_owned()))?;
    let mut params = [pod];
    let data = MusicData {
        format: AudioInfoRaw::new(),
        analyzer: Analyzer::new(config.sensitivity),
        sender,
        state,
        quit: quit_tx,
        init: Some(init_tx),
        ready: false,
        streaming: false,
        period: Duration::from_secs_f64(1.0 / f64::from(config.fps)),
        next_emit: Instant::now(),
    };
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(
            |_, data, _, new| match new {
                StreamState::Paused | StreamState::Streaming => {
                    data.streaming = true;
                    maybe_ready(data);
                }
                StreamState::Error(message) => {
                    let message = format!("music stream error: {message}");
                    data.state.set_error(message.clone());
                    if let Some(init) = data.init.take() {
                        let _ = init.try_send(Err(Error::PipeWire(message)));
                    }
                    let _ = data.quit.send(());
                }
                _ => {}
            },
        )
        .param_changed(
            |_, data, id, param| {
                if id != ParamType::Format.as_raw() {
                    return;
                }
                let Some(param) = param else {
                    return;
                };
                let Ok((media_type, media_subtype)) = format_utils::parse_format(param) else {
                    return;
                };
                if media_type != MediaType::Audio || media_subtype != MediaSubtype::Raw {
                    return;
                }
                if data.format.parse(param).is_ok() {
                    if data.format.format() != AudioFormat::F32LE {
                        let message = format!(
                            "unsupported audio capture sample format: {:?}",
                            data.format.format()
                        );
                        data.state.set_error(message.clone());
                        if let Some(init) = data.init.take() {
                            let _ = init.try_send(Err(Error::PipeWire(message)));
                        }
                        let _ = data.quit.send(());
                        return;
                    }
                    let rate = data.format.rate();
                    if rate > 0 {
                        data.analyzer.set_rate(rate as f32);
                    }
                    data.ready = true;
                    maybe_ready(data);
                }
            },
        )
        .process(process)
        .register()
        .map_err(pw_error)?;
    stream
        .connect(
            Direction::Input,
            None,
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut params,
        )
        .map_err(pw_error)?;
    mainloop.run();
    Ok(())
}

fn maybe_ready(data: &mut MusicData) {
    if data.ready
        && data.streaming
        && let Some(init) = data.init.take()
    {
        let _ = init.try_send(Ok(()));
    }
}

fn process(stream: &pw::stream::Stream, data: &mut MusicData) {
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return;
    };
    let datas = buffer.datas_mut();
    if datas.is_empty() {
        return;
    }
    let (offset, size) = {
        let chunk = datas[0].chunk();
        (
            chunk.offset() as usize,
            chunk.size() as usize,
        )
    };
    let Some(bytes) = datas[0].data() else {
        return;
    };
    let end = offset.saturating_add(size).min(bytes.len());
    if offset >= end {
        return;
    }
    let bytes = &bytes[offset..end];
    let channels = data.format.channels().max(1) as usize;
    let sample_size = std::mem::size_of::<f32>();
    let frame_size = channels * sample_size;
    if frame_size == 0 || bytes.len() < frame_size {
        return;
    }
    for frame in bytes.chunks_exact(frame_size) {
        let mut sum = 0.0f32;
        for channel in 0..channels {
            let start = channel * sample_size;
            let sample = f32::from_le_bytes(
                [frame[start], frame[start + 1], frame[start + 2], frame[start + 3]],
            );
            sum += sample;
        }
        data.analyzer.push(sum / channels as f32);
    }
    data.analyzer.finish_block();
    let now = Instant::now();
    if now >= data.next_emit {
        data.sender.send(data.analyzer.frame());
        data.state.frame_sent();
        data.next_emit = now + data.period;
    }
}

fn pw_error(err: pw::Error) -> Error {
    Error::PipeWire(err.to_string())
}

struct Analyzer {
    sample_rate: f32,
    low_alpha: f32,
    mid_alpha: f32,
    low_a: f32,
    low_b: f32,
    mid_a: f32,
    mid_b: f32,
    high_lp: f32,
    low_sq: f64,
    mid_sq: f64,
    high_sq: f64,
    all_sq: f64,
    samples: u64,
    sensitivity: f32,
    low_level: f32,
    mid_level: f32,
    high_level: f32,
    level: f32,
    hue: f32,
}

impl Analyzer {
    fn new(sensitivity: f32) -> Self {
        let mut analyzer = Self {
            sample_rate: 0.0,
            low_alpha: 0.0,
            mid_alpha: 0.0,
            low_a: 0.0,
            low_b: 0.0,
            mid_a: 0.0,
            mid_b: 0.0,
            high_lp: 0.0,
            low_sq: 0.0,
            mid_sq: 0.0,
            high_sq: 0.0,
            all_sq: 0.0,
            samples: 0,
            sensitivity,
            low_level: 0.0,
            mid_level: 0.0,
            high_level: 0.0,
            level: 0.0,
            hue: LOW_HUE,
        };
        analyzer.set_rate(48000.0);
        analyzer
    }

    fn set_rate(&mut self, rate: f32) {
        if rate <= 0.0 || (self.sample_rate - rate).abs() < 1.0 {
            return;
        }
        self.sample_rate = rate;
        self.low_alpha = 1.0 - (-std::f32::consts::TAU * 200.0 / rate).exp();
        self.mid_alpha = 1.0 - (-std::f32::consts::TAU * 2000.0 / rate).exp();
        self.low_a = 0.0;
        self.low_b = 0.0;
        self.mid_a = 0.0;
        self.mid_b = 0.0;
        self.high_lp = 0.0;
    }

    fn push(&mut self, sample: f32) {
        if !sample.is_finite() {
            return;
        }
        self.low_a += self.low_alpha * (sample - self.low_a);
        self.low_b += self.low_alpha * (self.low_a - self.low_b);
        self.mid_a += self.mid_alpha * (sample - self.mid_a);
        self.mid_b += self.mid_alpha * (self.mid_a - self.mid_b);
        let high1 = sample - self.mid_a;
        self.high_lp += self.mid_alpha * (high1 - self.high_lp);
        let low = self.low_b;
        let mid = self.mid_b - self.low_b;
        let high = high1 - self.high_lp;
        self.low_sq += f64::from(low * low);
        self.mid_sq += f64::from(mid * mid);
        self.high_sq += f64::from(high * high);
        self.all_sq += f64::from(sample * sample);
        self.samples += 1;
    }

    fn finish_block(&mut self) {
        if self.samples == 0 {
            return;
        }
        let count = self.samples as f64;
        let overall = (self.all_sq / count).sqrt() as f32;
        let low = (self.low_sq / count).sqrt() as f32;
        let mid = (self.mid_sq / count).sqrt() as f32;
        let high = (self.high_sq / count).sqrt() as f32;
        self.low_sq = 0.0;
        self.mid_sq = 0.0;
        self.high_sq = 0.0;
        self.all_sq = 0.0;
        self.samples = 0;

        let low = (low * self.sensitivity)
            .clamp(
                0.0, 1.0,
            )
            .sqrt();
        let mid = (mid * self.sensitivity)
            .clamp(
                0.0, 1.0,
            )
            .sqrt();
        let high = (high * self.sensitivity)
            .clamp(
                0.0, 1.0,
            )
            .sqrt();
        let overall = (overall * self.sensitivity)
            .clamp(
                0.0, 1.0,
            )
            .sqrt();
        self.low_level = smooth(
            self.low_level,
            low,
        );
        self.mid_level = smooth(
            self.mid_level,
            mid,
        );
        self.high_level = smooth(
            self.high_level,
            high,
        );
        self.level = smooth(
            self.level, overall,
        );
        if self.level < 0.002 && self.low_level.max(self.mid_level).max(self.high_level) < 0.002 {
            self.low_level = 0.0;
            self.mid_level = 0.0;
            self.high_level = 0.0;
            self.level = 0.0;
            return;
        }

        let low_weight = self.low_level.powf(1.2);
        let mid_weight = self.mid_level.powf(1.2);
        let high_weight = self.high_level.powf(1.2);
        let total = low_weight + mid_weight + high_weight;
        if total > 0.001 {
            let target =
                (low_weight * LOW_HUE + mid_weight * MID_HUE + high_weight * HIGH_HUE) / total;
            let delta = (target - self.hue + 540.0).rem_euclid(360.0) - 180.0;
            self.hue = (self.hue + delta * 0.35).rem_euclid(360.0);
        }
    }

    fn frame(&self) -> Frame {
        let overall = Rgb::from_hsv(
            self.hue, 1.0, self.level,
        );
        let low = Rgb::from_hsv(
            LOW_HUE,
            1.0,
            self.low_level,
        );
        let mid = Rgb::from_hsv(
            MID_HUE,
            1.0,
            self.mid_level,
        );
        let high = Rgb::from_hsv(
            HIGH_HUE,
            1.0,
            self.high_level,
        );
        let mut frame = Frame::default().with_gpu(overall);
        frame.outer[OuterLed::FRONT.index()] = Some(low);
        frame.outer[OuterLed::CHASE.index()] = Some(mid);
        frame.outer[OuterLed::CPU.index()] = Some(high);
        frame.outer[OuterLed::FAN_BOTTOM.index()] = Some(
            mix_max(
                low, mid,
            ),
        );
        frame.outer[OuterLed::FAN_MIDDLE.index()] = Some(
            mix_max(
                mid, high,
            ),
        );
        frame.outer[OuterLed::FAN_TOP.index()] = Some(overall);
        frame
    }
}

fn smooth(old: f32, new: f32) -> f32 {
    if new > old { old + (new - old) * 0.6 } else { old * 0.82 + new * 0.18 }
}

fn mix_max(a: Rgb, b: Rgb) -> Rgb {
    Rgb::new(
        a.r.max(b.r),
        a.g.max(b.g),
        a.b.max(b.b),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_sine(analyzer: &mut Analyzer, frequency: f32, amplitude: f32, samples: usize) {
        let rate = 48000.0;
        for index in 0..samples {
            let phase = std::f32::consts::TAU * frequency * index as f32 / rate;
            analyzer.push(phase.sin() * amplitude);
        }
        analyzer.finish_block();
    }

    #[test]
    fn silence_is_dark() {
        let analyzer = Analyzer::new(DEFAULT_SENSITIVITY);
        let frame = analyzer.frame();
        assert_eq!(
            frame.gpu,
            Some(Rgb::OFF)
        );
        assert_eq!(
            frame.outer(OuterLed::FRONT),
            Some(Rgb::OFF)
        );
        assert_eq!(
            frame.outer(OuterLed::CPU),
            Some(Rgb::OFF)
        );
    }

    #[test]
    fn low_tone_dominates_low_band() {
        let mut analyzer = Analyzer::new(DEFAULT_SENSITIVITY);
        feed_sine(
            &mut analyzer,
            100.0,
            0.4,
            4800,
        );
        assert!(
            analyzer.low_level > 0.2,
            "low {}",
            analyzer.low_level
        );
        assert!(
            analyzer.low_level > analyzer.high_level * 4.0,
            "low {} high {}",
            analyzer.low_level,
            analyzer.high_level
        );
        let frame = analyzer.frame();
        assert_ne!(
            frame.gpu,
            Some(Rgb::OFF)
        );
        let front = frame.outer(OuterLed::FRONT).unwrap();
        assert!(
            front.r > front.b,
            "front {:?}",
            front
        );
    }

    #[test]
    fn high_tone_dominates_high_band() {
        let mut analyzer = Analyzer::new(DEFAULT_SENSITIVITY);
        feed_sine(
            &mut analyzer,
            8000.0,
            0.4,
            4800,
        );
        assert!(
            analyzer.high_level > 0.2,
            "high {}",
            analyzer.high_level
        );
        assert!(
            analyzer.high_level > analyzer.low_level * 4.0,
            "high {} low {}",
            analyzer.high_level,
            analyzer.low_level
        );
        let cpu = analyzer.frame().outer(OuterLed::CPU).unwrap();
        assert!(
            cpu.b > cpu.r,
            "cpu {:?}",
            cpu
        );
    }

    #[test]
    fn invalid_config_is_rejected() {
        let sender = {
            let stream = crate::stream::Stream::spawn(
                crate::controller::Controller::from_parts(
                    None, None,
                ),
                crate::stream::StreamConfig::default(),
            )
            .unwrap();
            stream.sender()
        };
        assert!(
            spawn(
                sender.clone(),
                MusicConfig {
                    fps: 0,
                    ..MusicConfig::default()
                }
            )
            .is_err()
        );
        assert!(
            spawn(
                sender,
                MusicConfig {
                    sensitivity: 0.0,
                    ..MusicConfig::default()
                }
            )
            .is_err()
        );
    }
}
