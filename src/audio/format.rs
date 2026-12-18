use symphonia::core::audio::{Channels, GenericAudioBufferRef, sample::SampleFormat};

#[derive(Clone, Debug)]
pub(super) struct Format {
    pub rate: u32,
    pub channels: Channels,
    pub storage: SampleFormat,
    pub valid_bits: Option<u32>,
}

impl PartialEq for Format {
    fn eq(&self, other: &Self) -> bool {
        self.rate == other.rate
            && self.channels == other.channels
            && self.valid_bits == other.valid_bits
            && std::mem::discriminant(&self.storage) == std::mem::discriminant(&other.storage)
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Pcm {
    pub rate: u32,
    pub channels: u16,
    pub valid: u16,
    pub source_bytes: usize,
}

impl Pcm {
    // Symphonia delivers little-endian samples with valid bits left aligned.
    pub fn pack(self, input: &[u8], storage: u16) -> std::io::Result<Vec<u8>> {
        if !(storage == self.valid || (self.valid == 24 && storage == 32))
            || !input
                .len()
                .is_multiple_of(self.source_bytes * usize::from(self.channels))
        {
            return Err(std::io::Error::other(
                "Inexact PCM container or partial frame",
            ));
        }
        let width = usize::from(storage / 8);
        let valid = usize::from(self.valid / 8);
        let mut output = Vec::with_capacity(input.len() / self.source_bytes * width);
        for sample in input.chunks_exact(self.source_bytes) {
            let (low, high) = sample.split_at(self.source_bytes - valid);
            if low.iter().any(|&v| v != 0) {
                return Err(std::io::Error::other(
                    "Nonzero bits below declared PCM precision",
                ));
            }
            if width > valid {
                output.push(0);
            }
            output.extend_from_slice(high);
        }
        Ok(output)
    }
}

impl Format {
    pub(super) fn strict_pcm(&self) -> std::io::Result<Pcm> {
        use symphonia::core::audio::Position;
        let channels = self.channels.count();
        let valid = self.valid_bits.unwrap_or(0);
        if !matches!(
            self.storage,
            SampleFormat::S16 | SampleFormat::S24 | SampleFormat::S32
        ) || !matches!(valid, 16 | 24 | 32)
            || valid > self.sample_width() as u32 * 8
        {
            return Err(std::io::Error::other(
                "Need signed PCM with 16, 24 or 32 known valid bits",
            ));
        }
        if !(8000..=384000).contains(&self.rate) {
            return Err(std::io::Error::other("Unsupported PCM sample rate"));
        }
        if !(1..=2).contains(&channels)
            || !matches!(&self.channels, Channels::Positioned(p)
            if (channels == 1 && *p == Position::FRONT_CENTER)
                || (channels == 2 && Some(*p) == Position::from_wave_channel_count(2)))
        {
            return Err(std::io::Error::other(
                "Need center mono or ordered front left/right stereo",
            ));
        }
        Ok(Pcm {
            rate: self.rate,
            channels: channels as u16,
            valid: valid as u16,
            source_bytes: self.sample_width(),
        })
    }

    pub fn sample_width(&self) -> usize {
        use SampleFormat::*;
        match self.storage {
            U8 | S8 => 1,
            U16 | S16 => 2,
            U24 | S24 => 3,
            U32 | S32 | F32 => 4,
            F64 => 8,
        }
    }

    pub fn silence(&self) -> Vec<u8> {
        use SampleFormat::*;
        let width = self.sample_width();
        let mut sample = vec![0; width];
        if matches!(self.storage, U8 | U16 | U24 | U32) {
            sample[width - 1] = 128
        }
        sample.repeat(self.channels.count())
    }

    pub fn from_buffer(
        buffer: &GenericAudioBufferRef<'_>,
        valid_bits: Option<u32>,
    ) -> Option<Self> {
        use GenericAudioBufferRef::*;
        let (storage, width) = match buffer {
            U8(_) => (SampleFormat::U8, 8),
            U16(_) => (SampleFormat::U16, 16),
            U24(_) => (SampleFormat::U24, 24),
            U32(_) => (SampleFormat::U32, 32),
            S8(_) => (SampleFormat::S8, 8),
            S16(_) => (SampleFormat::S16, 16),
            S24(_) => (SampleFormat::S24, 24),
            S32(_) => (SampleFormat::S32, 32),
            F32(_) => (SampleFormat::F32, 32),
            F64(_) => (SampleFormat::F64, 64),
        };
        let spec = buffer.spec();
        let channels = spec.channels();
        if spec.rate() == 0
            || !(1..=64).contains(&channels.count())
            || valid_bits.is_some_and(|bits| bits == 0 || bits > width)
        {
            return None;
        }
        Some(Self {
            rate: spec.rate(),
            channels: channels.clone(),
            storage,
            valid_bits,
        })
    }
}
