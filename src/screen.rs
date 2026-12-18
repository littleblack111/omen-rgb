use std::{
    env, fs,
    io::{self, Cursor, Write},
    os::{
        fd::OwnedFd,
        unix::fs::{OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use ashpd::{
    WindowIdentifier,
    desktop::{
        PersistMode, ResponseError, Session,
        screencast::{CursorMode, Screencast, SourceType},
    },
};
use pipewire as pw;
use pw::{
    spa::{
        param::{
            ParamType,
            format::{FormatProperties, MediaSubtype, MediaType},
            format_utils,
            video::{VideoFormat, VideoInfoRaw},
        },
        pod::{self, Pod, Value, serialize::PodSerializer},
        utils::{Direction, Rectangle, SpaTypes},
    },
    stream::{StreamFlags, StreamState},
};
use tokio::runtime::Runtime;

use crate::{
    color::Rgb,
    controller::Frame,
    error::Error,
    reactive::{SourceHandle, SourceState},
    stream::FrameSender,
};

const DEFAULT_FPS: u32 = 10;
const DEFAULT_SAMPLE_WIDTH: u32 = 32;
const DEFAULT_SAMPLE_HEIGHT: u32 = 18;
const BLACK_THRESHOLD: u8 = 12;
const SATURATION_BOOST: f32 = 1.45;
const VALUE_BOOST: f32 = 1.1;
const SMOOTHING: f32 = 0.35;

#[derive(Clone, Debug)]
pub struct ScreenConfig {
    pub fps: u32,
    pub token_path: PathBuf,
    pub reset_token: bool,
    pub sample_width: u32,
    pub sample_height: u32,
}

impl ScreenConfig {
    pub fn default_token_path() -> PathBuf {
        let base = env::var_os("XDG_STATE_HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(
                || {
                    env::var_os("HOME")
                        .filter(|value| !value.is_empty())
                        .map(|home| PathBuf::from(home).join(".local/state"))
                },
            )
            .unwrap_or_else(|| PathBuf::from(".local/state"));
        base.join("omen-rgb/screencast-restore-token")
    }
}

impl Default for ScreenConfig {
    fn default() -> Self {
        Self {
            fps: DEFAULT_FPS,
            token_path: Self::default_token_path(),
            reset_token: false,
            sample_width: DEFAULT_SAMPLE_WIDTH,
            sample_height: DEFAULT_SAMPLE_HEIGHT,
        }
    }
}

pub fn spawn(sender: FrameSender, config: ScreenConfig) -> Result<SourceHandle, Error> {
    validate_config(&config)?;
    let state = SourceState::new();
    let worker_state = state.clone();
    let (stop_tx, stop_rx) = pw::channel::channel::<()>();
    let quit_tx = stop_tx.clone();
    let (init_tx, init_rx) = mpsc::sync_channel::<Result<(), Error>>(1);
    let thread = thread::Builder::new()
        .name("omen-rgb-screen".to_owned())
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
            Err(Error::Portal("screen source thread exited before starting".to_owned()))
        }
    }
}

fn validate_config(config: &ScreenConfig) -> Result<(), Error> {
    if config.fps == 0 || config.fps > 240 {
        return Err(
            Error::InvalidArgument(
                format!(
                    "screen fps must be between 1 and 240, got {}",
                    config.fps
                ),
            ),
        );
    }
    if config.sample_width == 0
        || config.sample_height == 0
        || config.sample_width > 1024
        || config.sample_height > 1024
    {
        return Err(
            Error::InvalidArgument(
                "screen sample grid must be between 1x1 and 1024x1024".to_owned(),
            ),
        );
    }
    Ok(())
}

type PortalScreenSession = Session<'static, Screencast<'static>>;

struct PortalSession {
    _screencast: Screencast<'static>,
    session: PortalScreenSession,
    fd: Option<OwnedFd>,
    node_id: u32,
    size: Option<(
        u32,
        u32,
    )>,
    restore_token: Option<String>,
}

enum AttemptError {
    Cancelled(String),
    Failed(String),
}

impl AttemptError {
    fn message(self) -> String {
        match self {
            Self::Cancelled(message) | Self::Failed(message) => message,
        }
    }
}

fn classify_attempt(err: ashpd::Error) -> AttemptError {
    match err {
        ashpd::Error::Response(ResponseError::Cancelled) =>
            AttemptError::Cancelled("screen capture permission was cancelled".to_owned()),
        other => AttemptError::Failed(other.to_string()),
    }
}

fn read_token(path: &Path) -> Result<Option<String>, Error> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let token = text.trim();
            Ok((!token.is_empty()).then(|| token.to_owned()))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(
            Error::Portal(
                format!(
                    "failed to read restore token {}: {err}",
                    path.display()
                ),
            ),
        ),
    }
}

