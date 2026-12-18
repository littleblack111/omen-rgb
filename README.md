# omen-rgb

Rust controller for HP OMEN lighting that drives both:

- **GPU diamond RGB** on the HP OEM RTX 4080 SUPER (`103c:8cfd`) over HP's
  proprietary I2C protocol at `0x49` on the GPU's NVIDIA I2C adapter.
- **OMEN outer/case lighting** (front, chase, CPU, fans) through the HP
  TracerLED HID device (`103c:84fd`), using the `omen-light` C++ implementation
  vendored in `csrc/` as a static library.

It exposes a library API and a CLI, including a frame-based streaming engine
designed for continuous / real-time updates (music visualizers, screen-content
sync, scripts, etc.).

## Layout

```
build.rs                  compiles csrc/omen_light.cc and links hidapi-libusb
csrc/omen_light.{h,cc}    library-ified adaptation of omen-light (Apache-2.0)
csrc/LICENSE              upstream omen-light license
docs/gpu-diamond-protocol.md  HP GPU diamond I2C protocol specification
src/color.rs              Rgb, HSV / hex helpers
src/gpu.rs                GpuDiamond, GPU modes/themes, raw i2c-dev ioctl
src/outer.rs              OuterLight, TracerLED LEDs / effects
src/controller.rs         Frame, FrameOptions, combined Controller
src/stream.rs             Stream, StreamConfig, FrameSender
src/reactive.rs           SourceHandle, shared reactive source state
src/wallpaper.rs          wallpaper palette load/discover/watch
src/music.rs              PipeWire sink-monitor capture + band analyzer
src/screen.rs             XDG portal ScreenCast + PipeWire screen sampler
src/main.rs               CLI
```

## Requirements

- Linux with `i2c-dev` and an NVIDIA driver exposing `NVIDIA i2c adapter`
  buses under `/sys/class/i2c-dev/`.
- `pkg-config` and `libhidapi-libusb` development headers, plus a C++17
  compiler (for `build.rs`).
- PipeWire development headers (`libpipewire-0.3` via `pkg-config`) for the
  `music` and `screen` sources.
- `xdg-desktop-portal` with a ScreenCast-capable backend (for example
  `xdg-desktop-portal-hyprland`) for `screen`.
- Rust (edition 2024; Cargo).

On Arch:

```sh
sudo pacman -S base-devel pkgconf hidapi pipewire xdg-desktop-portal
```

## Permissions

- **GPU I2C**: the process needs read/write access to `/dev/i2c-N`. On this
  machine `/dev/i2c-10` has a `uaccess` ACL for the logged-in user (via OpenRGB
  udev rules). Otherwise add the user to the `i2c` group or install equivalent
  udev rules. Root is not required when ACLs are present.
- **Outer HID**: access to the `103c:84fd` hidraw/USB nodes (again `uaccess`
  ACLs apply here). Root is not required when ACLs are present.
- **PipeWire**: `music` captures the default sink monitor in the user's
  PipeWire session.
- **Screen capture**: the first `screen` run opens the desktop portal's share
  dialog. The portal's restore token is stored (mode `0600`) at
  `$XDG_STATE_HOME/omen-rgb/screencast-restore-token` (falling back to
  `~/.local/state/omen-rgb/screencast-restore-token`) and reused automatically;
  `--reset-token` starts a fresh permission flow.

## GPU diamond details

- Adapter auto-detection scans `/sys/class/i2c-dev/*/name` and only opens
  buses whose name starts with `NVIDIA i2c adapter`. Chipset SMBus and i915
  buses are never touched.
- `--bus N` forces a bus, but the code still verifies the adapter name is an
  NVIDIA adapter and probes the controller identity before any write.
- Identity probe = `getver` (`07 81 f8 7e ...`) expecting `03 5b fc a4`;
  `01 5a fe a5` is accepted as the controller ack. Phantom readbacks such as
  `77 77 77 77` or `01 01 01 01` are rejected.
- Each command is a combined 24-byte write + 4-byte read in one `I2C_RDWR`
  transaction (repeated START).
