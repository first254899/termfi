//! Test sink for mono i16 frames. All buffer ownership stays on the control side.
pub fn fill(rx: &mut rtrb::Consumer<i16>, paused: bool, out: &mut [i16]) -> usize {
    if paused {
        out.fill(0);
        return 0;
    }
    let (media, silence) = rx.pop_partial_slice(out);
    silence.fill(0);
    media.len()
}
