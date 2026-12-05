#![allow(clippy::expect_used, clippy::unwrap_used)]
//! The hot flag of the loaded-file report (`ADR-0018` point 6), round-tripped
//! through the real codec. The flag's bit is 2; bits 3 to 7 are still reserved and
//! refused.

use blastit_view::loaded::{Batch, DecodeError, FLAG_HOT, decode};

fn paths() -> Vec<String> {
    vec![
        "/srv/app/src/lib/hot.js".to_owned(),
        "/srv/app/src/lib/Hot.svelte".to_owned(),
    ]
}

#[test]
fn a_hot_batch_round_trips_and_a_cold_batch_stays_cold() {
    let hot = Batch::new(3, 7, false, false, paths())
        .expect("a batch")
        .with_hot();
    let bytes = hot.encode();
    assert_eq!(bytes[1] & FLAG_HOT, FLAG_HOT, "bit 2 is the hot flag");
    let decoded = decode(&bytes).expect("a hot batch decodes");
    assert!(decoded.hot);
    assert_eq!(decoded, hot);

    let cold = Batch::new(3, 8, false, false, paths()).expect("a batch");
    let bytes = cold.encode();
    assert_eq!(bytes[1] & FLAG_HOT, 0, "a batch without the flag is cold");
    assert!(!decode(&bytes).expect("a cold batch decodes").hot);
}

#[test]
fn a_hot_boot_batch_keeps_its_boot_and_resync_flags() {
    let batch = Batch::new(0, 0, true, true, Vec::new())
        .expect("a boot batch")
        .with_hot();
    let decoded = decode(&batch.encode()).expect("decodes");
    assert!(decoded.boot && decoded.resync && decoded.hot);
}

#[test]
fn reserved_flag_bits_three_to_seven_are_still_refused() {
    let batch = Batch::new(1, 0, false, false, vec!["/x".to_owned()])
        .expect("a batch")
        .with_hot();
    for bit in 3..8 {
        let mut bytes = batch.encode();
        bytes[1] |= 1 << bit;
        assert!(
            matches!(decode(&bytes), Err(DecodeError::Flags(_))),
            "bit {bit} is reserved"
        );
    }
}