- Single writes only partially update RGB channels, so one-shot commands
  re-assert the payload 8 times with 50 ms spacing. The streaming path defaults
  to 2 repeats with no delay because frames are continuously re-asserted.
- GPU lighting state is NVRAM-persistent across reboots/PSU cycles; it is not
  necessary to hold it, and the state can always be replaced (e.g. `gpu off`).
- The white GEFORCE RTX lettering is hardwired and not software-controllable.
- Full protocol details: [docs/gpu-diamond-protocol.md](docs/gpu-diamond-protocol.md).

## Outer lighting details

- `csrc/omen_light.cc` preserves upstream's packed 58-byte HID `Report`
  layout, mode/theme/speed enums, and custom-theme multi-report behavior.
- The C API keeps one `hid_device*` open for the lifetime of the handle instead
  of reopening per report, which makes high-rate streaming efficient.
- LED ids `1..=8` are supported (named: `front`=1, `chase`=2, `cpu`=4,
  `fan_bot`=5, `fan_mid`=6, `fan_top`=7; ids 3 and 8 are numeric-only).
  Upstream's `all` LED was omitted because its color indexing is out of bounds.
  `off` turns off all ids `1..=8`.

## Library usage

```rust
use omen_rgb::{
	Controller, Frame, FrameOptions, GpuDiamond, GpuMode, GpuSpeed, GpuState, GpuTheme,
	OuterAnimation, OuterLed, OuterLight, OuterPower, OuterSpeed, OuterTheme, Rgb,
};

fn main() -> Result<(), omen_rgb::Error> {
	// Both outputs in one call: GPU + all named outer LEDs.
	let mut controller = Controller::open()?;
	controller.apply_frame(&Frame::solid(Rgb::new(255, 0, 128)), &FrameOptions::default())?;

	// Or control them individually.
	let gpu = GpuDiamond::detect()?;
	let state = GpuState::theme(GpuMode::Wave, GpuSpeed::Fast, GpuTheme::Galaxy, 255)?;
	gpu.apply(&state)?;

	let mut outer = OuterLight::open()?;
	outer.set_effect(
		OuterLed::FRONT,
		OuterPower::On,
		OuterAnimation::Breathing,
		OuterSpeed::Medium,
		&OuterTheme::Ocean,
	)?;
	Ok(())
}
```

### Streaming frames

`Stream::spawn` takes a `Controller` and renders frames on a worker thread.
`FrameSender` uses a latest-wins mailbox (unrendered frames are replaced, never
queued), paced to `StreamConfig::fps`. In a `Frame`, `None` leaves that output
unchanged; outer LEDs whose color did not change are skipped via a cache while
the GPU is re-asserted every frame. Output errors are recorded in
`Stream::last_error`.

```rust
use std::thread;
use std::time::Duration;
use omen_rgb::{Controller, Frame, Rgb, Stream, StreamConfig};

fn main() -> Result<(), omen_rgb::Error> {
	let controller = Controller::open()?;
	let mut stream = Stream::spawn(controller, StreamConfig::default())?;
	let sender = stream.sender();

	for step in 0..90 {
		sender.send(Frame::solid(Rgb::from_hsv(step as f32 * 4.0, 1.0, 1.0)));
		thread::sleep(Duration::from_millis(16));
	}

	stream.stop();
	if let Some(err) = stream.last_error() {
		eprintln!("output error: {err}");
	}
	Ok(())
}
```

State persists after a stream stops (lights stay at the last rendered frame).

### Reactive sources

Sources push `Frame`s into a `Stream`'s `FrameSender` from their own worker
thread and are controlled through a `SourceHandle` (`frames()`, `last_error()`,
`is_finished()`, `stop()`; dropping also stops and joins).

```rust
use omen_rgb::{
	Controller, MusicConfig, Palette, ScreenConfig, Stream, StreamConfig, music, screen,
};

fn main() -> Result<(), omen_rgb::Error> {
	let mut stream = Stream::spawn(Controller::open()?, StreamConfig::default())?;

	// Wallpaper palette: one-shot or watched for changes.
	let palette = Palette::discover(Some("auto"))?;
	stream.sender().send(palette.frame());

	// Live audio-reactive frames from the default PipeWire sink monitor.
	let mut audio = music::spawn(stream.sender(), MusicConfig::default())?;
	// ... or screen colors via XDG portal ScreenCast + PipeWire.
	let mut screen_source = screen::spawn(
		stream.sender(),
		ScreenConfig {
			token_path: ScreenConfig::default_token_path(),
			..ScreenConfig::default()
		},
	)?;

	audio.stop();
	screen_source.stop();
	stream.stop();
	Ok(())
}
```

