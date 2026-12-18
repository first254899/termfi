//! Exclusive format negotiation only. No Start, render buffers or shared fallback.
use super::{decode::Decoder, format::Pcm};
use std::{io, path::PathBuf, thread};
use windows::{
    Win32::{
        Foundation::{S_FALSE, S_OK},
        Media::{
            Audio::*,
            KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE},
        },
        System::Com::*,
    },
    core::HRESULT,
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed only after successful initialization on this thread.
        unsafe { CoUninitialize() }
    }
}

fn refusal(hr: HRESULT) -> io::Error {
    let reason = match hr {
        AUDCLNT_E_DEVICE_IN_USE => "Endpoint busy",
        AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => "Exclusive mode disabled",
        AUDCLNT_E_DEVICE_INVALIDATED => "Endpoint disconnected",
        AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => "Buffer alignment retry failed",
        AUDCLNT_E_UNSUPPORTED_FORMAT | S_FALSE => "Exact PCM format unsupported",
        _ => "Exclusive probe failed",
    };
    io::Error::other(format!("{reason} (0x{:08X})", hr.0))
}

fn wave(p: Pcm, bits: u16, legacy: bool) -> WAVEFORMATEXTENSIBLE {
    let align = p.channels * (bits / 8);
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: if legacy {
                WAVE_FORMAT_PCM
            } else {
                WAVE_FORMAT_EXTENSIBLE
            } as u16,
            nChannels: p.channels,
            nSamplesPerSec: p.rate,
            nAvgBytesPerSec: p.rate * u32::from(align),
            nBlockAlign: align,
            wBitsPerSample: bits,
            cbSize: if legacy { 0 } else { 22 },
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: p.valid,
        },
        dwChannelMask: if p.channels == 1 { 4 } else { 3 },
        SubFormat: KSDATAFORMAT_SUBTYPE_PCM,
    }
}

fn choose(
    p: Pcm,
    mut supported: impl FnMut(&WAVEFORMATEXTENSIBLE) -> HRESULT,
) -> io::Result<WAVEFORMATEXTENSIBLE> {
    for (bits, legacy) in [
        (p.valid, false),
        (if p.valid == 24 { 32 } else { 0 }, false),
        (p.valid, true),
    ] {
        if bits == 0 {
            continue;
        }
        let fmt = wave(p, bits, legacy);
        match supported(&fmt) {
            S_OK => return Ok(fmt),
            S_FALSE | AUDCLNT_E_UNSUPPORTED_FORMAT => (),
            other => return Err(refusal(other)),
        }
    }
    Err(refusal(AUDCLNT_E_UNSUPPORTED_FORMAT))
}

fn initialize(
    rate: u32,
    align: u16,
    period: i64,
    mut attempt: impl FnMut(i64) -> Result<(u32, bool), HRESULT>,
) -> io::Result<u32> {
    let mut duration = period;
    for retry in [false, true] {
        if duration <= 0 || duration > 10_000_000 {
            return Err(io::Error::other("Invalid device period"));
        }
        let (frames, aligned) = attempt(duration).map_err(refusal)?;
        if frames == 0 || frames > rate || u64::from(frames) * u64::from(align) > 8 * 1024 * 1024 {
            return Err(io::Error::other("Invalid exclusive buffer size"));
        }
        if aligned {
            return Ok(frames);
        }
        if retry {
            break;
        }
        duration = (i64::from(frames) * 10_000_000 + i64::from(rate) / 2) / i64::from(rate);
    }
    Err(refusal(AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED))
}

pub(crate) fn probe(id: String, path: Option<PathBuf>) -> io::Result<String> {
    thread::Builder::new()
        .name("termfi-exclusive-probe".into())
        .spawn(move || {
            let mut block = Vec::new();
            let pcm = if let Some(path) = path {
                let mut decoder = Decoder::open(&path, None)?;
                if !matches!(decoder.name, "WAV PCM" | "FLAC" | "MP4 ALAC") {
                    return Err(io::Error::other(
                        "Strict probe requires lossless integer PCM",
                    ));
                }
                decoder
                    .next_block(&mut block)?
                    .ok_or_else(|| io::Error::other("Empty source"))?
                    .format
                    .strict_pcm()?
            } else {
                block.resize(6, 0);
                Pcm {
                    rate: 48000,
                    channels: 2,
                    valid: 24,
                    source_bytes: 3,
                }
            };
            // SAFETY: fresh owner thread. All interfaces drop before the apartment guard.
            unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            }
            let _apartment = Apartment;
            let device = crate::devices::native_render(&id)?;
            negotiate(&device, pcm, &block)
        })?
        .join()
        .map_err(|_| io::Error::other("Exclusive owner stopped"))?
}

