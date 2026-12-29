// SPDX-License-Identifier: MIT
//! How much memory this computer has, for choices that only make sense on a
//! machine with room for them (a local notes model needs 16 GB).

/// This computer's total physical memory in bytes, or `None` where this
/// build does not know how to ask (every system but macOS, for now) or the
/// system did not answer.
///
/// On macOS this is `hw.memsize`, read through `sysctlbyname` in libSystem,
/// which every process links already, so no crate is needed for it.
#[cfg(target_os = "macos")]
pub fn total_memory_bytes() -> Option<u64> {
    use std::ffi::{c_char, c_int, c_void};
    extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
    }
    let mut bytes: u64 = 0;
    let mut len = std::mem::size_of::<u64>();
    // SAFETY: the name is a NUL-terminated C string; `oldp` points at a
    // `u64` and `oldlenp` says how big it is; nothing is written (`newp` is
    // null). `hw.memsize` is a 64-bit integer on every macOS.
    let status = unsafe {
        sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&mut bytes as *mut u64).cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0 && len == std::mem::size_of::<u64>() && bytes > 0).then_some(bytes)
}

/// Not asked on this system yet: see the macOS version.
#[cfg(not(target_os = "macos"))]
pub fn total_memory_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn a_mac_reports_its_total_memory() {
        let bytes = total_memory_bytes().expect("macOS answers hw.memsize");
        // Every Mac this runs on has at least 4 GB and fewer than 64 TB.
        assert!(bytes >= 4 << 30, "{bytes}");
        assert!(bytes < 64 << 40, "{bytes}");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn other_systems_do_not_say() {
        assert_eq!(total_memory_bytes(), None);
    }
}
