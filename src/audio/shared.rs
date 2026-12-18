use super::{
    decode::Decoder,
    delivery::{self, Clock, Feed},
    dsp::Dsp,
};
use crate::{
    app::config::{DataDirMode, DataDirOwner},
    devices,
};
use cpal::traits::{DeviceTrait, StreamTrait};
use std::{
    io::{self, Read},
    path::PathBuf,
    sync::atomic::Ordering::Acquire,
    thread,
    time::{Duration, Instant},
};

#[path = "render/wasapi.rs"]
mod wasapi;

pub(super) struct Output {
    pub(super) feed: Feed,
    pub(super) clock: Clock,
    last: u64,
    progress: Instant,
}

impl Output {
    fn wait_for_start(&mut self, cancelled: &dyn Fn() -> bool) -> io::Result<()> {
        // CPAL queues PlayStream. Wait for WASAPI to advance even during prefill silence.
        loop {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.poll()?;
            if self.last > 0 {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    pub(super) fn poll(&mut self) -> io::Result<u64> {
        if self.clock.counts.stopped.load(Acquire) {
            return Err(io::Error::other("WASAPI stream failed"));
        }
        let presented = self.clock.counts.presented.load(Acquire);
        if self.last != presented {
            self.last = presented;
            self.progress = Instant::now();
        } else if self.progress.elapsed() > Duration::from_secs(5) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "WASAPI output stalled",
            ));
        }
        Ok(self.clock.advance(presented))
    }

    pub(super) fn write(
        &mut self,
        mut bytes: &[u8],
        cancelled: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        while !bytes.is_empty() {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            self.poll()?;
            let n = self
                .feed
                .write(bytes)
                .ok_or_else(|| io::Error::other("WASAPI output stopped"))?;
            bytes = &bytes[n..];
            if !bytes.is_empty() {
                thread::sleep(Duration::from_millis(2))
            }
        }
        Ok(())
    }
}

pub(crate) fn play(
    path: PathBuf,
    mode: DataDirMode,
    output: Option<String>,
    volume: Option<u8>,
) -> io::Result<()> {
    thread::Builder::new()
        .name("termfi-shared".into())
        .spawn(move || play_file(path, mode, output, volume))?
        .join()
        .map_err(|_| io::Error::other("Shared output worker stopped"))?
}

fn play_file(
    path: PathBuf,
    mode: DataDirMode,
    output: Option<String>,
    volume: Option<u8>,
) -> io::Result<()> {
    let owner = DataDirOwner::acquire(mode).map_err(io::Error::other)?;
    let mut config = crate::app::preferences::File::open(owner.paths().config_path.clone())?;
    config.prefs.output.shared()?;
    let volume = volume.unwrap_or(config.prefs.volume);
    let id = match &output {
        Some(id) => id.clone(),
        None => config.prefs.output.device().to_owned(),
    };
    let device = devices::select(&id)?;
    let mut decoder = Decoder::open(&path, None)?;
    let mut pcm = Vec::new();
    let first = decoder
        .next_block(&mut pcm)?
        .ok_or_else(|| io::Error::other("Empty audio"))?;
    let format = first.format.clone();
    let endpoint = Endpoint::open(device, decoder.track_id, 0, None)?;
    let mut dsp = Dsp::new(&format, endpoint.rate, endpoint.channels, volume)?;
    if output.is_some() {
        config.prefs.output.pin(id, endpoint.name.clone());
        config.save()?;
    }
    println!(
        "Shared | {} Hz {} ch {:?} -> {} | volume {volume}%",
        format.rate,
        format.channels.count(),
        format.storage,
        endpoint.description
    );
    let Endpoint {
        mut out, stream, ..
    } = endpoint;
    loop {
        dsp.push(&format, &pcm, |b| out.write(b, &|| false))?;
        if decoder.next_block(&mut pcm)?.is_none() {
            break;
        }
    }
    dsp.finish(|b| out.write(b, &|| false))?;
    out.feed.finish();
    while out.poll()? < dsp.emitted {
        thread::sleep(Duration::from_millis(2))
    }
    drop(stream);
    println!(
        "{} output frames, {} underruns, estimated source frame {}",
        dsp.emitted,
        out.clock.counts.underruns.load(Acquire),
        out.clock.source_position(format.rate)
    );
    Ok(())
}

