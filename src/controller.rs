use std::time::Duration;

use crate::{
    color::Rgb,
    error::Error,
    gpu::{DEFAULT_REPEAT_DELAY, DEFAULT_REPEATS, GpuDiamond, GpuState},
    outer::{OuterLed, OuterLight, OuterPower},
};

#[derive(Clone, Copy, Debug)]
pub struct FrameOptions {
    pub gpu_repeats: u32,
    pub gpu_repeat_delay: Duration,
    pub gpu_brightness: u8,
    pub outer_power: OuterPower,
}

impl Default for FrameOptions {
    fn default() -> Self {
        Self {
            gpu_repeats: DEFAULT_REPEATS,
            gpu_repeat_delay: DEFAULT_REPEAT_DELAY,
            gpu_brightness: 255,
            outer_power: OuterPower::On,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub gpu: Option<Rgb>,
    pub outer: [Option<Rgb>; 8],
}

impl Frame {
    pub fn solid(color: Rgb) -> Self {
        Self::default().with_gpu(color).with_all_outer(color)
    }

    pub fn with_gpu(mut self, color: Rgb) -> Self {
        self.gpu = Some(color);
        self
    }

    pub fn with_outer(mut self, led: OuterLed, color: Rgb) -> Self {
        self.outer[led.index()] = Some(color);
        self
    }

    pub fn with_all_outer(mut self, color: Rgb) -> Self {
        for led in OuterLed::NAMED {
            self.outer[led.index()] = Some(color);
        }
        self
    }

    pub fn outer(&self, led: OuterLed) -> Option<Rgb> {
        self.outer[led.index()]
    }
}

pub struct Controller {
    gpu: Option<GpuDiamond>,
    outer: Option<OuterLight>,
}

impl Controller {
    pub fn open() -> Result<Self, Error> {
        Self::open_with_bus(None)
    }

    pub fn open_with_bus(bus: Option<u32>) -> Result<Self, Error> {
        let gpu = GpuDiamond::open(bus)?;
        let outer = OuterLight::open()?;
        Ok(
            Self {
                gpu: Some(gpu),
                outer: Some(outer),
            },
        )
    }

    pub fn from_parts(gpu: Option<GpuDiamond>, outer: Option<OuterLight>) -> Self {
        Self {
            gpu,
            outer,
        }
    }

    pub fn gpu(&self) -> Option<&GpuDiamond> {
        self.gpu.as_ref()
    }

    pub fn outer(&self) -> Option<&OuterLight> {
        self.outer.as_ref()
    }

    pub fn outer_mut(&mut self) -> Option<&mut OuterLight> {
        self.outer.as_mut()
    }

    pub fn all_off(&mut self) -> Result<(), Error> {
        let mut error = None;
        if let Some(gpu) = &self.gpu
            && let Err(err) = gpu.apply(&GpuState::off())
        {
            error = Some(err);
        }
        if let Some(outer) = &mut self.outer {
            for led in OuterLed::NAMED {
                if let Err(err) = outer.set_off(
                    led,
                    OuterPower::On,
                ) && error.is_none()
                {
                    error = Some(err);
                }
            }
        }
        match error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    pub fn apply_frame(&mut self, frame: &Frame, options: &FrameOptions) -> Result<(), Error> {
        let mut outer_cache = [None; 8];
        self.apply_frame_cached(
            frame,
            options,
            &mut outer_cache,
        )
    }

    pub(crate) fn apply_frame_cached(
        &mut self,
        frame: &Frame,
        options: &FrameOptions,
        outer_cache: &mut [Option<Rgb>; 8],
    ) -> Result<(), Error> {
        let mut error = None;
        if let (Some(color), Some(gpu)) = (
            frame.gpu, &self.gpu,
        ) {
            let state = GpuState::static_color(
                color,
                options.gpu_brightness,
            );
            if let Err(err) = gpu.commit(
                &state,
                options.gpu_repeats,
                options.gpu_repeat_delay,
            ) {
                error = Some(err);
            }
        }
        if let Some(outer) = &mut self.outer {
            for (index, color) in frame.outer.iter().enumerate() {
                let Some(color) = *color else {
                    continue;
                };
                if outer_cache[index] == Some(color) {
                    continue;
                }
                let Some(led) = OuterLed::from_id(index as u8 + 1) else {
                    continue;
                };
                match outer.set_static(
                    led,
                    options.outer_power,
                    color,
                ) {
                    Ok(()) => outer_cache[index] = Some(color),
                    Err(err) =>
                        if error.is_none() {
                            error = Some(err);
                        },
                }
            }
        }
        match error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solid_frame_targets_gpu_and_named_outer_leds() {
        let frame = Frame::solid(
            Rgb::new(
                10, 20, 30,
            ),
        );
        assert_eq!(
            frame.gpu,
            Some(
                Rgb::new(
                    10, 20, 30
                )
            )
        );
        for led in OuterLed::NAMED {
            assert_eq!(
                frame.outer(led),
                Some(
                    Rgb::new(
                        10, 20, 30
                    )
                )
            );
        }
        assert_eq!(
            frame.outer[OuterLed::from_id(3).unwrap().index()],
            None
        );
        assert_eq!(
            frame.outer[OuterLed::from_id(8).unwrap().index()],
            None
        );
    }

    #[test]
    fn partial_frame_leaves_other_outputs_unset() {
        let frame = Frame::default()
            .with_gpu(
                Rgb::new(
                    1, 2, 3,
                ),
            )
            .with_outer(
                OuterLed::FAN_TOP,
                Rgb::new(
                    4, 5, 6,
                ),
            );
        assert_eq!(
            frame.gpu,
            Some(
                Rgb::new(
                    1, 2, 3
                )
            )
        );
        assert_eq!(
            frame.outer(OuterLed::FAN_TOP),
            Some(
                Rgb::new(
                    4, 5, 6
                )
            )
        );
        assert_eq!(
            frame.outer(OuterLed::FRONT),
            None
        );
    }
}