fn write_token(path: &Path, token: &str) -> Result<(), Error> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(
            |err| {
                Error::Portal(
                    format!(
                        "failed to create restore token directory {}: {err}",
                        parent.display()
                    ),
                )
            },
        )?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let mut file = options.open(path).map_err(
        |err| {
            Error::Portal(
                format!(
                    "failed to open restore token {}: {err}",
                    path.display()
                ),
            )
        },
    )?;
    file.write_all(token.as_bytes()).map_err(
        |err| {
            Error::Portal(
                format!(
                    "failed to write restore token {}: {err}",
                    path.display()
                ),
            )
        },
    )?;
    fs::set_permissions(
        path,
        fs::Permissions::from_mode(0o600),
    )
    .map_err(
        |err| {
            Error::Portal(
                format!(
                    "failed to set restore token permissions {}: {err}",
                    path.display()
                ),
            )
        },
    )?;
    Ok(())
}

fn remove_token(path: &Path) -> Result<(), Error> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(
            Error::Portal(
                format!(
                    "failed to remove restore token {}: {err}",
                    path.display()
                ),
            ),
        ),
    }
}

fn negotiate(runtime: &Runtime, config: &ScreenConfig) -> Result<PortalSession, Error> {
    if config.reset_token {
        remove_token(&config.token_path)?;
    }
    let token = read_token(&config.token_path)?;
    let first = if let Some(token) = token.as_deref() {
        runtime.block_on(negotiate_once(Some(token)))
    } else {
        runtime.block_on(negotiate_once(None))
    };
    let mut portal = match first {
        Ok(portal) => portal,
        Err(AttemptError::Cancelled(message)) => return Err(Error::Portal(message)),
        Err(AttemptError::Failed(_message)) if token.is_some() => {
            let _ = remove_token(&config.token_path);
            runtime.block_on(negotiate_once(None)).map_err(|err| Error::Portal(err.message()))?
        }
        Err(AttemptError::Failed(message)) => return Err(Error::Portal(message)),
    };
    if let Some(token) = portal.restore_token.take() {
        write_token(
            &config.token_path,
            &token,
        )?;
    }
    Ok(portal)
}

async fn negotiate_once(restore_token: Option<&str>) -> Result<PortalSession, AttemptError> {
    let screencast: Screencast<'static> = Screencast::new().await.map_err(classify_attempt)?;
    let session: PortalScreenSession =
        screencast.create_session().await.map_err(classify_attempt)?;
    let request = screencast
        .select_sources(
            &session,
            CursorMode::Hidden,
            SourceType::Monitor.into(),
            false,
            restore_token,
            PersistMode::ExplicitlyRevoked,
        )
        .await
        .map_err(classify_attempt)?;
    request.response().map_err(classify_attempt)?;
    let request = screencast
        .start(
            &session,
            &WindowIdentifier::default(),
        )
        .await
        .map_err(classify_attempt)?;
    let streams = request.response().map_err(classify_attempt)?;
    let restore_token = streams.restore_token().map(str::to_owned);
    let (node_id, size) = {
        let stream = streams.streams().first().ok_or_else(
            || AttemptError::Failed("screen capture portal returned no streams".to_owned()),
        )?;
        let node_id = stream.pipe_wire_node_id();
        let size = stream.size().and_then(
            |(width, height)| {
                (width > 0 && height > 0).then_some(
                    (
                        width as u32,
                        height as u32,
                    ),
                )
            },
        );
        (
            node_id, size,
        )
    };
    let fd = screencast.open_pipe_wire_remote(&session).await.map_err(classify_attempt)?;
    Ok(
        PortalSession {
            _screencast: screencast,
            session,
            fd: Some(fd),
            node_id,
            size,
            restore_token,
        },
    )
}