pub(crate) fn saved_device(pin: &std::path::Path) -> io::Result<String> {
    let mut saved = String::new();
    match std::fs::File::open(pin) {
        Ok(file) => {
            file.take(4097).read_to_string(&mut saved)?;
            if saved.len() > 4096 || saved.lines().next().is_none_or(str::is_empty) {
                return Err(io::Error::other("Invalid saved output"));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    Ok(saved.lines().next().unwrap_or("default").to_owned())
}

pub(crate) struct Endpoint {
    stream: Option<cpal::Stream>,
    pub(super) out: Output,
    pub(super) rate: u32,
    pub(super) channels: usize,
    pub(crate) description: String,
    pub(crate) name: String,
}

impl Endpoint {
    #[cfg(test)]
    pub(super) fn simulated(rate: u32) -> (Self, delivery::Render) {
        let (feed, render, clock) = delivery::stream(rate, 97, vec![0; 8], 1, 0).unwrap();
        (
            Self {
                stream: None,
                out: Output {
                    feed,
                    clock,
                    last: 0,
                    progress: Instant::now(),
                },
                rate,
                channels: 2,
                description: String::new(),
                name: String::new(),
            },
            render,
        )
    }

    pub(crate) fn open(
        device: cpal::Device,
        entry: u32,
        origin: u64,
        generation: Option<(&std::sync::Arc<std::sync::atomic::AtomicU64>, u64)>,
    ) -> io::Result<Self> {
        let name = devices::name(&device);
        let config = device
            .default_output_config()
            .map_err(io::Error::other)?
            .config();
        let rate = config.sample_rate;
        let channels = config.channels as usize;
        if !(1..=2).contains(&channels) || !(8000..=384000).contains(&rate) {
            return Err(io::Error::other("Unsupported shared endpoint format"));
        }
        let (mut feed, mut sink, clock) = delivery::stream(
            rate,
            (rate as usize).div_ceil(100),
            vec![0; channels * 4],
            entry,
            origin,
        )
        .ok_or_else(|| io::Error::other("Unsupported output buffer"))?;
        sink.generation = generation.map(|(current, expected)| (current.clone(), expected));
        let stream = wasapi::open(&device, config, sink).map_err(io::Error::other)?;
        let period = stream.buffer_size().map_err(io::Error::other)? as usize;
        feed.configure_period(period);
        let actual_id = device.id().map_err(io::Error::other)?;
        stream.play().map_err(io::Error::other)?;
        let mut out = Output {
            feed,
            clock,
            last: 0,
            progress: Instant::now(),
        };
        out.wait_for_start(&|| {
            generation.is_some_and(|(current, expected)| current.load(Acquire) != expected)
        })?;
        let description =
            format!("{rate} Hz {channels} ch F32 | {name} ({actual_id}) | period {period}");
        Ok(Self {
            stream: Some(stream),
            out,
            rate,
            channels,
            description,
            name,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Release;

    #[test]
    fn startup_requires_endpoint_progress_without_media() {
        let (feed, mut sink, clock) = delivery::stream(48000, 480, vec![0; 4], 1, 0).unwrap();
        let mut out = Output {
            feed,
            clock,
            last: 0,
            progress: Instant::now() - Duration::from_secs(6),
        };
        assert_eq!(
            out.wait_for_start(&|| false).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        sink.fill(&mut [0; 480 * 4], false);
        sink.present(Duration::ZERO, 48000);
        out.wait_for_start(&|| false).unwrap();
        assert_eq!(out.clock.source_position(44100), 0);
        out.clock.counts.stopped.store(true, Release);
        assert!(out.wait_for_start(&|| false).is_err());
    }
}
