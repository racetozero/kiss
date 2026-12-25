//! The allocator of the program.

use mimalloc::MiMalloc;
use std::alloc::{GlobalAlloc, Layout, System};

/// Small blocks come from mimalloc, which was the fastest in the release benchmarks. Larger ones,
/// such as the text of a file, come from the system: they are rare, so their speed does not count,
/// and the system takes them back at once, while mimalloc keeps them for a second.
///
/// The Python and Node modules use mimalloc alone. The library crates set no allocator, so that
/// Rust programs that embed the SDK choose their own.
struct Allocator;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

const LARGEST_SMALL: usize = 128 * 1024;

// SAFETY: a block goes back to the allocator that made it, because both choose by the size in the
// layout, which the caller must repeat.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller keeps the rules of `GlobalAlloc`, here and below.
        unsafe {
            if layout.size() <= LARGEST_SMALL {
                MiMalloc.alloc(layout)
            } else {
                System.alloc(layout)
            }
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as above.
        unsafe {
            if layout.size() <= LARGEST_SMALL {
                MiMalloc.alloc_zeroed(layout)
            } else {
                System.alloc_zeroed(layout)
            }
        }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        // SAFETY: as above.
        unsafe {
            if layout.size() <= LARGEST_SMALL {
                MiMalloc.dealloc(block, layout);
            } else {
                System.dealloc(block, layout);
            }
        }
    }

    unsafe fn realloc(&self, block: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        // SAFETY: as above, and `new_layout` has the alignment of a valid layout and a size that the
        // caller promised to be valid with it.
        unsafe {
            match (layout.size() <= LARGEST_SMALL, size <= LARGEST_SMALL) {
                (true, true) => MiMalloc.realloc(block, layout, size),
                (false, false) => System.realloc(block, layout, size),
                _ => {
                    let new_layout = Layout::from_size_align_unchecked(size, layout.align());
                    let new = self.alloc(new_layout);
                    if !new.is_null() {
                        new.copy_from_nonoverlapping(block, layout.size().min(size));
                        self.dealloc(block, layout);
                    }
                    new
                }
            }
        }
    }
}

/// Gives freed memory back to the system. mimalloc does that only when the program allocates or
/// frees again later. An idle session does neither, so it kept several megabytes that it no longer
/// used. Interactive mode calls this a short time after activity stops.
pub(crate) fn release_idle() {
    unsafe extern "C" {
        // From the mimalloc library that the `mimalloc` crate links.
        fn mi_collect(force: bool);
    }
    // SAFETY: `mi_collect` may be called from any thread at any time.
    unsafe { mi_collect(true) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_growing_and_shrinking_block_keeps_its_bytes() {
        let mut block: Vec<u8> = Vec::new();
        for at in 0..200_000u32 {
            block.push(at as u8);
        }
        block.truncate(100_000);
        block.shrink_to_fit();
        assert!(block.iter().zip(0u32..).all(|(byte, at)| *byte == at as u8));
        let zeros = vec![0u8; 1 << 20];
        assert!(zeros.iter().all(|byte| *byte == 0));
    }
}