fn run(
    sender: FrameSender,
    config: ScreenConfig,
    state: SourceState,
    stop_rx: pw::channel::Receiver<()>,
    quit_tx: pw::channel::Sender<()>,
    init_tx: mpsc::SyncSender<Result<(), Error>>,
) -> Result<(), Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| Error::Portal(format!("failed to start portal runtime: {err}")))?;
    let mut portal = negotiate(
        &runtime, &config,
    )?;
    let fd =
        portal.fd.take().ok_or_else(|| Error::Portal("portal PipeWire fd missing".to_owned()))?;
    let result = run_pipewire(
        fd,
        portal.node_id,
        portal.size,
        sender,
        config,
        state,
        stop_rx,
        quit_tx,
        init_tx,
    );
    let _ = runtime.block_on(portal.session.close());
    result
}

struct ScreenData {
    format: VideoInfoRaw,
    output: Arc<Mutex<ScreenOutput>>,
    quit: pw::channel::Sender<()>,
    init: Option<mpsc::SyncSender<Result<(), Error>>>,
    ready: bool,
    streaming: bool,
    sample_width: u32,
    sample_height: u32,
}

struct ScreenOutput {
    sampler: ScreenSampler,
    sender: FrameSender,
    state: SourceState,
    latest: Option<Rgb>,
    dirty: bool,
}

impl ScreenOutput {
    fn update(&mut self, target: Rgb) {
        if self.latest != Some(target) {
            self.latest = Some(target);
            self.dirty = true;
        }
    }

    fn pump(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(target) = self.latest else {
            return;
        };
        self.dirty = false;
        let color = self.sampler.next(target);
        self.sender.send(Frame::solid(color));
        self.state.frame_sent();
    }
}

impl ScreenData {
    fn fail(&mut self, message: String) {
        {
            let output = self.output.lock().unwrap_or_else(|err| err.into_inner());
            output.state.set_error(message.clone());
        }
        if let Some(init) = self.init.take() {
            let _ = init.try_send(Err(Error::PipeWire(message)));
        }
        let _ = self.quit.send(());
    }
}

#[allow(clippy::too_many_arguments)]
fn run_pipewire(
    fd: OwnedFd,
    node_id: u32,
    size: Option<(
        u32,
        u32,
    )>,
    sender: FrameSender,
    config: ScreenConfig,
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
    let core = context
        .connect_fd_rc(
            fd, None,
        )
        .map_err(pw_error)?;
    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
        *pw::keys::NODE_NAME => "omen-rgb-screen",
    };
    let stream = pw::stream::StreamRc::new(
        core,
        "omen-rgb-screen",
        props,
    )
    .map_err(pw_error)?;
    let (default_width, default_height) = size.unwrap_or(
        (
            1920, 1080,
        ),
    );
    let obj = pod::object!(
        SpaTypes::ObjectParamFormat,
        ParamType::EnumFormat,
        pod::property!(
            FormatProperties::MediaType,
            Id,
            MediaType::Video
        ),
        pod::property!(
            FormatProperties::MediaSubtype,
            Id,
            MediaSubtype::Raw
        ),
        pod::property!(
            FormatProperties::VideoFormat,
            Choice,
            Enum,
            Id,
            VideoFormat::BGRx,
            VideoFormat::BGRA,
            VideoFormat::RGBx,
            VideoFormat::RGBA,
            VideoFormat::xRGB,
            VideoFormat::xBGR,
            VideoFormat::ARGB,
            VideoFormat::ABGR,
        ),
        pod::property!(
            FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            Rectangle {
                width: default_width.max(1),
                height: default_height.max(1),
            },
            Rectangle {
                width: 1,
                height: 1,
            },
            Rectangle {
                width: 16384,
                height: 16384,
            }
        ),
    );
    let values = PodSerializer::serialize(
        Cursor::new(Vec::new()),
        &Value::Object(obj),
    )
    .map_err(|err| Error::PipeWire(format!("failed to serialize video format: {err:?}")))?
    .0
    .into_inner();
    let pod = Pod::from_bytes(&values)
        .ok_or_else(|| Error::PipeWire("invalid video format pod".to_owned()))?;
    let mut params = [pod];
    let period = Duration::from_secs_f64(1.0 / f64::from(config.fps));
    let output = Arc::new(
        Mutex::new(
            ScreenOutput {
                sampler: ScreenSampler::new(),
                sender,
                state,
                latest: None,
                dirty: false,
            },
        ),
    );
    let timer = mainloop.loop_().add_timer(
        {
            let output = Arc::clone(&output);
            move |_| {
                let mut output = output.lock().unwrap_or_else(|err| err.into_inner());
                output.pump();
            }
        },
    );
    timer
        .update_timer(
            Some(period),
            Some(period),
        )
        .into_result()
        .map_err(|err| Error::PipeWire(format!("failed to arm screen timer: {err:?}")))?;
    let data = ScreenData {
        format: VideoInfoRaw::new(),
        output,
        quit: quit_tx,
        init: Some(init_tx),
        ready: false,
        streaming: false,
        sample_width: config.sample_width,
        sample_height: config.sample_height,
    };
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(
            |_, data, _, new| match new {
                StreamState::Paused | StreamState::Streaming => {
                    data.streaming = true;
                    maybe_ready(data);
                }
                StreamState::Error(message) => data.fail(format!("screen stream error: {message}")),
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
                if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
                    return;
                }
                if data.format.parse(param).is_err() {
                    return;
                }
                if pixel_order(data.format.format()).is_none() {
                    let message = format!(
                        "unsupported screen capture pixel format: {:?}",
                        data.format.format()
                    );
                    data.fail(message);
                    return;
                }
                data.ready = true;
                maybe_ready(data);
            },
        )
        .process(process)
        .register()
        .map_err(pw_error)?;
    stream
        .connect(
            Direction::Input,
            Some(node_id),
            StreamFlags::AUTOCONNECT | StreamFlags::MAP_BUFFERS | StreamFlags::RT_PROCESS,
            &mut params,
        )
        .map_err(pw_error)?;
    mainloop.run();
    Ok(())
}

