//! Control HP OMEN case/outer lighting (HP TracerLED HID device) and the
//! diamond RGB of HP's OEM RTX 4080 SUPER (proprietary HP I2C protocol),
//! with a frame-based streaming engine for real-time effects.

pub mod color;
pub mod controller;
pub mod error;
pub mod gpu;
pub mod music;
pub mod outer;
pub mod reactive;
pub mod screen;
pub mod stream;
pub mod wallpaper;

pub use color::Rgb;
pub use controller::{Controller, Frame, FrameOptions};
pub use error::Error;
pub use gpu::{GpuDiamond, GpuMode, GpuSpeed, GpuState, GpuTheme, GpuZone};
pub use music::MusicConfig;
pub use outer::{
    OuterAnimation, OuterLed, OuterLight, OuterMode, OuterPower, OuterSpeed, OuterTheme,
};
pub use reactive::SourceHandle;
pub use screen::ScreenConfig;
pub use stream::{FrameSender, Stream, StreamConfig};
pub use wallpaper::Palette;
