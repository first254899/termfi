use super::delivery::Render;
use cpal::traits::DeviceTrait;
use std::sync::atomic::Ordering::Release;

pub(super) fn open(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut sink: Render,
) -> Result<cpal::Stream, cpal::Error> {
    let rate = config.sample_rate;
    let counts = sink.counters();
    device.build_output_stream_raw(
        config,
        cpal::SampleFormat::F32,
        move |data, timing| {
            let stamp = timing.timestamp();
            let latency = stamp.playback.duration_since(stamp.callback);
            sink.present(latency, rate);
            sink.fill(data.bytes_mut(), false);
        },
        move |_| counts.stopped.store(true, Release),
        None,
    )
}
