use super::{HEAP, delivery};

pub(super) fn request<const N: usize>(sink: &mut delivery::Render, paused: bool) -> [u8; N] {
    let mut out = [99; N];
    HEAP.set(Some(0));
    sink.present(std::time::Duration::from_millis(10), 48000);
    sink.fill(&mut out, paused);
    assert_eq!(HEAP.replace(None), Some(0));
    out
}