fn maybe_ready(data: &mut ScreenData) {
    if data.ready
        && data.streaming
        && let Some(init) = data.init.take()
    {
        let _ = init.try_send(Ok(()));
    }
}

fn process(stream: &pw::stream::Stream, data: &mut ScreenData) {
    let Some(mut buffer) = stream.dequeue_buffer() else {
        return;
    };
    if !data.ready {
        return;
    }
    let datas = buffer.datas_mut();
    let Some(plane) = datas.first_mut() else {
        return;
    };
    let (offset, size, stride) = {
        let chunk = plane.chunk();
        (
            chunk.offset() as usize,
            chunk.size() as usize,
            chunk.stride(),
        )
    };
    let Some(bytes) = plane.data() else {
        return;
    };
    let Some(target) = sample_frame(
        bytes,
        offset,
        size,
        stride,
        &data.format,
        data.sample_width,
        data.sample_height,
    ) else {
        return;
    };
    data.output.lock().unwrap_or_else(|err| err.into_inner()).update(target);
}

fn pw_error(err: pw::Error) -> Error {
    Error::PipeWire(err.to_string())
}

struct ScreenSampler {
    color: Option<Rgb>,
}

impl ScreenSampler {
    fn new() -> Self {
        Self {
            color: None,
        }
    }

    fn next(&mut self, target: Rgb) -> Rgb {
        if target == Rgb::OFF {
            self.color = Some(Rgb::OFF);
            return Rgb::OFF;
        }
        let (hue, saturation, value) = target.to_hsv();
        let boosted = Rgb::from_hsv(
            hue,
            (saturation * SATURATION_BOOST).min(1.0),
            (value * VALUE_BOOST).min(1.0),
        );
        let output = match self.color {
            Some(previous) if previous != Rgb::OFF => blend(
                previous, boosted, SMOOTHING,
            ),
            _ => boosted,
        };
        self.color = Some(output);
        output
    }
}

fn blend(previous: Rgb, target: Rgb, amount: f32) -> Rgb {
    let mix = |from: u8, to: u8| {
        (f32::from(from) + (f32::from(to) - f32::from(from)) * amount).round() as u8
    };
    Rgb::new(
        mix(
            previous.r, target.r,
        ),
        mix(
            previous.g, target.g,
        ),
        mix(
            previous.b, target.b,
        ),
    )
}

