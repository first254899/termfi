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

impl Format {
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
