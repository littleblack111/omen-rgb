use std::{
    io::{self, BufRead},
    path::PathBuf,
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

use omen_rgb::{
    Controller, Error, Frame, FrameOptions, FrameSender, GpuDiamond, GpuMode, GpuSpeed, GpuState,
    GpuTheme, MusicConfig, OuterAnimation, OuterLed, OuterLight, OuterPower, OuterSpeed,
    OuterTheme, Palette, Rgb, ScreenConfig, SourceHandle, Stream, StreamConfig,
    gpu::format_word,
    music, screen,
    stream::{DEFAULT_FPS, DEFAULT_STREAM_GPU_REPEATS},
    wallpaper,
};

const DEFAULT_WALLPAPER_INTERVAL_MS: u64 = 500;

const USAGE: &str = "\
omen-rgb - control HP OMEN outer lighting and GPU diamond RGB

USAGE:
  omen-rgb [--bus <N>] <COMMAND> [ARGS...]

GLOBAL OPTIONS:
  --bus <N>    Force the GPU I2C bus (default: auto-detect NVIDIA I2C adapters)
  -h, --help   Show this help
  -V, --version

GPU (HP RTX 4080 SUPER diamond, HP I2C protocol at 0x49):
  gpu off
  gpu static <R> <G> <B> [--brightness <0-255>]
  gpu animate <mode> <speed> <theme> [R G B ...] [--brightness <0-255>] [--spread]
      mode:  colorcycle | wave | blink | breathing
      speed: slow | medium | fast
      theme: galaxy | volcano | jungle | ocean | unicorn | valorant
             | custom <R G B> [<R G B> ...]   (1-4 colors)
      --spread  use the spatial layout (Monochrome=0); default is HP's
                monochrome layout except for wave + galaxy
  gpu version                  query the controller version word

OUTER (HP TracerLED HID 103c:84fd):
  outer <LED> <POWER> off
  outer <LED> <POWER> static <R> <G> <B>
  outer <LED> <POWER> <breathing|cycle|blinking> <speed> <theme> [R G B ...]
      LED:   front | chase | cpu | fan_bot | fan_mid | fan_top | 1-8
      POWER: on | suspend
      speed: slow | medium | fast
      theme: custom <R G B> [...] (1-6 colors) | galaxy | volcano | jungo | ocean | unicorn

COMBINED:
  all static <R> <G> <B> [--brightness <0-255>] [--no-gpu] [--no-outer]
                                                  GPU + all named outer LEDs
  off [--no-gpu] [--no-outer]                     GPU + outer LEDs 1-8 off
  stream [--fps <N>] [--seconds <S>] [--stdin] [--no-gpu] [--no-outer]
         [--gpu-repeats <N>] [--gpu-delay-ms <MS>] [--brightness <0-255>]
      Built-in hue-cycling demo on the GPU diamond and outer LEDs, or with
      --stdin read frames from stdin (one frame per line):
        3 values   R G B                     GPU + all named outer LEDs
        21 values  GPU + 6 named outer LEDs  (front, chase, cpu, fan_bot, fan_mid, fan_top)
        27 values  GPU + outer LEDs 1-8
      --seconds 0 (default) runs the demo until interrupted.

REACTIVE:
  wallpaper [--path <FILE>] [--source auto|skwd|wallust|matugen]
            [--watch] [--interval-ms <MS>] [--seconds <S>] [--fps <N>]
            [--no-gpu] [--no-outer] [--brightness <0-255>]
      Load a wallpaper palette (default: auto-discover skwd-wall, wallust/pywal
      or matugen) and paint the GPU diamond + outer LEDs. With --watch poll the
      palette file and re-apply on changes (default interval 500 ms).
  music [--fps <N>] [--sensitivity <F>] [--seconds <S>] [--no-gpu]
        [--no-outer] [--brightness <0-255>]
      Capture the default PipeWire audio sink monitor and react to music bands.
      Default fps 30, sensitivity 8.0.
  screen [--fps <N>] [--token-path <FILE>] [--reset-token] [--seconds <S>]
         [--no-gpu] [--no-outer] [--brightness <0-255>]
      Capture screen colors through the XDG Desktop Portal ScreenCast session
      and PipeWire, reusing a saved restore token. The first run opens the
      portal permission dialog. Default fps 10.
      Reactive --seconds 0 (default) runs until interrupted; --token-path
      defaults to $XDG_STATE_HOME/omen-rgb/screencast-restore-token.
";

enum CliError {
    Usage(String),
    Run(String),
}

impl From<Error> for CliError {
    fn from(err: Error) -> Self {
        match err {
            Error::InvalidArgument(msg) => Self::Usage(msg),
            other => Self::Run(other.to_string()),
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Usage(msg)) => {
            eprintln!("error: {msg}\n");
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
        Err(CliError::Run(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), CliError> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || args.iter().any(|arg| arg == "-h" || arg == "--help") {
        print!("{USAGE}");
        return Ok(());
    }
    if args[0] == "-V" || args[0] == "--version" {
        println!(
            "omen-rgb {}",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    if args[0] == "help" {
        print!("{USAGE}");
        return Ok(());
    }

    let mut bus = None;
    while let Some(first) = args.first() {
        if first == "--bus" {
            let value =
                args.get(1).ok_or_else(|| CliError::Usage("--bus needs a value".to_owned()))?;
            bus = Some(
                parse_u32(
                    value, "bus",
                )?,
            );
            args.drain(0..2);
        } else if let Some(value) = first.strip_prefix("--bus=") {
            bus = Some(
                parse_u32(
                    value, "bus",
                )?,
            );
            args.remove(0);
        } else {
            break;
        }
    }

    let Some(command) = args.first().cloned() else {
        return Err(CliError::Usage("missing command".to_owned()));
    };
    let rest = &args[1..];
    match command.as_str() {
        "gpu" => cmd_gpu(
            rest, bus,
        ),
        "outer" => cmd_outer(rest),
        "all" => cmd_all(
            rest, bus,
        ),
        "off" => cmd_off(
            rest, bus,
        ),
        "stream" => cmd_stream(
            rest, bus,
        ),
        "wallpaper" => cmd_wallpaper(
            rest, bus,
        ),
        "music" => cmd_music(
            rest, bus,
        ),
        "screen" => cmd_screen(
            rest, bus,
        ),
        other => Err(CliError::Usage(format!("unknown command: {other}"))),
    }
}

fn cmd_gpu(args: &[String], bus: Option<u32>) -> Result<(), CliError> {
    let Some(subcommand) = args.first().map(String::as_str) else {
        return Err(
            CliError::Usage("missing gpu subcommand (off, static, animate, version)".to_owned()),
        );
    };
    match subcommand {
        "off" => {
            if let Some(extra) = args.get(1) {
                return Err(CliError::Usage(format!("unexpected argument for gpu off: {extra}")));
            }
            GpuDiamond::open(bus)?.apply(&GpuState::off())?;
            Ok(())
        }
        "static" => {
            let opts = Opts::parse(
                &args[1..],
                &["--brightness"],
                &[],
            )?;
            if opts.positional.len() != 3 {
                return Err(
                    CliError::Usage(
                        "usage: omen-rgb gpu static <R> <G> <B> [--brightness <0-255>]".to_owned(),
                    ),
                );
            }
            let color = parse_rgb(&opts.positional)?;
            let brightness = parse_brightness(&opts)?;
            GpuDiamond::open(bus)?.apply(
                &GpuState::static_color(
                    color, brightness,
                ),
            )?;
            Ok(())
        }
        "animate" => {
            let opts = Opts::parse(
                &args[1..],
                &["--brightness"],
                &["--spread"],
            )?;
            let pos = &opts.positional;
            if pos.len() < 3 {
                return Err(CliError::Usage(
					"usage: omen-rgb gpu animate <mode> <speed> <theme> [R G B ...] [--brightness <0-255>] [--spread]"
						.to_owned(),
				));
            }
            let mode = GpuMode::from_name(&pos[0]).ok_or_else(
                || {
                    CliError::Usage(
                        format!(
                            "unknown GPU mode: {}",
                            pos[0]
                        ),
                    )
                },
            )?;
            if !mode.is_animated() {
                return Err(
                    CliError::Usage(
                        format!(
                            "GPU mode {} is not animated; use gpu off or gpu static",
                            mode.name()
                        ),
                    ),
                );
            }
            let speed = GpuSpeed::from_name(&pos[1]).ok_or_else(
                || {
                    CliError::Usage(
                        format!(
                            "unknown speed: {} (expected slow, medium or fast)",
                            pos[1]
                        ),
                    )
                },
            )?;
            let brightness = parse_brightness(&opts)?;
            let spread = opts.flag("--spread");
            let theme_name = &pos[2];
            let state = if theme_name == "custom" {
                let colors = parse_rgb_list(
                    &pos[3..],
                    "custom palette",
                )?;
                GpuState::animated(
                    mode, speed, &colors, brightness, !spread,
                )?
            } else {
                if let Some(extra) = pos.get(3) {
                    return Err(
                        CliError::Usage(
                            format!("unexpected argument after theme {theme_name}: {extra}"),
                        ),
                    );
                }
                let theme = GpuTheme::from_name(theme_name).ok_or_else(|| {
					CliError::Usage(format!(
						"unknown GPU theme: {theme_name} (expected custom, galaxy, volcano, jungle, ocean, unicorn or valorant)"
					))
				})?;
                let mut state = GpuState::theme(
                    mode, speed, theme, brightness,
                )?;
                if spread {
                    state.monochrome = false;
                }
                state
            };
            GpuDiamond::open(bus)?.apply(&state)?;
            Ok(())
        }
        "version" => {
            if let Some(extra) = args.get(1) {
                return Err(
                    CliError::Usage(format!("unexpected argument for gpu version: {extra}")),
                );
            }
            let gpu = GpuDiamond::open(bus)?;
            let word = gpu.get_version()?;
            println!(
                "GPU diamond controller on /dev/i2c-{}, probe readback {}",
                gpu.bus(),
                format_word(&word)
            );
            Ok(())
        }
        other => Err(CliError::Usage(format!("unknown gpu subcommand: {other}"))),
    }
}

fn cmd_outer(args: &[String]) -> Result<(), CliError> {
    let opts = Opts::parse(
        args,
        &[],
        &[],
    )?;
    let pos = &opts.positional;
    if pos.len() < 3 {
        return Err(
            CliError::Usage(
                "usage: omen-rgb outer <LED> <POWER> <MODE> ... (see --help)".to_owned(),
            ),
        );
    }
    let led = OuterLed::parse(&pos[0]).ok_or_else(|| {
		CliError::Usage(format!(
			"unknown LED: {} (expected front, chase, cpu, fan_bot, fan_mid, fan_top or 1-8)",
			pos[0]
		))
	})?;
    let power = match pos[1].as_str() {
        "on" => OuterPower::On,
        "suspend" => OuterPower::Suspend,
        other => {
            return Err(
                CliError::Usage(format!("unknown power state: {other} (expected on or suspend)")),
            );
        }
    };
    let mut outer = OuterLight::open()?;
    match pos[2].as_str() {
        "off" => {
            if let Some(extra) = pos.get(3) {
                return Err(CliError::Usage(format!("unexpected argument for outer off: {extra}")));
            }
            outer.set_off(
                led, power,
            )?;
        }
        "static" => {
            if pos.len() != 6 {
                return Err(
                    CliError::Usage(
                        "usage: omen-rgb outer <LED> <POWER> static <R> <G> <B>".to_owned(),
                    ),
                );
            }
            let color = parse_rgb(&pos[3..6])?;
            outer.set_static(
                led, power, color,
            )?;
        }
        mode_name => {
            let animation = OuterAnimation::from_name(mode_name).ok_or_else(|| {
				CliError::Usage(format!(
					"unknown outer mode: {mode_name} (expected off, static, breathing, cycle or blinking)"
				))
			})?;
            if pos.len() < 5 {
                return Err(CliError::Usage(
					"usage: omen-rgb outer <LED> <POWER> <breathing|cycle|blinking> <slow|medium|fast> <theme> [R G B ...]"
						.to_owned(),
				));
            }
            let speed = OuterSpeed::from_name(&pos[3]).ok_or_else(
                || {
                    CliError::Usage(
                        format!(
                            "unknown speed: {} (expected slow, medium or fast)",
                            pos[3]
                        ),
                    )
                },
            )?;
            let theme_name = &pos[4];
            let theme = if theme_name == "custom" {
                OuterTheme::custom(
                    parse_rgb_list(
                        &pos[5..],
                        "custom theme",
                    )?,
                )?
            } else {
                if let Some(extra) = pos.get(5) {
                    return Err(
                        CliError::Usage(
                            format!("unexpected argument after theme {theme_name}: {extra}"),
                        ),
                    );
                }
                OuterTheme::from_name(theme_name).ok_or_else(|| {
					CliError::Usage(format!(
						"unknown outer theme: {theme_name} (expected custom, galaxy, volcano, jungo, ocean or unicorn)"
					))
				})?
            };
            outer.set_effect(
                led, power, animation, speed, &theme,
            )?;
        }
    }
    Ok(())
}

fn cmd_all(args: &[String], bus: Option<u32>) -> Result<(), CliError> {
    if args.first().map(String::as_str) != Some("static") {
        return Err(
            CliError::Usage(
                "usage: omen-rgb all static <R> <G> <B> [--brightness <0-255>] [--no-gpu] [--no-outer]"
                    .to_owned(),
            ),
        );
    }
    let opts = Opts::parse(
        &args[1..],
        &["--brightness"],
        &["--no-gpu", "--no-outer"],
    )?;
    if opts.positional.len() != 3 {
        return Err(
            CliError::Usage(
                "usage: omen-rgb all static <R> <G> <B> [--brightness <0-255>] [--no-gpu] [--no-outer]"
                    .to_owned(),
            ),
        );
    }
    let color = parse_rgb(&opts.positional)?;
    let brightness = parse_brightness(&opts)?;
    let (mut controller, open_error) = open_available_controller(
        bus,
        opts.flag("--no-gpu"),
        opts.flag("--no-outer"),
    )?;
    let options = FrameOptions {
        gpu_brightness: brightness,
        ..FrameOptions::default()
    };
    controller.apply_frame(
        &Frame::solid(color),
        &options,
    )?;
    if let Some(err) = open_error {
        return Err(err.into());
    }
    Ok(())
}

fn cmd_off(args: &[String], bus: Option<u32>) -> Result<(), CliError> {
    let opts = Opts::parse(
        args,
        &[],
        &["--no-gpu", "--no-outer"],
    )?;
    if let Some(extra) = opts.positional.first() {
        return Err(CliError::Usage(format!("unexpected argument for off: {extra}")));
    }
    let (mut controller, open_error) = open_available_controller(
        bus,
        opts.flag("--no-gpu"),
        opts.flag("--no-outer"),
    )?;
    controller.all_off()?;
    if let Some(err) = open_error {
        return Err(err.into());
    }
    Ok(())
}

fn open_available_controller(
    bus: Option<u32>,
    no_gpu: bool,
    no_outer: bool,
) -> Result<
    (
        Controller,
        Option<Error>,
    ),
    CliError,
> {
    if no_gpu && no_outer {
        return Err(CliError::Usage("--no-gpu and --no-outer cannot be combined".to_owned()));
    }
    let mut open_error = None;
    let gpu = if no_gpu {
        None
    } else {
        match GpuDiamond::open(bus) {
            Ok(gpu) => Some(gpu),
            Err(err) => {
                open_error = Some(err);
                None
            }
        }
    };
    let outer = if no_outer {
        None
    } else {
        match OuterLight::open() {
            Ok(outer) => Some(outer),
            Err(err) => {
                if open_error.is_none() {
                    open_error = Some(err);
                }
                None
            }
        }
    };
    Ok(
        (
            Controller::from_parts(
                gpu, outer,
            ),
            open_error,
        ),
    )
}

fn cmd_stream(args: &[String], bus: Option<u32>) -> Result<(), CliError> {
    let opts = Opts::parse(
        args,
        &["--fps", "--seconds", "--gpu-repeats", "--gpu-delay-ms", "--brightness"],
        &["--stdin", "--no-gpu", "--no-outer"],
    )?;
    if let Some(extra) = opts.positional.first() {
        return Err(CliError::Usage(format!("unexpected argument for stream: {extra}")));
    }
    let fps = parse_fps(
        &opts,
        DEFAULT_FPS,
    )?;
    let seconds = parse_seconds(&opts)?;
    let gpu_repeats = match opts.value("--gpu-repeats") {
        Some(value) => parse_u32(
            value,
            "gpu repeats",
        )?,
        None => DEFAULT_STREAM_GPU_REPEATS,
    };
    if gpu_repeats == 0 {
        return Err(CliError::Usage("gpu repeats must be at least 1".to_owned()));
    }
    let gpu_delay_ms = match opts.value("--gpu-delay-ms") {
        Some(value) => parse_u32(
            value,
            "gpu repeat delay",
        )?,
        None => 0,
    };
    let brightness = parse_brightness(&opts)?;
    let stdin_mode = opts.flag("--stdin");
    let no_gpu = opts.flag("--no-gpu");
    let no_outer = opts.flag("--no-outer");
    if no_gpu && no_outer {
        return Err(CliError::Usage("--no-gpu and --no-outer cannot be combined".to_owned()));
    }
    if stdin_mode && opts.value("--seconds").is_some() {
        return Err(
            CliError::Usage("--seconds only applies to the built-in demo stream".to_owned()),
        );
    }

    let gpu = if no_gpu { None } else { Some(GpuDiamond::open(bus)?) };
    let outer = if no_outer { None } else { Some(OuterLight::open()?) };
    let config = StreamConfig {
        fps,
        options: FrameOptions {
            gpu_repeats,
            gpu_repeat_delay: Duration::from_millis(u64::from(gpu_delay_ms)),
            gpu_brightness: brightness,
            outer_power: OuterPower::On,
        },
    };
    let mut stream = Stream::spawn(
        Controller::from_parts(
            gpu, outer,
        ),
        config,
    )?;
    let sender = stream.sender();

    let result = if stdin_mode {
        run_stdin_stream(
            &sender, fps,
        )
    } else {
        run_demo_stream(
            &sender, fps, seconds,
        );
        Ok(())
    };

    stream.stop();
    result?;
    if let Some(err) = stream.last_error() {
        return Err(CliError::Run(format!("stream output error: {err}")));
    }
    Ok(())
}

fn cmd_wallpaper(args: &[String], bus: Option<u32>) -> Result<(), CliError> {
    let opts = Opts::parse(
        args,
        &["--path", "--source", "--interval-ms", "--seconds", "--fps", "--brightness"],
        &["--watch", "--no-gpu", "--no-outer"],
    )?;
    if let Some(extra) = opts.positional.first() {
        return Err(CliError::Usage(format!("unexpected argument for wallpaper: {extra}")));
    }
    let watch = opts.flag("--watch");
    if !watch && opts.value("--seconds").is_some() {
        return Err(CliError::Usage("--seconds only applies with --watch".to_owned()));
    }
    if !watch && opts.value("--fps").is_some() {
        return Err(CliError::Usage("--fps only applies with --watch".to_owned()));
    }
    if !watch && opts.value("--interval-ms").is_some() {
        return Err(CliError::Usage("--interval-ms only applies with --watch".to_owned()));
    }
    let path = opts.value("--path");
    let source = opts.value("--source");
    if path.is_some() && source.is_some() {
        return Err(CliError::Usage("--path and --source cannot be combined".to_owned()));
    }
    let palette = match path {
        Some(path) => Palette::load(path)?,
        None => Palette::discover(source)?,
    };
    let brightness = parse_brightness(&opts)?;
    let no_gpu = opts.flag("--no-gpu");
    let no_outer = opts.flag("--no-outer");
    let controller = open_reactive_controller(
        bus, no_gpu, no_outer,
    )?;
    if !watch {
        let options = FrameOptions {
            gpu_brightness: brightness,
            ..FrameOptions::default()
        };
        let mut controller = controller;
        controller.apply_frame(
            &palette.frame(),
            &options,
        )?;
        return Ok(());
    }
    let fps = parse_fps(
        &opts,
        DEFAULT_FPS,
    )?;
    let seconds = parse_seconds(&opts)?;
    let interval_ms = match opts.value("--interval-ms") {
        Some(value) => value
            .parse::<u64>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| CliError::Usage(format!("invalid interval-ms: {value}")))?,
        None => DEFAULT_WALLPAPER_INTERVAL_MS,
    };
    let mut stream = Stream::spawn(
        controller,
        stream_config(
            fps, brightness,
        ),
    )?;
    let sender = stream.sender();
    sender.send(palette.frame());
    let mut source = wallpaper::watch(
        palette.path.clone(),
        sender,
        Duration::from_millis(interval_ms),
    )?;
    wait_for_source(
        &source, seconds,
    );
    finish_reactive(
        "wallpaper",
        &mut source,
        &mut stream,
    )
}

fn cmd_music(args: &[String], bus: Option<u32>) -> Result<(), CliError> {
    let opts = Opts::parse(
        args,
        &["--fps", "--sensitivity", "--seconds", "--brightness"],
        &["--no-gpu", "--no-outer"],
    )?;
    if let Some(extra) = opts.positional.first() {
        return Err(CliError::Usage(format!("unexpected argument for music: {extra}")));
    }
    let mut config = MusicConfig::default();
    config.fps = parse_fps(
        &opts, config.fps,
    )?;
    if let Some(value) = opts.value("--sensitivity") {
        config.sensitivity = value
            .parse::<f32>()
            .ok()
            .filter(|value| value.is_finite() && *value > 0.0)
            .ok_or_else(|| CliError::Usage(format!("invalid sensitivity: {value}")))?;
    }
    let seconds = parse_seconds(&opts)?;
    let brightness = parse_brightness(&opts)?;
    let no_gpu = opts.flag("--no-gpu");
    let no_outer = opts.flag("--no-outer");
    let controller = open_reactive_controller(
        bus, no_gpu, no_outer,
    )?;
    let fps = config.fps;
    let mut stream = Stream::spawn(
        controller,
        stream_config(
            fps, brightness,
        ),
    )?;
    let mut source = music::spawn(
        stream.sender(),
        config,
    )?;
    wait_for_source(
        &source, seconds,
    );
    finish_reactive(
        "music",
        &mut source,
        &mut stream,
    )
}

fn cmd_screen(args: &[String], bus: Option<u32>) -> Result<(), CliError> {
    let opts = Opts::parse(
        args,
        &["--fps", "--seconds", "--token-path", "--brightness"],
        &["--reset-token", "--no-gpu", "--no-outer"],
    )?;
    if let Some(extra) = opts.positional.first() {
        return Err(CliError::Usage(format!("unexpected argument for screen: {extra}")));
    }
    let mut config = ScreenConfig::default();
    config.fps = parse_fps(
        &opts, config.fps,
    )?;
    config.reset_token = opts.flag("--reset-token");
    if let Some(path) = opts.value("--token-path") {
        config.token_path = PathBuf::from(path);
    }
    let seconds = parse_seconds(&opts)?;
    let brightness = parse_brightness(&opts)?;
    let no_gpu = opts.flag("--no-gpu");
    let no_outer = opts.flag("--no-outer");
    let controller = open_reactive_controller(
        bus, no_gpu, no_outer,
    )?;
    let fps = config.fps;
    let mut stream = Stream::spawn(
        controller,
        stream_config(
            fps, brightness,
        ),
    )?;
    let mut source = screen::spawn(
        stream.sender(),
        config,
    )?;
    wait_for_source(
        &source, seconds,
    );
    finish_reactive(
        "screen",
        &mut source,
        &mut stream,
    )
}

fn open_reactive_controller(
    bus: Option<u32>,
    no_gpu: bool,
    no_outer: bool,
) -> Result<Controller, CliError> {
    let (controller, open_error) = open_available_controller(
        bus, no_gpu, no_outer,
    )?;
    if let Some(err) = open_error {
        return Err(err.into());
    }
    Ok(controller)
}

fn stream_config(fps: u32, brightness: u8) -> StreamConfig {
    StreamConfig {
        fps,
        options: FrameOptions {
            gpu_brightness: brightness,
            ..StreamConfig::default().options
        },
    }
}

fn wait_for_source(source: &SourceHandle, seconds: f64) {
    let start = Instant::now();
    let limit = (seconds > 0.0).then(|| Duration::from_secs_f64(seconds));
    while !source.is_finished() {
        let sleep = match limit {
            Some(limit) => {
                let elapsed = start.elapsed();
                if elapsed >= limit {
                    break;
                }
                (limit - elapsed).min(Duration::from_millis(50))
            }
            None => Duration::from_millis(50),
        };
        thread::sleep(sleep);
    }
}

fn finish_reactive(
    label: &str,
    source: &mut SourceHandle,
    stream: &mut Stream,
) -> Result<(), CliError> {
    source.stop();
    let source_error = source.last_error();
    stream.stop();
    if let Some(err) = source_error {
        return Err(CliError::Run(format!("{label} source error: {err}")));
    }
    if let Some(err) = stream.last_error() {
        return Err(CliError::Run(format!("stream output error: {err}")));
    }
    Ok(())
}

fn run_demo_stream(sender: &FrameSender, fps: u32, seconds: f64) {
    let start = Instant::now();
    let period = Duration::from_secs_f64(1.0 / f64::from(fps));
    let limit = (seconds > 0.0).then(|| Duration::from_secs_f64(seconds));
    let mut next = Instant::now();

    loop {
        let elapsed = start.elapsed();
        if limit.is_some_and(|limit| elapsed >= limit) {
            break;
        }
        let base_hue = (elapsed.as_secs_f32() * 90.0).rem_euclid(360.0);
        let mut frame = Frame::default().with_gpu(
            Rgb::from_hsv(
                base_hue, 1.0, 1.0,
            ),
        );
        for (index, led) in OuterLed::NAMED.iter().enumerate() {
            let hue = base_hue + index as f32 * 45.0;
            frame.outer[led.index()] = Some(
                Rgb::from_hsv(
                    hue, 1.0, 1.0,
                ),
            );
        }
        sender.send(frame);

        next += period;
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else {
            next = now;
        }
    }
}

fn run_stdin_stream(sender: &FrameSender, fps: u32) -> Result<(), CliError> {
    let period = Duration::from_secs_f64(1.0 / f64::from(fps));
    let mut next = Instant::now();

    for (index, line) in io::stdin().lock().lines().enumerate() {
        let line_number = index + 1;
        let line = line.map_err(|err| CliError::Run(format!("failed to read stdin: {err}")))?;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let frame = parse_stdin_frame(trimmed)
            .map_err(|msg| CliError::Run(format!("stdin line {line_number}: {msg}")))?;
        sender.send(frame);

        next += period;
        let now = Instant::now();
        if next > now {
            thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    Ok(())
}

fn parse_stdin_frame(line: &str) -> Result<Frame, String> {
    let tokens: Vec<&str> = line
        .split(|ch: char| ch.is_whitespace() || ch == ',')
        .filter(|token| !token.is_empty())
        .collect();
    let mut values = Vec::with_capacity(tokens.len());
    for token in &tokens {
        let value: u8 = token
            .parse()
            .map_err(|_| format!("invalid RGB component {token:?} (expected 0-255)"))?;
        values.push(value);
    }
    if values.is_empty() || values.len() % 3 != 0 {
        return Err(
            format!(
                "expected 3, 21 or 27 values (got {})",
                values.len()
            ),
        );
    }
    let colors: Vec<Rgb> = values
        .as_chunks::<3>()
        .0
        .iter()
        .map(
            |chunk| {
                Rgb::new(
                    chunk[0], chunk[1], chunk[2],
                )
            },
        )
        .collect();
    match colors.len() {
        1 => Ok(Frame::solid(colors[0])),
        7 => {
            let mut frame = Frame::default().with_gpu(colors[0]);
            for (led, color) in OuterLed::NAMED.into_iter().zip(colors[1..].iter()) {
                frame.outer[led.index()] = Some(*color);
            }
            Ok(frame)
        }
        9 => {
            let mut frame = Frame::default().with_gpu(colors[0]);
            for (index, color) in colors[1..].iter().enumerate() {
                frame.outer[index] = Some(*color);
            }
            Ok(frame)
        }
        count => Err(
            format!(
                "expected 3, 21 or 27 values (got {} values / {count} RGB triplets)",
                values.len()
            ),
        ),
    }
}

struct Opts {
    positional: Vec<String>,
    values: Vec<(
        String,
        String,
    )>,
    flags: Vec<String>,
}

impl Opts {
    fn parse(args: &[String], value_flags: &[&str], bool_flags: &[&str]) -> Result<Self, CliError> {
        let mut opts = Self {
            positional: Vec::new(),
            values: Vec::new(),
            flags: Vec::new(),
        };
        let mut index = 0;
        while index < args.len() {
            let arg = &args[index];
            if value_flags.contains(&arg.as_str()) {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| CliError::Usage(format!("{arg} needs a value")))?;
                opts.values.push(
                    (
                        arg.clone(),
                        value.clone(),
                    ),
                );
                index += 2;
            } else if let Some((name, value)) = arg.split_once('=') {
                if value_flags.contains(&name) {
                    opts.values.push(
                        (
                            name.to_owned(),
                            value.to_owned(),
                        ),
                    );
                    index += 1;
                } else if bool_flags.contains(&name) {
                    return Err(CliError::Usage(format!("{name} does not take a value")));
                } else {
                    return Err(CliError::Usage(format!("unknown option: {name}")));
                }
            } else if bool_flags.contains(&arg.as_str()) {
                opts.flags.push(arg.clone());
                index += 1;
            } else if arg.starts_with('-') {
                return Err(CliError::Usage(format!("unknown option: {arg}")));
            } else {
                opts.positional.push(arg.clone());
                index += 1;
            }
        }
        Ok(opts)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.values.iter().rev().find(|(flag, _)| flag == name).map(|(_, value)| value.as_str())
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|flag| flag == name)
    }
}

fn parse_brightness(opts: &Opts) -> Result<u8, CliError> {
    match opts.value("--brightness") {
        Some(value) => parse_u8(
            value,
            "brightness",
        ),
        None => Ok(255),
    }
}

fn parse_u8(value: &str, what: &str) -> Result<u8, CliError> {
    value
        .parse::<u8>()
        .map_err(|_| CliError::Usage(format!("invalid {what} (expected 0-255): {value}")))
}

fn parse_u32(value: &str, what: &str) -> Result<u32, CliError> {
    value.parse::<u32>().map_err(|_| CliError::Usage(format!("invalid {what}: {value}")))
}

fn parse_fps(opts: &Opts, default: u32) -> Result<u32, CliError> {
    let fps = match opts.value("--fps") {
        Some(value) => parse_u32(
            value, "fps",
        )?,
        None => default,
    };
    if fps == 0 || fps > 240 {
        return Err(CliError::Usage(format!("fps must be between 1 and 240, got {fps}")));
    }
    Ok(fps)
}

fn parse_seconds(opts: &Opts) -> Result<f64, CliError> {
    match opts.value("--seconds") {
        Some(value) => value
            .parse::<f64>()
            .ok()
            .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
            .ok_or_else(|| CliError::Usage(format!("invalid seconds: {value}"))),
        None => Ok(0.0),
    }
}

fn parse_rgb(values: &[String]) -> Result<Rgb, CliError> {
    if values.len() != 3 {
        return Err(
            CliError::Usage(
                format!(
                    "expected 3 RGB values, got {}",
                    values.len()
                ),
            ),
        );
    }
    Ok(
        Rgb::new(
            parse_u8(
                &values[0], "red",
            )?,
            parse_u8(
                &values[1], "green",
            )?,
            parse_u8(
                &values[2], "blue",
            )?,
        ),
    )
}

fn parse_rgb_list(values: &[String], what: &str) -> Result<Vec<Rgb>, CliError> {
    if values.len() % 3 != 0 {
        return Err(
            CliError::Usage(
                format!(
                    "{what} RGB values must come in groups of 3, got {}",
                    values.len()
                ),
            ),
        );
    }
    let mut colors = Vec::with_capacity(values.len() / 3);
    for chunk in values.as_chunks::<3>().0 {
        colors.push(parse_rgb(chunk)?);
    }
    Ok(colors)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stdin_frame_formats() {
        assert_eq!(
            parse_stdin_frame("1 2 3").unwrap(),
            Frame::solid(
                Rgb::new(
                    1, 2, 3
                )
            )
        );
        let frame =
            parse_stdin_frame("1,2,3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21").unwrap();
        assert_eq!(
            frame.gpu,
            Some(
                Rgb::new(
                    1, 2, 3
                )
            )
        );
        assert_eq!(
            frame.outer(OuterLed::FRONT),
            Some(
                Rgb::new(
                    4, 5, 6
                )
            )
        );
        assert_eq!(
            frame.outer(OuterLed::FAN_TOP),
            Some(
                Rgb::new(
                    19, 20, 21
                )
            )
        );
        assert_eq!(
            frame.outer(OuterLed::from_id(3).unwrap()),
            None
        );
        let frame =
            parse_stdin_frame(&(1..=27).map(|v| v.to_string()).collect::<Vec<_>>().join(" "))
                .unwrap();
        assert_eq!(
            frame.gpu,
            Some(
                Rgb::new(
                    1, 2, 3
                )
            )
        );
        assert_eq!(
            frame.outer[0],
            Some(
                Rgb::new(
                    4, 5, 6
                )
            )
        );
        assert_eq!(
            frame.outer[7],
            Some(
                Rgb::new(
                    25, 26, 27
                )
            )
        );
        assert!(parse_stdin_frame("1 2 3 4").is_err());
        assert!(parse_stdin_frame("1 2 300").is_err());
    }
}