fn pixel_order(format: VideoFormat) -> Option<[usize; 3]> {
    if format == VideoFormat::RGBx || format == VideoFormat::RGBA {
        Some([0, 1, 2])
    } else if format == VideoFormat::BGRx || format == VideoFormat::BGRA {
        Some([2, 1, 0])
    } else if format == VideoFormat::xRGB || format == VideoFormat::ARGB {
        Some([1, 2, 3])
    } else if format == VideoFormat::xBGR || format == VideoFormat::ABGR {
        Some([3, 2, 1])
    } else {
        None
    }
}

fn sample_frame(
    bytes: &[u8],
    offset: usize,
    size: usize,
    stride: i32,
    format: &VideoInfoRaw,
    grid_width: u32,
    grid_height: u32,
) -> Option<Rgb> {
    if grid_width == 0 || grid_height == 0 || size == 0 {
        return None;
    }
    let indices = pixel_order(format.format())?;
    let rect = format.size();
    let width = rect.width as usize;
    let height = rect.height as usize;
    if width == 0 || height == 0 {
        return None;
    }
    let stride = if stride == 0 { width.checked_mul(4)? as isize } else { stride as isize };
    let limit = offset.checked_add(size)?.min(bytes.len());
    let grid_w = u64::from(grid_width);
    let grid_h = u64::from(grid_height);
    let mut sum_r = 0u64;
    let mut sum_g = 0u64;
    let mut sum_b = 0u64;
    let mut count = 0u64;
    let mut valid = 0u64;
    for gy in 0..grid_height {
        let y = (((u64::from(gy) * 2 + 1) * height as u64) / (grid_h * 2)) as isize;
        let y = y.min(height as isize - 1);
        for gx in 0..grid_width {
            let x = (((u64::from(gx) * 2 + 1) * width as u64) / (grid_w * 2)) as usize;
            let x = x.min(width - 1);
            let Some(row_step) = y.checked_mul(stride) else {
                continue;
            };
            let Some(row) = (offset as isize).checked_add(row_step) else {
                continue;
            };
            let Some(pixel) = row.checked_add((x * 4) as isize) else {
                continue;
            };
            if pixel < 0 {
                continue;
            }
            let start = pixel as usize;
            if start >= limit || limit - start < 4 {
                continue;
            }
            valid += 1;
            let pixel = &bytes[start..start + 4];
            let r = pixel[indices[0]];
            let g = pixel[indices[1]];
            let b = pixel[indices[2]];
            if r.max(g).max(b) <= BLACK_THRESHOLD {
                continue;
            }
            sum_r += u64::from(r);
            sum_g += u64::from(g);
            sum_b += u64::from(b);
            count += 1;
        }
    }
    if valid == 0 {
        return None;
    }
    if count == 0 {
        return Some(Rgb::OFF);
    }
    let average = |sum: u64| ((sum + count / 2) / count) as u8;
    Some(
        Rgb::new(
            average(sum_r),
            average(sum_g),
            average(sum_b),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn test_format(format: VideoFormat, width: u32, height: u32) -> VideoInfoRaw {
        let mut info = VideoInfoRaw::new();
        info.set_format(format);
        info.set_size(
            Rectangle {
                width,
                height,
            },
        );
        info
    }

    #[test]
    fn pixel_formats_map_channels() {
        let bytes = [20u8, 40, 60, 80];
        let cases = [
            (
                VideoFormat::RGBx,
                Rgb::new(
                    20, 40, 60,
                ),
            ),
            (
                VideoFormat::BGRx,
                Rgb::new(
                    60, 40, 20,
                ),
            ),
            (
                VideoFormat::xRGB,
                Rgb::new(
                    40, 60, 80,
                ),
            ),
            (
                VideoFormat::xBGR,
                Rgb::new(
                    80, 60, 40,
                ),
            ),
            (
                VideoFormat::RGBA,
                Rgb::new(
                    20, 40, 60,
                ),
            ),
            (
                VideoFormat::BGRA,
                Rgb::new(
                    60, 40, 20,
                ),
            ),
            (
                VideoFormat::ARGB,
                Rgb::new(
                    40, 60, 80,
                ),
            ),
            (
                VideoFormat::ABGR,
                Rgb::new(
                    80, 60, 40,
                ),
            ),
        ];
        for (format, expected) in cases {
            let info = test_format(
                format, 1, 1,
            );
            let color = sample_frame(
                &bytes, 0, 4, 4, &info, 1, 1,
            )
            .unwrap();
            assert_eq!(
                color, expected,
                "{format:?}"
            );
        }
        assert!(pixel_order(VideoFormat::I420).is_none());
    }

    #[test]
    fn sample_honors_offset_stride_and_skips_black() {
        let info = test_format(
            VideoFormat::BGRx,
            4,
            4,
        );
        let offset = 3usize;
        let stride = 20usize;
        let size = 3 * stride + 4 * 4;
        let mut bytes = vec![0u8; offset + size + 8];
        let mut put_red = |x: usize, y: usize| {
            let start = offset + y * stride + x * 4;
            bytes[start..start + 4].copy_from_slice(&[0, 0, 255, 0]);
        };
        put_red(
            1, 1,
        );
        put_red(
            3, 1,
        );
        put_red(
            1, 3,
        );
        let color = sample_frame(
            &bytes,
            offset,
            size,
            stride as i32,
            &info,
            2,
            2,
        )
        .unwrap();
        assert_eq!(
            color,
            Rgb::new(
                255, 0, 0
            )
        );

        bytes.fill(4);
        let color = sample_frame(
            &bytes,
            offset,
            size,
            stride as i32,
            &info,
            2,
            2,
        )
        .unwrap();
        assert_eq!(
            color,
            Rgb::OFF
        );
    }

    #[test]
    fn sample_rejects_truncated_or_empty_frames() {
        let info = test_format(
            VideoFormat::RGBx,
            4,
            4,
        );
        let bytes = vec![255u8; 8];
        assert!(
            sample_frame(
                &bytes, 0, 100, 16, &info, 2, 2
            )
            .is_none()
        );
        assert!(
            sample_frame(
                &bytes, 0, 0, 16, &info, 2, 2
            )
            .is_none()
        );
        assert!(
            sample_frame(
                &bytes, 0, 8, 16, &info, 0, 2
            )
            .is_none()
        );
    }

    #[test]
    fn sampler_boosts_saturation_and_smooths() {
        let mut sampler = ScreenSampler::new();
        let target = Rgb::new(
            180, 120, 120,
        );
        let first = sampler.next(target);
        assert!(first.to_hsv().1 > target.to_hsv().1 + 0.05);
        let second = sampler.next(
            Rgb::new(
                0, 0, 255,
            ),
        );
        assert!(second.r > 0 && second.r < first.r);
        assert!(second.b > first.b);
        assert_eq!(
            sampler.next(Rgb::OFF),
            Rgb::OFF
        );
    }

    #[test]
    fn config_defaults_and_validation() {
        let config = ScreenConfig::default();
        assert_eq!(
            config.fps,
            DEFAULT_FPS
        );
        assert_eq!(
            config.sample_width,
            DEFAULT_SAMPLE_WIDTH
        );
        assert_eq!(
            config.sample_height,
            DEFAULT_SAMPLE_HEIGHT
        );
        assert!(config.token_path.ends_with("omen-rgb/screencast-restore-token"));
        assert!(validate_config(&config).is_ok());
        assert!(
            validate_config(
                &ScreenConfig {
                    fps: 0,
                    ..config.clone()
                }
            )
            .is_err()
        );
        assert!(
            validate_config(
                &ScreenConfig {
                    sample_width: 0,
                    ..config.clone()
                }
            )
            .is_err()
        );
        assert!(
            validate_config(
                &ScreenConfig {
                    sample_height: 2048,
                    ..config
                }
            )
            .is_err()
        );
    }

    #[test]
    fn token_round_trip_and_permissions() {
        let unique = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = env::temp_dir().join(
            format!(
                "omen-rgb-token-test-{}-{unique}",
                std::process::id()
            ),
        );
        let path = dir.join("nested/restore-token");
        write_token(
            &path,
            "secret-token",
        )
        .unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode,
            0o600
        );
        assert_eq!(
            read_token(&path).unwrap().as_deref(),
            Some("secret-token")
        );
        remove_token(&path).unwrap();
        assert_eq!(
            read_token(&path).unwrap(),
            None
        );
        remove_token(&path).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
