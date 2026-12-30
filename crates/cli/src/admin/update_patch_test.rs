use super::*;

fn sample(len: usize, seed: u8) -> Vec<u8> {
    let mut state = seed as u64 + 1;
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        out.push((state >> 32) as u8);
    }
    out
}

#[test]
fn patch_copies_unchanged_chunks_after_an_insertion() {
    let mut old = sample(200_000, 7);
    // Some repeated sections make chunks match across boundaries too.
    let echo = old[..8_000].to_vec();
    old.extend_from_slice(&echo);
    let mut new = old[..90_000].to_vec();
    new.extend_from_slice(&sample(300, 99));
    new.extend_from_slice(&old[90_000..]);
    let patch = create_patch(&old, &new).expect("create patch");
    assert!(
        patch.len() < new.len() / 2,
        "patch {} should be much smaller than new {}",
        patch.len(),
        new.len()
    );
    let restored = apply_patch(&old, &patch).expect("apply patch");
    assert_eq!(restored, new);
}

#[test]
fn patch_round_trips_identical_and_tiny_inputs() {
    for (old, new) in [
        (Vec::new(), Vec::new()),
        (b"same".to_vec(), b"same".to_vec()),
        (b"old".to_vec(), b"different".to_vec()),
        (sample(50_000, 1), sample(50_000, 2)),
    ] {
        let patch = create_patch(&old, &new).expect("patch");
        assert_eq!(apply_patch(&old, &patch).expect("apply"), new);
    }
}

#[test]
fn malformed_patches_fail_closed() {
    let old = b"abcdef".to_vec();
    assert!(apply_patch(&old, b"nope")
        .expect_err("bad header")
        .contains("bad header"));
    let mut ok = create_patch(&old, b"abcXYZ").expect("patch");
    ok.push(0);
    assert!(apply_patch(&old, &ok)
        .expect_err("trailing")
        .contains("trailing bytes"));
    let mut out_of_range = MAGIC.to_vec();
    out_of_range.push(TAG_COPY);
    out_of_range.extend_from_slice(&100u64.to_le_bytes());
    out_of_range.extend_from_slice(&5u64.to_le_bytes());
    out_of_range.push(TAG_END);
    assert!(apply_patch(&old, &out_of_range)
        .expect_err("range")
        .contains("exceeds old size"));
    let mut truncated = MAGIC.to_vec();
    truncated.push(TAG_DATA);
    truncated.extend_from_slice(&10u64.to_le_bytes());
    truncated.extend_from_slice(b"short");
    assert!(apply_patch(&old, &truncated)
        .expect_err("truncated")
        .contains("truncated literal"));
    let mut unknown = MAGIC.to_vec();
    unknown.push(9);
    assert!(apply_patch(&old, &unknown)
        .expect_err("opcode")
        .contains("unknown opcode"));
}