fn negotiate(device: &IMMDevice, p: Pcm, block: &[u8]) -> io::Result<String> {
    // SAFETY: the active endpoint and clients stay on the initialized owner.
    // The format storage is live for each call. Exclusive probes pass no closest match.
    unsafe {
        let activate = || {
            device
                .Activate::<IAudioClient>(CLSCTX_ALL, None)
                .map_err(|e| e.code())
        };
        let client = activate().map_err(refusal)?;
        let fmt = choose(p, |f| {
            client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &raw const f.Format, None)
        })?;
        let bits = fmt.Format.wBitsPerSample;
        let _packed = p.pack(block, bits)?;
        let mut period = 0;
        client
            .GetDevicePeriod(Some(&mut period), None)
            .map_err(|e| refusal(e.code()))?;
        let mut first = Some(client);
        let frames = initialize(p.rate, fmt.Format.nBlockAlign, period, |duration| {
            let client = match first.take() {
                Some(c) => c,
                None => activate()?,
            };
            let aligned = match client.Initialize(
                AUDCLNT_SHAREMODE_EXCLUSIVE,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                duration,
                duration,
                &raw const fmt.Format,
                None,
            ) {
                Ok(()) => true,
                Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => false,
                Err(e) => return Err(e.code()),
            };
            let frames = client.GetBufferSize().map_err(|e| e.code())?;
            Ok((frames, aligned))
        })?;
        let kind = if fmt.Format.cbSize == 0 {
            "legacy PCM"
        } else {
            "extensible PCM"
        };
        Ok(format!(
            "{} Hz {} ch {}/{} bit {kind}, {frames} frames",
            p.rate, p.channels, p.valid, bits
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const PCM: Pcm = Pcm {
        rate: 48000,
        channels: 2,
        valid: 24,
        source_bytes: 3,
    };

    #[test]
    fn exact_only_and_legacy_fallback() {
        let mut attempts = vec![];
        let f = choose(PCM, |f| {
            attempts.push((f.Format.wBitsPerSample, f.Format.cbSize));
            match attempts.len() {
                1 => S_FALSE,
                2 => AUDCLNT_E_UNSUPPORTED_FORMAT,
                _ => S_OK,
            }
        })
        .unwrap();
        assert_eq!(attempts, [(24, 22), (32, 22), (24, 0)]);
        assert_eq!({ f.Format.wFormatTag }, WAVE_FORMAT_PCM as u16);
        let f = choose(PCM, |f| {
            if f.Format.wBitsPerSample == 32 {
                S_OK
            } else {
                S_FALSE
            }
        })
        .unwrap();
        assert_eq!({ f.dwChannelMask }, 3);
        assert_eq!({ f.Format.nBlockAlign }, 8);
        assert_eq!({ f.Format.nAvgBytesPerSec }, 384000);
        assert_eq!(unsafe { f.Samples.wValidBitsPerSample }, 24);
        assert!(choose(PCM, |_| S_FALSE).is_err());
        let mut calls = 0;
        let err = choose(PCM, |_| {
            calls += 1;
            AUDCLNT_E_DEVICE_IN_USE
        })
        .err()
        .unwrap();
        assert_eq!(calls, 1);
        assert!(err.to_string().contains("busy"));
    }

    #[test]
    fn alignment_retry_is_bounded() {
        let mut times = vec![];
        assert_eq!(
            initialize(48000, 6, 100000, |t| {
                times.push(t);
                Ok((512, times.len() == 2))
            })
            .unwrap(),
            512
        );
        assert_eq!(times, [100000, 106667]);
        let mut calls = 0;
        assert!(
            initialize(48000, 6, 100000, |_| {
                calls += 1;
                Ok((512, false))
            })
            .is_err()
        );
        assert_eq!(calls, 2);
        assert!(initialize(48000, 6, 100000, |_| Ok((0, true))).is_err());
    }

    #[test]
    fn integer_extrema_preserve_order_and_precision() {
        let packed = [0, 0, 128, 255, 255, 127, 255, 255, 255, 1, 0, 0];
        let mut wide = [0, 0, 0, 128, 0, 255, 255, 127, 0, 255, 255, 255, 0, 1, 0, 0];
        assert_eq!(PCM.pack(&packed, 32).unwrap(), wide);
        let s32 = Pcm {
            source_bytes: 4,
            ..PCM
        };
        assert_eq!(s32.pack(&wide, 24).unwrap(), packed);
        wide[0] = 1;
        assert!(s32.pack(&wide, 24).is_err());
        assert!(PCM.pack(&packed, 16).is_err());
        assert!(PCM.pack(&packed[..3], 24).is_err());
        for (valid, data) in [
            (16, &[0, 128, 255, 127][..]),
            (32, &[0, 0, 0, 128, 255, 255, 255, 127]),
        ] {
            let p = Pcm {
                valid,
                source_bytes: usize::from(valid / 8),
                ..PCM
            };
            assert_eq!(p.pack(data, valid).unwrap(), data);
        }
    }
}
