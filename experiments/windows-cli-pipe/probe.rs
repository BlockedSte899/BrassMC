//! Test-only Windows CLI prerequisite: an exact, single-trustee pipe descriptor.
//! No command protocol, data transfer, production discovery name or app linkage.
#![cfg(test)]

use std::mem::{offset_of, size_of};
use windows_sys::Win32::{
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, ACL_REVISION, SECURITY_DESCRIPTOR_RELATIVE,
        SECURITY_MAX_SID_SIZE, SE_DACL_PRESENT, SE_DACL_PROTECTED, SE_SELF_RELATIVE, SID,
    },
    Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_READ_EA, FILE_WRITE_DATA, READ_CONTROL,
        SYNCHRONIZE,
    },
    System::SystemServices::{
        ACCESS_ALLOWED_ACE_TYPE, SECURITY_DESCRIPTOR_REVISION, SID_MAX_SUB_AUTHORITIES,
        SID_REVISION,
    },
};

#[cfg(windows)]
mod native;

const CLIENT: u32 = FILE_READ_DATA | FILE_WRITE_DATA | READ_CONTROL;
// Separate the client's explicit request from the only candidate ACE.
const GRANT: u32 = CLIENT | SYNCHRONIZE | FILE_READ_ATTRIBUTES;
// Single additional read-only bit for a deliberately nonconforming fixture.
const EXCESS: u32 = GRANT | FILE_READ_EA;
const _: () = assert!(CLIENT == 0x0002_0003 && GRANT == 0x0012_0083 && EXCESS == 0x0012_008b);
const CONTROL: u16 = SE_SELF_RELATIVE | SE_DACL_PRESENT | SE_DACL_PROTECTED;
const HEADER: usize = size_of::<SECURITY_DESCRIPTOR_RELATIVE>();
const ACL_HEADER: usize = size_of::<ACL>();
const ALLOW_HEADER: usize = offset_of!(ACCESS_ALLOWED_ACE, SidStart);
const SID_HEADER: usize = offset_of!(SID, SubAuthority);
const CAPACITY: usize = HEADER + ACL_HEADER + ALLOW_HEADER + 2 * SECURITY_MAX_SID_SIZE as usize;
const _: () = assert!(HEADER == 20 && ACL_HEADER == 8 && ALLOW_HEADER == 8 && SID_HEADER == 8);

// Structural check only. Native code separately requires a valid process TokenUser.
struct User(Vec<u8>);

impl User {
    fn parse(bytes: &[u8]) -> Option<Self> {
        let count = *bytes.get(1)?;
        (bytes[0] == SID_REVISION as u8
            && (1..=SID_MAX_SUB_AUTHORITIES as u8).contains(&count)
            && bytes.len() == SID_HEADER + 4 * usize::from(count))
        .then(|| Self(bytes.to_vec()))
    }
}

// Self-relative offsets are DWORD aligned, never native pointers. Build the
// expected bytes from trusted input, not counts, offsets or masks from the peer.
#[repr(C, align(4))]
struct Descriptor([u8; CAPACITY]);

impl Descriptor {
    fn new(user: &User, rights: u32, owner_first: bool) -> Self {
        let sid = &user.0;
        let ace_len = ALLOW_HEADER + sid.len();
        let acl_len = ACL_HEADER + ace_len;
        let (owner, acl) = if owner_first {
            (HEADER, HEADER + sid.len())
        } else {
            (HEADER + acl_len, HEADER)
        };
        let mut bytes = [0; CAPACITY];
        bytes[0] = SECURITY_DESCRIPTOR_REVISION as u8;
        bytes[2..4].copy_from_slice(&CONTROL.to_le_bytes());
        bytes[4..8].copy_from_slice(&(owner as u32).to_le_bytes());
        bytes[16..20].copy_from_slice(&(acl as u32).to_le_bytes());
        bytes[owner..owner + sid.len()].copy_from_slice(sid);
        bytes[acl] = ACL_REVISION as u8;
        bytes[acl + 2..acl + 4].copy_from_slice(&(acl_len as u16).to_le_bytes());
        bytes[acl + 4] = 1; // exactly one ACE
        let ace = acl + ACL_HEADER;
        bytes[ace] = ACCESS_ALLOWED_ACE_TYPE as u8;
        bytes[ace + 2..ace + 4].copy_from_slice(&(ace_len as u16).to_le_bytes());
        bytes[ace + 4..ace + 8].copy_from_slice(&rights.to_le_bytes());
        bytes[ace + ALLOW_HEADER..ace + ace_len].copy_from_slice(sid);
        Self(bytes)
    }
}

// No user-controlled data in diagnostics except numeric control/mask bits.
#[derive(Debug, PartialEq, Eq)]
enum Mismatch {
    Length,
    Header(u16),
    Layout,
    Owner,
    Acl,
    Ace,
    Trustee,
    Mask(u32),
}

// Only two compact layouts. Compare headers before variable fields. In
// particular, don't inspect an ACE if the count is zero, read past a shorter
// ACE into ACL free space, or read SID data before its revision/count. The native
// reader exposes only these fields, never the allocator's entire capacity.
fn verify_descriptor<'a>(
    user: &User,
    len: usize,
    field: impl Fn(usize, usize) -> &'a [u8],
) -> Result<(), Mismatch> {
    let sid_len = user.0.len();
    if len != HEADER + ACL_HEADER + ALLOW_HEADER + 2 * sid_len {
        return Err(Mismatch::Length);
    }
    for owner_first in [true, false] {
        let expected = Descriptor::new(user, GRANT, owner_first);
        let same = |start, size| field(start, size) == &expected.0[start..start + size];
        if !same(0, 4) {
            let control = field(2, 2).try_into().map_err(|_| Mismatch::Length)?;
            return Err(Mismatch::Header(u16::from_le_bytes(control)));
        }
        if !same(4, HEADER - 4) {
            continue;
        }
        let (owner, acl) = if owner_first {
            (HEADER, HEADER + sid_len)
        } else {
            (HEADER + ACL_HEADER + ALLOW_HEADER + sid_len, HEADER)
        };
        let ace = acl + ACL_HEADER;
        let sid_matches = |at| same(at, SID_HEADER) && same(at + SID_HEADER, sid_len - SID_HEADER);
        if !sid_matches(owner) {
            return Err(Mismatch::Owner);
        }
        if !same(acl, ACL_HEADER) {
            return Err(Mismatch::Acl);
        }
        if !same(ace, size_of::<ACE_HEADER>()) {
            return Err(Mismatch::Ace);
        }
        if !sid_matches(ace + ALLOW_HEADER) {
            return Err(Mismatch::Trustee);
        }
        // Mask is reported only after every other field matched. A malformed
        // descriptor cannot satisfy the negative extra-grant control.
        let mask = field(ace + size_of::<ACE_HEADER>(), size_of::<u32>())
            .try_into()
            .map_err(|_| Mismatch::Length)?;
        let mask = u32::from_le_bytes(mask);
        return if mask == GRANT {
            Ok(())
        } else {
            Err(Mismatch::Mask(mask))
        };
    }
    Err(Mismatch::Layout)
}

mod tests;
