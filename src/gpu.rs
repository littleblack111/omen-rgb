use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io,
    os::fd::AsRawFd,
    thread,
    time::Duration,
};

use crate::{color::Rgb, error::Error};

pub const ADDRESS: u16 = 0x49;
pub const DEFAULT_REPEATS: u32 = 8;
pub const DEFAULT_REPEAT_DELAY: Duration = Duration::from_millis(50);

pub const SET_HEADER: [u8; 4] = [0x06, 0x81, 0xf9, 0x7e];
pub const VERSION_HEADER: [u8; 4] = [0x07, 0x81, 0xf8, 0x7e];
pub const ACK_WORD: [u8; 4] = [0x01, 0x5a, 0xfe, 0xa5];
pub const VERSION_WORD: [u8; 4] = [0x03, 0x5b, 0xfc, 0xa4];

const VERSION_BODY: [u8; 20] = [
    0x04, 0x00, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
    0x01, 0x00, 0x00, 0x00,
];

const I2C_RDWR: libc::c_ulong = 0x0707;
const I2C_M_RD: u16 = 0x0001;

const GALAXY: [Rgb; 3] =
    [Rgb::from_hex(0xff0000), Rgb::from_hex(0x00ff00), Rgb::from_hex(0x0000ff)];
const VOLCANO: [Rgb; 3] =
    [Rgb::from_hex(0xf9350f), Rgb::from_hex(0xf9980f), Rgb::from_hex(0xf9ce0f)];
const JUNGLE: [Rgb; 3] =
    [Rgb::from_hex(0x36f90f), Rgb::from_hex(0xa0c80f), Rgb::from_hex(0xf9be0f)];
const OCEAN: [Rgb; 3] = [Rgb::from_hex(0x0ff9f9), Rgb::from_hex(0x0f0ff9), Rgb::from_hex(0x840ff9)];
const UNICORN: [Rgb; 3] =
    [Rgb::from_hex(0xec6ead), Rgb::from_hex(0xcf4ed6), Rgb::from_hex(0x6f48aa)];
const VALORANT: [Rgb; 2] = [Rgb::from_hex(0x2424ff), Rgb::from_hex(0xffffff)];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GpuMode {
    ColorCycle = 0,
    Wave = 1,
    Blink = 2,
    Breathing = 3,
    Static = 4,
    Off = 5,
}

