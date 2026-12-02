use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use std::collections::VecDeque;
use std::error::Error;
use std::sync::{Arc, Mutex};

const SOURCE_RATE: u32 = 32768;
const CAPACITY: usize = 4096; // 125 ms in source frames
type Frame = [i16; 2];

struct Buffer {
    frames: VecDeque<Frame>,
    phase: u64,
}

impl Buffer {
    fn new() -> Self {
        Self {
            frames: VecDeque::with_capacity(CAPACITY),
            phase: 0,
        }
    }

    fn push(&mut self, input: &[Frame]) {
        let free = CAPACITY - self.frames.len();
        self.frames.extend(input.iter().take(free).copied());
    }

    fn render<T: SizedSample + FromSample<i16>>(
        &mut self,
        output: &mut [T],
        channels: usize,
        rate: u32,
    ) {
        let rate = u64::from(rate);
        for frame in output.chunks_exact_mut(channels) {
            let Some(&a) = self.frames.front() else {
                self.phase = 0;
                frame.fill(T::EQUILIBRIUM);
                continue;
            };
            let b = self.frames.get(1).copied().unwrap_or(a);
            let interpolate = |i: usize| {
                let delta = i64::from(b[i]) - i64::from(a[i]);
                i64::from(a[i]) + delta * self.phase as i64 / rate as i64
            };
            let (left, right) = (interpolate(0), interpolate(1));
            if channels == 1 {
                frame[0] = T::from_sample(((left + right) / 2) as i16);
            } else {
                frame[0] = T::from_sample(left as i16);
                frame[1] = T::from_sample(right as i16);
                frame[2..].fill(T::EQUILIBRIUM);
            }
            self.phase += u64::from(SOURCE_RATE);
            let consumed = (self.phase / rate) as usize;
            self.frames.drain(..consumed.min(self.frames.len()));
            self.phase %= rate;
        }
    }
}

pub(super) struct Output {
    _stream: cpal::Stream,
    buffer: Arc<Mutex<Buffer>>,
}

impl Output {
    pub(super) fn open() -> Result<Self, Box<dyn Error>> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("没有默认输出设备")?;
        let default = device.default_output_config()?;
        let config = default.config();
        let buffer = Arc::new(Mutex::new(Buffer::new()));
        let stream = match default.sample_format() {
            SampleFormat::F32 => stream::<f32>(&device, &config, buffer.clone()),
            SampleFormat::I16 => stream::<i16>(&device, &config, buffer.clone()),
            SampleFormat::U16 => stream::<u16>(&device, &config, buffer.clone()),
            SampleFormat::I32 => stream::<i32>(&device, &config, buffer.clone()),
            format => return Err(format!("不支持的设备采样格式 {format}").into()),
        }?;
        stream.play()?;
        Ok(Self {
            _stream: stream,
            buffer,
        })
    }

    pub(super) fn push(&self, input: &[Frame]) {
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.push(input);
        }
    }
}

fn stream<T: SizedSample + FromSample<i16>>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    buffer: Arc<Mutex<Buffer>>,
) -> Result<cpal::Stream, cpal::BuildStreamError> {
    let channels = usize::from(config.channels);
    let rate = config.sample_rate.0;
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            if let Ok(mut queue) = buffer.try_lock() {
                queue.render(data, channels, rate);
            } else {
                data.fill(T::EQUILIBRIUM);
            }
        },
        |e| eprintln!("音频流错误：{e}"),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gba_pulse_reaches_a_48khz_float_output() {
        let mut bus = gba_cpu::Bus::new(&[]);
        for (address, value) in [
            (0x0400_0084, 0x80),
            (0x0400_0080, 0x1070),
            (0x0400_0082, 2),
            (0x0400_0062, 0xF0BF),
            (0x0400_0064, 0x8700),
        ] {
            bus.write_half(address, value).unwrap();
        }
        bus.advance(512 * 512).unwrap();
        let mut buffer = Buffer::new();
        buffer.push(&bus.take_audio_samples());
        let mut output = [0.0f32; 750 * 2];
        buffer.render(&mut output, 2, 48000);
        assert!(buffer.frames.is_empty());
        assert!(output.chunks_exact(2).all(|frame| frame[1] == 0.0));
        assert!(output.chunks_exact(2).any(|frame| frame[0] > 0.0));
        assert!(output.chunks_exact(2).any(|frame| frame[0] < 0.0));
    }

    #[test]
    fn resamples_across_callbacks_and_fills_silence() {
        let mut buffer = Buffer::new();
        buffer.push(&[[0, 0], [100, -200]]);
        let mut first = [9i16; 2];
        buffer.render(&mut first, 2, SOURCE_RATE * 2);
        assert_eq!(first, [0, 0]);
        let mut rest = [9i16; 8];
        buffer.render(&mut rest, 2, SOURCE_RATE * 2);
        assert_eq!(rest, [50, -100, 100, -200, 100, -200, 0, 0]);
    }

    #[test]
    fn full_buffer_drops_excess_and_accepts_more_after_playback() {
        let mut buffer = Buffer::new();
        buffer.push(&vec![[1, 2]; CAPACITY + 1]);
        buffer.push(&[[3, 4]]);
        assert_eq!(buffer.frames.len(), CAPACITY);
        let mut frame = [0i16; 2];
        buffer.render(&mut frame, 2, SOURCE_RATE);
        assert_eq!(frame, [1, 2]);
        buffer.push(&[[5, 6]]);
        assert_eq!(buffer.frames.back(), Some(&[5, 6]));
    }
}
