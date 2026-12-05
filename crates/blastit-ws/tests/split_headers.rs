//! The extended length fields arrive in pieces. A 126- or 127-length frame is fed in
//! two pushes cut at a sample of points through its header, and at the boundaries
//! between the length encodings. It must read the same frame each time. This samples
//! the cut points rather than sweeping every byte.

mod common;

use blastit_ws::{Decoder, Error, Event, Limits, OP_BINARY, Role};
use common::frame_for;

const ROLES: [Role; 2] = [Role::Server, Role::Client];

/// The cut points that matter: the first bytes of the header, both possible header
/// ends (the length field's end, and the mask key's), and the last byte.
fn cut_points(wire: &[u8]) -> Vec<usize> {
    let mut cuts: Vec<usize> = (0_usize..=10)
        .chain([13, 14, 15, 16])
        .filter(|cut| *cut < wire.len())
        .collect();
    cuts.push(wire.len().saturating_sub(1));
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

/// Reads `wire` pushed in two pieces cut at `cut`: nothing before the cut, then the
/// frame once the rest has arrived.
fn read_in_two_pushes(role: Role, wire: &[u8], cut: usize, want: &Event) -> Result<(), Error> {
    let mut decoder = Decoder::new(role, Limits::default());
    decoder.push(&wire[..cut]);
    assert_eq!(decoder.next_event()?, None, "{role:?} cut at {cut}");
    decoder.push(&wire[cut..]);
    assert_eq!(
        decoder.next_event()?,
        Some(want.clone()),
        "{role:?} cut at {cut}"
    );
    assert_eq!(decoder.next_event()?, None, "{role:?} after cut at {cut}");
    Ok(())
}

/// Every sampled cut of a binary frame of `size` bytes, in both roles, whose length
/// field's code is `code` (126 or 127).
fn each_cut(size: usize, code: u8) -> Result<(), Error> {
    let payload = vec![b'p'; size];
    let want = Event::Binary(payload.clone());
    for role in ROLES {
        let wire = frame_for(role, OP_BINARY, &payload);
        assert_eq!(wire[1] & 0x7F, code, "{size} bytes");
        for cut in cut_points(&wire) {
            read_in_two_pushes(role, &wire, cut, &want)?;
        }
    }
    Ok(())
}

#[test]
fn a_126_length_header_fed_in_pieces_reads_the_same_frame() -> Result<(), Error> {
    // 126 is the first length with the 16-bit field; 65535 is the last one that uses it.
    each_cut(126, 126)?;
    each_cut(65_535, 126)
}

#[test]
fn a_127_length_header_fed_in_pieces_reads_the_same_frame() -> Result<(), Error> {
    // 65536 is the first length with the 64-bit field: its eight length bytes are cut too.
    each_cut(65_536, 127)
}
