use std::{fmt, io};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    I2c {
        bus: u32,
        source: io::Error,
    },
    GpuNotFound,
    NotNvidiaAdapter {
        bus: u32,
        name: String,
    },
    NotGpuController {
        bus: u32,
        word: [u8; 4],
    },
    GpuNack {
        got: [u8; 4],
    },
    OuterOpen,
    OuterWrite,
    PipeWire(String),
    Portal(String),
    Palette(String),
    InvalidArgument(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(
                f,
                "I/O error: {err}"
            ),
            Self::I2c {
                bus,
                source,
            } => write!(
                f,
                "I2C error on bus {bus}: {source}"
            ),
            Self::GpuNotFound => write!(
                f,
                "no HP GPU diamond controller found on any NVIDIA I2C adapter"
            ),
            Self::NotNvidiaAdapter {
                bus,
                name,
            } => write!(
                f,
                "/dev/i2c-{bus} is not an NVIDIA I2C adapter (name: {name:?})"
            ),
            Self::NotGpuController {
                bus,
                word,
            } => write!(
                f,
                "device at 0x49 on /dev/i2c-{bus} did not identify as an HP diamond controller (probe readback: {word:02x?})"
            ),
            Self::GpuNack {
                got,
            } => write!(
                f,
                "GPU controller rejected lighting write (readback: {got:02x?}, expected ack 01 5a fe a5)"
            ),
            Self::OuterOpen => write!(
                f,
                "failed to open HP TracerLED HID device (103c:84fd)"
            ),
            Self::OuterWrite => write!(
                f,
                "failed to write HP TracerLED HID report"
            ),
            Self::PipeWire(msg) => write!(
                f,
                "PipeWire error: {msg}"
            ),
            Self::Portal(msg) => write!(
                f,
                "screen capture portal error: {msg}"
            ),
            Self::Palette(msg) => write!(
                f,
                "wallpaper palette error: {msg}"
            ),
            Self::InvalidArgument(msg) => write!(
                f,
                "{msg}"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::I2c {
                source,
                ..
            } => Some(source),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}