- **Wallpapers** (`Palette`): reads skwd-wall JSON, wallust/pywal JSON or hex
  lists, and matugen JSON (including nested `dark`/`light` roles). `discover`
  searches `skwd` → `wallust`/`pywal` → `matugen`; colors are mapped with the
  primary color on the GPU diamond and the rest cycling across the named outer
  LEDs. `wallpaper::watch` polls the file and emits updated frames.
- **Music** (`music::spawn`): captures the default sink monitor over PipeWire,
  splits the signal into low/mid/high bands, and maps them to the GPU and outer
  LEDs. Default 30 fps.
- **Screen** (`screen::spawn`): negotiates a monitor ScreenCast session through
  the XDG portal, samples a grid of the PipeWire video frames (honoring pixel
  format, stride, and chunk offsets), and emits a boosted/smoothed solid color.
  Default 10 fps, 32×18 sample grid.

## CLI

Run `omen-rgb --help` for the full usage. Common commands:

```sh
omen-rgb gpu version
omen-rgb gpu off
omen-rgb gpu static 255 0 0 --brightness 128
omen-rgb gpu animate wave fast galaxy
omen-rgb gpu animate breathing medium custom 255 0 0 0 0 255 --spread

omen-rgb outer front on static 255 255 255
omen-rgb outer fan_top on off
omen-rgb outer front on breathing medium ocean

omen-rgb all static 255 255 255
omen-rgb all static 255 255 255 --no-gpu
omen-rgb off                 # GPU + outer LEDs 1-8
omen-rgb off --no-gpu        # outer LEDs 1-8 only
omen-rgb off --no-outer      # GPU diamond only

# Built-in hue-cycling demo (no --seconds: run until interrupted)
omen-rgb stream --fps 30 --seconds 5

# Stream frames from stdin, one frame per line:
#   3 values   R G B                     GPU + all named outer LEDs
#   21 values  GPU + 6 named outer LEDs  (front, chase, cpu, fan_bot, fan_mid, fan_top)
#   27 values  GPU + outer LEDs 1-8
omen-rgb stream --stdin --fps 60 < frames.txt

# Reactive sources (--seconds 0 / omitted runs until interrupted)
omen-rgb wallpaper                 # apply discovered wallpaper palette
omen-rgb wallpaper --path ~/.cache/skwd-wall-v2/colors.json
omen-rgb wallpaper --watch --interval-ms 500
omen-rgb music --fps 30 --sensitivity 8
omen-rgb screen                    # first run asks via portal; token reused
omen-rgb screen --token-path ~/.local/state/omen-rgb/screencast-restore-token --reset-token
```

Global `--bus N` forces the GPU I2C bus. `all`, `off`, `stream`, and the
reactive commands support `--no-gpu` / `--no-outer` and `--brightness 0-255`
(where applicable). `off` targets every outer LED id `1..=8`, and opens/applies
to the available device even if the GPU is missing; `all` behaves the same
way. `stream` also supports `--gpu-repeats` and `--gpu-delay-ms`.

## Provenance and licenses

- `csrc/omen_light.{cc,h}` is adapted from
  [littleblack111/omen-light](https://github.com/littleblack111/omen-light)
  (itself based on [chiahsing/omen-light](https://github.com/chiahsing/omen-light)),
  licensed under Apache-2.0; see `csrc/LICENSE` and `LICENSE`.
- `docs/gpu-diamond-protocol.md` and `docs/LICENSE-gpu-protocol` come from
  [stev0760/hp-omen-gpu-rgb](https://github.com/stev0760/hp-omen-gpu-rgb)
  (GPL-2.0 documentation).
- The Rust implementation in `src/` was written for this project.
