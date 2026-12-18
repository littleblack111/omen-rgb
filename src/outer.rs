use std::ffi::{c_int, c_void};

use crate::{color::Rgb, error::Error};

pub const MAX_CUSTOM_COLORS: usize = 6;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct OmenLightColor {
    r: u8,
    g: u8,
    b: u8,
}

impl From<Rgb> for OmenLightColor {
    fn from(color: Rgb) -> Self {
        Self {
            r: color.r,
            g: color.g,
            b: color.b,
        }
    }
}

unsafe extern "C" {
    fn omen_light_open() -> *mut c_void;
    fn omen_light_close(handle: *mut c_void);
    fn omen_light_send_off(handle: *mut c_void, led: u8, power: u8) -> c_int;
    fn omen_light_send_static(
        handle: *mut c_void,
        led: u8,
        power: u8,
        color: OmenLightColor,
    ) -> c_int;
    fn omen_light_send_changing(
        handle: *mut c_void,
        led: u8,
        power: u8,
        mode: u8,
        speed: u8,
        theme: u8,
        colors: *const OmenLightColor,
        color_count: usize,
    ) -> c_int;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OuterLed(u8);

impl OuterLed {
    pub const FRONT: Self = Self(1);
    pub const CHASE: Self = Self(2);
    pub const CPU: Self = Self(4);
    pub const FAN_BOTTOM: Self = Self(5);
    pub const FAN_MIDDLE: Self = Self(6);
    pub const FAN_TOP: Self = Self(7);
    pub const NAMED: [Self; 6] =
        [Self::FRONT, Self::CHASE, Self::CPU, Self::FAN_BOTTOM, Self::FAN_MIDDLE, Self::FAN_TOP];
    pub const ALL: [Self; 8] =
        [Self(1), Self(2), Self(3), Self(4), Self(5), Self(6), Self(7), Self(8)];

    pub const fn from_id(id: u8) -> Option<Self> {
        if id >= 1 && id <= 8 { Some(Self(id)) } else { None }
    }

    pub fn new(id: u8) -> Result<Self, Error> {
        Self::from_id(id)
            .ok_or_else(|| Error::InvalidArgument(format!("outer LED id must be 1-8, got {id}")))
    }

    pub const fn id(self) -> u8 {
        self.0
    }

    pub const fn index(self) -> usize {
        (self.0 - 1) as usize
    }

    pub const fn name(self) -> Option<&'static str> {
        match self.0 {
            1 => Some("front"),
            2 => Some("chase"),
            4 => Some("cpu"),
            5 => Some("fan_bot"),
            6 => Some("fan_mid"),
            7 => Some("fan_top"),
            _ => None,
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "front" => Some(Self::FRONT),
            "chase" => Some(Self::CHASE),
            "cpu" => Some(Self::CPU),
            "fan_bot" => Some(Self::FAN_BOTTOM),
            "fan_mid" => Some(Self::FAN_MIDDLE),
            "fan_top" => Some(Self::FAN_TOP),
            _ => value.parse::<u8>().ok().and_then(Self::from_id),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum OuterPower {
    #[default]
    On = 1,
    Suspend = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OuterAnimation {
    Breathing = 6,
    Cycle = 7,
    Blinking = 8,
}

impl OuterAnimation {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "breathing" => Some(Self::Breathing),
            "cycle" => Some(Self::Cycle),
            "blinking" => Some(Self::Blinking),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OuterSpeed {
    Slow = 1,
    Medium = 2,
    Fast = 3,
}

impl OuterSpeed {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "slow" => Some(Self::Slow),
            "medium" => Some(Self::Medium),
            "fast" => Some(Self::Fast),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OuterTheme {
    Custom(Vec<Rgb>),
    Galaxy,
    Volcano,
    Jungo,
    Ocean,
    Unicorn,
}

impl OuterTheme {
    pub const BUILTIN: [Self; 5] =
        [Self::Galaxy, Self::Volcano, Self::Jungo, Self::Ocean, Self::Unicorn];

    pub fn custom(colors: impl Into<Vec<Rgb>>) -> Result<Self, Error> {
        let colors = colors.into();
        if colors.is_empty() || colors.len() > MAX_CUSTOM_COLORS {
            return Err(
                Error::InvalidArgument(
                    format!(
                        "custom outer theme needs 1-{MAX_CUSTOM_COLORS} colors, got {}",
                        colors.len()
                    ),
                ),
            );
        }
        Ok(Self::Custom(colors))
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "galaxy" => Some(Self::Galaxy),
            "volcano" => Some(Self::Volcano),
            "jungo" => Some(Self::Jungo),
            "ocean" => Some(Self::Ocean),
            "unicorn" => Some(Self::Unicorn),
            _ => None,
        }
    }

    fn theme_id(&self) -> u8 {
        match self {
            Self::Custom(_) => 0,
            Self::Galaxy => 1,
            Self::Volcano => 2,
            Self::Jungo => 3,
            Self::Ocean => 4,
            Self::Unicorn => 5,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OuterMode {
    Off,
    Static(Rgb),
    Effect {
        animation: OuterAnimation,
        speed: OuterSpeed,
        theme: OuterTheme,
    },
}

pub struct OuterLight {
    handle: *mut c_void,
}

// SAFETY: the HID handle is only accessed through `&mut self` methods, so
// moving an `OuterLight` to another thread cannot cause concurrent access.
unsafe impl Send for OuterLight {}

impl OuterLight {
    pub fn open() -> Result<Self, Error> {
        let handle = unsafe { omen_light_open() };
        if handle.is_null() {
            return Err(Error::OuterOpen);
        }
        Ok(
            Self {
                handle,
            },
        )
    }

    pub fn set_off(&mut self, led: OuterLed, power: OuterPower) -> Result<(), Error> {
        let rc = unsafe {
            omen_light_send_off(
                self.handle,
                led.id(),
                power as u8,
            )
        };
        check(rc)
    }

    pub fn set_static(
        &mut self,
        led: OuterLed,
        power: OuterPower,
        color: Rgb,
    ) -> Result<(), Error> {
        let rc = unsafe {
            omen_light_send_static(
                self.handle,
                led.id(),
                power as u8,
                color.into(),
            )
        };
        check(rc)
    }

    pub fn set_effect(
        &mut self,
        led: OuterLed,
        power: OuterPower,
        animation: OuterAnimation,
        speed: OuterSpeed,
        theme: &OuterTheme,
    ) -> Result<(), Error> {
        let (theme_id, custom) = match theme {
            OuterTheme::Custom(colors) => {
                if colors.is_empty() || colors.len() > MAX_CUSTOM_COLORS {
                    return Err(
                        Error::InvalidArgument(
                            format!(
                                "custom outer theme needs 1-{MAX_CUSTOM_COLORS} colors, got {}",
                                colors.len()
                            ),
                        ),
                    );
                }
                (
                    0u8,
                    Some(colors.as_slice()),
                )
            }
            other => (
                other.theme_id(),
                None,
            ),
        };
        let ffi_colors: Vec<OmenLightColor> = custom
            .map(|colors| colors.iter().map(|&color| color.into()).collect())
            .unwrap_or_default();
        let (ptr, count) = if ffi_colors.is_empty() {
            (
                std::ptr::null(),
                0,
            )
        } else {
            (
                ffi_colors.as_ptr(),
                ffi_colors.len(),
            )
        };
        let rc = unsafe {
            omen_light_send_changing(
                self.handle,
                led.id(),
                power as u8,
                animation as u8,
                speed as u8,
                theme_id,
                ptr,
                count,
            )
        };
        check(rc)
    }

    pub fn apply(
        &mut self,
        led: OuterLed,
        power: OuterPower,
        mode: &OuterMode,
    ) -> Result<(), Error> {
        match mode {
            OuterMode::Off => self.set_off(
                led, power,
            ),
            OuterMode::Static(color) => self.set_static(
                led, power, *color,
            ),
            OuterMode::Effect {
                animation,
                speed,
                theme,
            } => self.set_effect(
                led, power, *animation, *speed, theme,
            ),
        }
    }
}

impl Drop for OuterLight {
    fn drop(&mut self) {
        unsafe { omen_light_close(self.handle) };
    }
}

fn check(rc: c_int) -> Result<(), Error> {
    if rc == 0 { Ok(()) } else { Err(Error::OuterWrite) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn led_names_and_ids() {
        assert_eq!(
            OuterLed::parse("front"),
            Some(OuterLed::FRONT)
        );
        assert_eq!(
            OuterLed::parse("fan_mid"),
            Some(OuterLed::FAN_MIDDLE)
        );
        assert_eq!(
            OuterLed::parse("3"),
            OuterLed::from_id(3)
        );
        assert_eq!(
            OuterLed::parse("8"),
            OuterLed::from_id(8)
        );
        assert_eq!(
            OuterLed::parse("9"),
            None
        );
        assert_eq!(
            OuterLed::parse("0"),
            None
        );
        assert_eq!(
            OuterLed::parse("all"),
            None
        );
        assert_eq!(
            OuterLed::FAN_TOP.id(),
            7
        );
        assert_eq!(
            OuterLed::FAN_TOP.index(),
            6
        );
        assert_eq!(
            OuterLed::CPU.name(),
            Some("cpu")
        );
        assert_eq!(
            OuterLed::from_id(3).unwrap().name(),
            None
        );
        assert_eq!(
            OuterLed::ALL.iter().map(|led| led.id()).collect::<Vec<_>>(),
            (1..=8).collect::<Vec<_>>()
        );
    }

    #[test]
    fn custom_theme_enforces_color_count() {
        assert!(OuterTheme::custom(Vec::new()).is_err());
        assert!(OuterTheme::custom(vec![Rgb::WHITE; 7]).is_err());
        let theme = OuterTheme::custom(
            vec![
                Rgb::new(
                    255, 0, 0,
                ),
                Rgb::new(
                    0, 0, 255,
                ),
            ],
        )
        .unwrap();
        assert_eq!(
            theme.theme_id(),
            0
        );
        assert_eq!(
            OuterTheme::Galaxy.theme_id(),
            1
        );
        assert_eq!(
            OuterTheme::Unicorn.theme_id(),
            5
        );
        assert_eq!(
            OuterTheme::from_name("jungo"),
            Some(OuterTheme::Jungo)
        );
    }
}
