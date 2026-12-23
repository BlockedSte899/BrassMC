use super::*;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_CREATE_PIPE_INSTANCE, FILE_GENERIC_WRITE, WRITE_DAC, WRITE_OWNER,
};

// Independent binary fixture, synthetic SID S-1-5-21-42. Never used to create
// an object. Owner at offset 20, ACL at 36, one unflagged allow at 44.
const SID_BYTES: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 21, 0, 0, 0, 42, 0, 0, 0];
const GOLDEN: [u8; 68] = [
    1, 0, 4, 0x90, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 36, 0, 0, 0, 1, 2, 0, 0, 0, 0, 0, 5, 21, 0,
    0, 0, 42, 0, 0, 0, 2, 0, 32, 0, 1, 0, 0, 0, 0, 0, 24, 0, 0x83, 0, 0x12, 0, 1, 2, 0, 0, 0, 0, 0,
    5, 21, 0, 0, 0, 42, 0, 0, 0,
];

fn accepts(user: &User, bytes: &[u8]) -> bool {
    verify_descriptor(user, bytes.len(), |start, size| &bytes[start..start + size]).is_ok()
}

#[test]
fn token_user_needs_one_complete_bounded_sid() {
    for end in 0..SID_BYTES.len() {
        assert!(User::parse(&SID_BYTES[..end]).is_none());
    }
    let mut bad = SID_BYTES;
    bad[0] = 2;
    assert!(User::parse(&bad).is_none());
    let mut sid = vec![1, 0, 0, 0, 0, 0, 0, 5];
    assert!(User::parse(&sid).is_none());
    for count in 1..=16 {
        sid[1] = count;
        sid.extend_from_slice(&[42, 0, 0, 0]);
        assert_eq!(User::parse(&sid).is_some(), count <= 15);
        if let Some(user) = User::parse(&sid) {
            for first in [false, true] {
                let descriptor = Descriptor::new(&user, GRANT, first);
                assert!(accepts(&user, &descriptor.0[..36 + 2 * sid.len()]));
            }
        }
    }
}

#[test]
fn exact_binary_contract_in_both_compact_orders() {
    let user = User::parse(&SID_BYTES).unwrap();
    assert_eq!(
        &Descriptor::new(&user, GRANT, true).0[..GOLDEN.len()],
        &GOLDEN
    );
    assert!(accepts(&user, &GOLDEN));
    let mut reversed = GOLDEN;
    reversed[4] = 52;
    reversed[16] = 20;
    reversed[20..52].copy_from_slice(&GOLDEN[36..]);
    reversed[52..].copy_from_slice(&SID_BYTES);
    assert!(accepts(&user, &reversed));

    let mut other = SID_BYTES;
    other[12] = 43;
    assert!(!accepts(&User::parse(&other).unwrap(), &GOLDEN));
    for start in [20, 52] {
        let mut changed = GOLDEN;
        changed[start..start + 16].copy_from_slice(&other);
        assert!(!accepts(&user, &changed));
    }
}

#[test]
fn no_partial_trailing_or_mutated_descriptor() {
    let user = User::parse(&SID_BYTES).unwrap();
    for end in 0..GOLDEN.len() {
        assert!(!accepts(&user, &GOLDEN[..end]));
    }
    let mut trailing = GOLDEN.to_vec();
    trailing.push(0);
    assert!(!accepts(&user, &trailing));
    // Covers every control, offset, size, count, flag, mask and SID byte.
    for index in 0..GOLDEN.len() {
        for bit in 0..8 {
            let mut bad = GOLDEN;
            bad[index] ^= 1 << bit;
            assert!(!accepts(&user, &bad), "offset {index}, bit {bit}");
        }
    }
}

#[test]
fn rejects_null_inherited_unsupported_or_ambiguous_acl() {
    let user = User::parse(&SID_BYTES).unwrap();
    for (index, value) in [
        (2, 0),    // absent
        (16, 0),   // present but NULL
        (3, 0x80), // unprotected
        (16, 20),  // aliased owner/DACL
        (40, 0),   // no ACEs
        (40, 2),   // inconsistent count
        (44, 1),   // deny
        (44, 5),   // object allow
        (44, 9),   // callback allow
        (44, 255), // unknown
        (45, 16),  // inherited
        (45, 8),   // inherit only
    ] {
        let mut bad = GOLDEN;
        bad[index] = value;
        assert!(!accepts(&user, &bad));
    }
    let mut two = GOLDEN.to_vec();
    two.extend_from_slice(&GOLDEN[44..]);
    two[38] = 56;
    two[40] = 2;
    assert!(!accepts(&user, &two));
}

#[test]
fn rejection_does_not_read_beyond_the_failed_header() {
    let user = User::parse(&SID_BYTES).unwrap();
    // (field to corrupt, first byte that must not be touched)
    for (index, limit) in [(3, 4), (16, 20), (21, 28), (40, 44), (46, 48), (53, 60)] {
        let mut bad = GOLDEN;
        bad[index] = 0;
        assert!(verify_descriptor(&user, bad.len(), |start, size| {
            assert!(start + size <= limit);
            &bad[start..start + size]
        })
        .is_err());
    }
    for size in [0, 19, GOLDEN.len() - 1, GOLDEN.len() + 1, usize::MAX] {
        assert!(verify_descriptor(&user, size, |_, _| panic!("unexpected read")).is_err());
    }
}

#[test]
fn no_generic_write_create_instance_or_descriptor_mutation_grant() {
    let user = User::parse(&SID_BYTES).unwrap();
    assert_ne!(FILE_GENERIC_WRITE & FILE_CREATE_PIPE_INSTANCE, 0);
    for rights in [
        CLIENT,
        CLIENT & !READ_CONTROL,
        CLIENT | FILE_READ_ATTRIBUTES,
        CLIENT | SYNCHRONIZE,
        GRANT & !READ_CONTROL,
        EXCESS,
        GRANT | FILE_CREATE_PIPE_INSTANCE,
        GRANT | FILE_GENERIC_WRITE,
        GRANT | WRITE_DAC,
        GRANT | WRITE_OWNER,
        CLIENT | FILE_CREATE_PIPE_INSTANCE,
        CLIENT | FILE_GENERIC_WRITE,
        CLIENT | WRITE_DAC,
        CLIENT | WRITE_OWNER,
        u32::MAX,
    ] {
        let mut bad = GOLDEN;
        bad[48..52].copy_from_slice(&rights.to_le_bytes());
        assert!(!accepts(&user, &bad));
    }
}

#[test]
fn excess_requires_exact_owner_trustee_and_only_the_extra_bit() {
    let user = User::parse(&SID_BYTES).unwrap();
    let mut bytes = GOLDEN;
    bytes[48..52].copy_from_slice(&0x0012_008bu32.to_le_bytes());
    let check = |data: &[u8]| verify_descriptor(&user, data.len(), |at, n| &data[at..at + n]);
    assert_eq!(check(&bytes), Err(Mismatch::Mask(EXCESS)));
    for (index, reason) in [
        (32, Mismatch::Owner),
        (45, Mismatch::Ace),
        (64, Mismatch::Trustee),
    ] {
        let mut bad = bytes;
        bad[index] ^= 1;
        assert_eq!(check(&bad), Err(reason));
    }
}
