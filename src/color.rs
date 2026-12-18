#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const OFF: Self = Self::new(
        0, 0, 0,
    );
    pub const WHITE: Self = Self::new(
        255, 255, 255,
    );

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self {
            r,
            g,
            b,
        }
    }

    pub const fn from_hex(hex: u32) -> Self {
        Self {
            r: ((hex >> 16) & 0xff) as u8,
            g: ((hex >> 8) & 0xff) as u8,
            b: (hex & 0xff) as u8,
        }
    }

    pub fn from_hsv(hue: f32, saturation: f32, value: f32) -> Self {
        let h = hue.rem_euclid(360.0) / 60.0;
        let s = saturation.clamp(
            0.0, 1.0,
        );
        let v = value.clamp(
            0.0, 1.0,
        );
        let c = v * s;
        let x = c * (1.0 - ((h % 2.0) - 1.0).abs());
        let m = v - c;
        let (r, g, b) = match h as u32 {
            0 => (
                c, x, 0.0,
            ),
            1 => (
                x, c, 0.0,
            ),
            2 => (
                0.0, c, x,
            ),
            3 => (
                0.0, x, c,
            ),
            4 => (
                x, 0.0, c,
            ),
            _ => (
                c, 0.0, x,
            ),
        };
        Self {
            r: ((r + m) * 255.0).round() as u8,
            g: ((g + m) * 255.0).round() as u8,
            b: ((b + m) * 255.0).round() as u8,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Rgb;

    #[test]
    fn hex_to_rgb() {
        assert_eq!(
            Rgb::from_hex(0xff0000),
            Rgb::new(
                255, 0, 0
            )
        );
        assert_eq!(
            Rgb::from_hex(0x00ff00),
            Rgb::new(
                0, 255, 0
            )
        );
        assert_eq!(
            Rgb::from_hex(0x0000ff),
            Rgb::new(
                0, 0, 255
            )
        );
        assert_eq!(
            Rgb::from_hex(0xec6ead),
            Rgb::new(
                0xec, 0x6e, 0xad
            )
        );
    }

    #[test]
    fn hsv_primaries_and_wrap() {
        assert_eq!(
            Rgb::from_hsv(
                0.0, 1.0, 1.0
            ),
            Rgb::new(
                255, 0, 0
            )
        );
        assert_eq!(
            Rgb::from_hsv(
                120.0, 1.0, 1.0
            ),
            Rgb::new(
                0, 255, 0
            )
        );
        assert_eq!(
            Rgb::from_hsv(
                240.0, 1.0, 1.0
            ),
            Rgb::new(
                0, 0, 255
            )
        );
        assert_eq!(
            Rgb::from_hsv(
                360.0, 1.0, 1.0
            ),
            Rgb::new(
                255, 0, 0
            )
        );
        assert_eq!(
            Rgb::from_hsv(
                -120.0, 1.0, 1.0
            ),
            Rgb::new(
                0, 0, 255
            )
        );
        assert_eq!(
            Rgb::from_hsv(
                200.0, 0.0, 1.0
            ),
            Rgb::new(
                255, 255, 255
            )
        );
        assert_eq!(
            Rgb::from_hsv(
                200.0, 1.0, 0.0
            ),
            Rgb::OFF
        );
    }
}