impl GpuMode {
    pub const fn is_animated(self) -> bool {
        matches!(
            self,
            Self::ColorCycle | Self::Wave | Self::Blink | Self::Breathing
        )
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::ColorCycle => "colorcycle",
            Self::Wave => "wave",
            Self::Blink => "blink",
            Self::Breathing => "breathing",
            Self::Static => "static",
            Self::Off => "off",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "colorcycle" | "cycle" => Some(Self::ColorCycle),
            "wave" => Some(Self::Wave),
            "blink" => Some(Self::Blink),
            "breathing" => Some(Self::Breathing),
            "static" => Some(Self::Static),
            "off" => Some(Self::Off),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum GpuSpeed {
    Slow = 1,
    Medium = 3,
    Fast = 7,
}

impl GpuSpeed {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Slow => "slow",
            Self::Medium => "medium",
            Self::Fast => "fast",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "slow" => Some(Self::Slow),
            "medium" => Some(Self::Medium),
            "fast" => Some(Self::Fast),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuTheme {
    Galaxy,
    Volcano,
    Jungle,
    Ocean,
    Unicorn,
    Valorant,
}

impl GpuTheme {
    pub const ALL: [Self; 6] =
        [Self::Galaxy, Self::Volcano, Self::Jungle, Self::Ocean, Self::Unicorn, Self::Valorant];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Galaxy => "galaxy",
            Self::Volcano => "volcano",
            Self::Jungle => "jungle",
            Self::Ocean => "ocean",
            Self::Unicorn => "unicorn",
            Self::Valorant => "valorant",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|theme| theme.name() == name)
    }

    pub fn palette(self) -> &'static [Rgb] {
        match self {
            Self::Galaxy => &GALAXY,
            Self::Volcano => &VOLCANO,
            Self::Jungle => &JUNGLE,
            Self::Ocean => &OCEAN,
            Self::Unicorn => &UNICORN,
            Self::Valorant => &VALORANT,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuZone {
    pub enabled: bool,
    pub color: Rgb,
}

impl GpuZone {
    pub const OFF: Self = Self {
        enabled: false,
        color: Rgb::OFF,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuState {
    pub mode: GpuMode,
    pub brightness: u8,
    pub speed: u8,
    pub monochrome: bool,
    pub zones: [GpuZone; 4],
}

impl GpuState {
    pub const fn off() -> Self {
        Self {
            mode: GpuMode::Off,
            brightness: 0,
            speed: 0,
            monochrome: false,
            zones: [GpuZone::OFF; 4],
        }
    }

    pub const fn static_color(color: Rgb, brightness: u8) -> Self {
        Self {
            mode: GpuMode::Static,
            brightness,
            speed: 0,
            monochrome: false,
            zones: [
                GpuZone {
                    enabled: true,
                    color,
                },
                GpuZone::OFF,
                GpuZone::OFF,
                GpuZone::OFF,
            ],
        }
    }

    pub fn animated(
        mode: GpuMode,
        speed: GpuSpeed,
        palette: &[Rgb],
        brightness: u8,
        monochrome: bool,
    ) -> Result<Self, Error> {
        if !mode.is_animated() {
            return Err(
                Error::InvalidArgument(
                    format!(
                        "GPU mode {} cannot be animated; expected colorcycle, wave, blink or breathing",
                        mode.name()
                    ),
                ),
            );
        }
        if palette.is_empty() || palette.len() > 4 {
            return Err(
                Error::InvalidArgument(
                    format!(
                        "GPU palette must contain 1-4 colors, got {}",
                        palette.len()
                    ),
                ),
            );
        }

        let mut zones = [GpuZone::OFF; 4];
        for (zone, color) in zones.iter_mut().zip(palette) {
            *zone = GpuZone {
                enabled: true,
                color: *color,
            };
        }
        Ok(
            Self {
                mode,
                brightness,
                speed: speed as u8,
                monochrome,
                zones,
            },
        )
    }

    pub fn theme(
        mode: GpuMode,
        speed: GpuSpeed,
        theme: GpuTheme,
        brightness: u8,
    ) -> Result<Self, Error> {
        // HP only uses the spatial (non-monochrome) palette layout for Wave +
        // Galaxy.
        let monochrome = !(mode == GpuMode::Wave && theme == GpuTheme::Galaxy);
        Self::animated(
            mode,
            speed,
            theme.palette(),
            brightness,
            monochrome,
        )
    }

    pub fn encode(&self) -> [u8; 24] {
        let mut payload = [0u8; 24];
        payload[..4].copy_from_slice(&SET_HEADER);
        payload[4] = self.mode as u8;
        payload[5] = self.brightness;
        payload[6] = self.speed;
        payload[7] = u8::from(self.monochrome);
        for (index, zone) in self.zones.iter().enumerate() {
            let offset = 8 + index * 4;
            payload[offset] = u8::from(zone.enabled);
            payload[offset + 1] = zone.color.r;
            payload[offset + 2] = zone.color.g;
            payload[offset + 3] = zone.color.b;
        }
        payload
    }
}

pub fn version_payload() -> [u8; 24] {
    let mut payload = [0u8; 24];
    payload[..4].copy_from_slice(&VERSION_HEADER);
    payload[4..].copy_from_slice(&VERSION_BODY);
    payload
}

pub fn format_word(word: &[u8; 4]) -> String {
    let mut out = String::new();
    for (index, byte) in word.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        let _ = write!(
            out,
            "{byte:02x}"
        );
    }
    out
}

#[repr(C)]
struct I2cMsg {
    addr: u16,
    flags: u16,
    len: u16,
    buf: *mut u8,
}

#[repr(C)]
struct I2cRdwrIoctlData {
    msgs: *mut I2cMsg,
    nmsgs: u32,
}

struct I2cDev {
    file: File,
}

impl I2cDev {
    fn open(bus: u32) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(format!("/dev/i2c-{bus}"))?;
        Ok(
            Self {
                file,
            },
        )
    }

    fn write_read(&self, addr: u16, write: &[u8], read: &mut [u8]) -> io::Result<()> {
        let mut msgs = [
            I2cMsg {
                addr,
                flags: 0,
                len: write.len() as u16,
                buf: write.as_ptr() as *mut u8,
            },
            I2cMsg {
                addr,
                flags: I2C_M_RD,
                len: read.len() as u16,
                buf: read.as_mut_ptr(),
            },
        ];
        let mut data = I2cRdwrIoctlData {
            msgs: msgs.as_mut_ptr(),
            nmsgs: msgs.len() as u32,
        };
        // SAFETY: `data` and the message buffers stay alive and unaliased for
        // the duration of the ioctl; the kernel reads the write buffer and
        // fills the read buffer.
        let rc = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                I2C_RDWR as _,
                &mut data,
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn adapter_name(bus: u32) -> Option<String> {
    fs::read_to_string(format!("/sys/class/i2c-dev/i2c-{bus}/name"))
        .ok()
        .map(|name| name.trim().to_owned())
}

fn is_nvidia_adapter(name: &str) -> bool {
    name.starts_with("NVIDIA i2c adapter")
}

fn nvidia_buses() -> Vec<u32> {
    let Ok(entries) = fs::read_dir("/sys/class/i2c-dev") else {
        return Vec::new();
    };
    let mut buses = Vec::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            continue;
        };
        let Some(bus) =
            file_name.strip_prefix("i2c-").and_then(|number| number.parse::<u32>().ok())
        else {
            continue;
        };
        let Some(name) = adapter_name(bus) else {
            continue;
        };
        if is_nvidia_adapter(&name) {
            buses.push(bus);
        }
    }
    buses.sort_unstable();
    buses
}

fn is_identity_word(word: &[u8; 4]) -> bool {
    *word == VERSION_WORD || *word == ACK_WORD
}

fn probe(dev: &I2cDev, addr: u16) -> io::Result<[u8; 4]> {
    let mut readback = [0u8; 4];
    dev.write_read(
        addr,
        &version_payload(),
        &mut readback,
    )?;
    Ok(readback)
}

pub struct GpuDiamond {
    dev: I2cDev,
    bus: u32,
    address: u16,
}

impl GpuDiamond {
    pub fn detect() -> Result<Self, Error> {
        for bus in nvidia_buses() {
            let dev = match I2cDev::open(bus) {
                Ok(dev) => dev,
                Err(source) if source.kind() == io::ErrorKind::PermissionDenied => {
                    return Err(
                        Error::I2c {
                            bus,
                            source,
                        },
                    );
                }
                Err(_) => continue,
            };
            let Ok(word) = probe(
                &dev, ADDRESS,
            ) else {
                continue;
            };
            if is_identity_word(&word) {
                return Ok(
                    Self {
                        dev,
                        bus,
                        address: ADDRESS,
                    },
                );
            }
        }
        Err(Error::GpuNotFound)
    }

    pub fn open_bus(bus: u32) -> Result<Self, Error> {
        let name = adapter_name(bus).unwrap_or_default();
        if !is_nvidia_adapter(&name) {
            return Err(
                Error::NotNvidiaAdapter {
                    bus,
                    name,
                },
            );
        }
        let dev = I2cDev::open(bus).map_err(
            |source| Error::I2c {
                bus,
                source,
            },
        )?;
        let word = probe(
            &dev, ADDRESS,
        )
        .map_err(
            |source| Error::I2c {
                bus,
                source,
            },
        )?;
        if !is_identity_word(&word) {
            return Err(
                Error::NotGpuController {
                    bus,
                    word,
                },
            );
        }
        Ok(
            Self {
                dev,
                bus,
                address: ADDRESS,
            },
        )
    }

    pub fn open(bus: Option<u32>) -> Result<Self, Error> {
        match bus {
            Some(bus) => Self::open_bus(bus),
            None => Self::detect(),
        }
    }

    pub const fn bus(&self) -> u32 {
        self.bus
    }

    pub const fn address(&self) -> u16 {
        self.address
    }

    pub fn get_version(&self) -> Result<[u8; 4], Error> {
        probe(
            &self.dev,
            self.address,
        )
        .map_err(
            |source| Error::I2c {
                bus: self.bus,
                source,
            },
        )
    }

    pub fn write_once(&self, state: &GpuState) -> Result<[u8; 4], Error> {
        let mut readback = [0u8; 4];
        self.dev
            .write_read(
                self.address,
                &state.encode(),
                &mut readback,
            )
            .map_err(
                |source| Error::I2c {
                    bus: self.bus,
                    source,
                },
            )?;
        Ok(readback)
    }

    pub fn send(&self, state: &GpuState) -> Result<(), Error> {
        let readback = self.write_once(state)?;
        if readback != ACK_WORD {
            return Err(
                Error::GpuNack {
                    got: readback,
                },
            );
        }
        Ok(())
    }

    pub fn commit(
        &self,
        state: &GpuState,
        repeats: u32,
        repeat_delay: Duration,
    ) -> Result<(), Error> {
        let repeats = repeats.max(1);
        for index in 0..repeats {
            self.send(state)?;
            if index + 1 < repeats && !repeat_delay.is_zero() {
                thread::sleep(repeat_delay);
            }
        }
        Ok(())
    }

    pub fn apply(&self, state: &GpuState) -> Result<(), Error> {
        self.commit(
            state,
            DEFAULT_REPEATS,
            DEFAULT_REPEAT_DELAY,
        )
    }

    pub fn off(&self) -> Result<(), Error> {
        self.apply(&GpuState::off())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_payload_matches_spec() {
        assert_eq!(
            version_payload(),
            [
                0x07, 0x81, 0xf8, 0x7e, 0x04, 0x00, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00,
                0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
            ]
        );
    }

    #[test]
    fn off_encoding() {
        assert_eq!(
            GpuState::off().encode(),
            [
                0x06, 0x81, 0xf9, 0x7e, 0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ]
        );
    }

    #[test]
    fn static_encoding_uses_slot_zero_only() {
        let state = GpuState::static_color(
            Rgb::new(
                255, 0, 0,
            ),
            255,
        );
        assert_eq!(
            state.encode(),
            [
                0x06, 0x81, 0xf9, 0x7e, 0x04, 0xff, 0x00, 0x00, 0x01, 0xff, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ]
        );
    }

    #[test]
    fn wave_galaxy_is_spatial() {
        let state = GpuState::theme(
            GpuMode::Wave,
            GpuSpeed::Fast,
            GpuTheme::Galaxy,
            128,
        )
        .unwrap();
        assert_eq!(
            state.mode as u8,
            1
        );
        assert_eq!(
            state.brightness,
            128
        );
        assert_eq!(
            state.speed,
            7
        );
        assert!(!state.monochrome);
        assert!(state.zones[0..3].iter().all(|zone| zone.enabled));
        assert_eq!(
            state.zones[0].color,
            Rgb::from_hex(0xff0000)
        );
        assert_eq!(
            state.zones[1].color,
            Rgb::from_hex(0x00ff00)
        );
        assert_eq!(
            state.zones[2].color,
            Rgb::from_hex(0x0000ff)
        );
        assert_eq!(
            state.zones[3],
            GpuZone::OFF
        );
    }

    #[test]
    fn other_hp_themes_are_monochrome() {
        let breathing = GpuState::theme(
            GpuMode::Breathing,
            GpuSpeed::Slow,
            GpuTheme::Galaxy,
            255,
        )
        .unwrap();
        assert!(breathing.monochrome);
        let wave_ocean = GpuState::theme(
            GpuMode::Wave,
            GpuSpeed::Medium,
            GpuTheme::Ocean,
            255,
        )
        .unwrap();
        assert!(wave_ocean.monochrome);
        assert_eq!(
            wave_ocean.speed,
            3
        );
        let valorant = GpuState::theme(
            GpuMode::ColorCycle,
            GpuSpeed::Slow,
            GpuTheme::Valorant,
            255,
        )
        .unwrap();
        assert!(valorant.zones[0].enabled);
        assert!(valorant.zones[1].enabled);
        assert!(!valorant.zones[2].enabled);
    }

    #[test]
    fn animated_validates_mode_and_palette() {
        assert!(
            GpuState::animated(
                GpuMode::Static,
                GpuSpeed::Slow,
                &[Rgb::WHITE],
                255,
                true
            )
            .is_err()
        );
        assert!(
            GpuState::animated(
                GpuMode::Wave,
                GpuSpeed::Slow,
                &[],
                255,
                true
            )
            .is_err()
        );
        let five = [Rgb::WHITE; 5];
        assert!(
            GpuState::animated(
                GpuMode::Wave,
                GpuSpeed::Slow,
                &five,
                255,
                true
            )
            .is_err()
        );
        let four = [Rgb::WHITE; 4];
        assert!(
            GpuState::animated(
                GpuMode::Blink,
                GpuSpeed::Slow,
                &four,
                255,
                true
            )
            .is_ok()
        );
    }

    #[test]
    fn format_word_is_hex_bytes() {
        assert_eq!(
            format_word(&VERSION_WORD),
            "03 5b fc a4"
        );
    }
}
