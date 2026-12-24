//! Turns on flush-to-zero, so fading silence costs no more than sound.
#![allow(unsafe_code)]

/// Flush-to-zero for results and denormals-are-zero for inputs, in MXCSR.
#[cfg(target_arch = "x86_64")]
const FLUSH: u32 = 0x8040;
/// The FZ bit in FPCR.
#[cfg(target_arch = "aarch64")]
const FLUSH: u64 = 1 << 24;

/// Changes the calling thread only. Call it once at the start of an audio thread
/// that does nothing else, so no other code sees the setting.
///
/// Rust does not formally support this: it assumes the default setting, also
/// after inline assembly. The risk accepted here is that a result too small to
/// hear may differ between code the compiler works out in advance and code that
/// runs. See "Flush-to-zero" in docs/DECISIONS.md.
pub(crate) fn flush_to_zero() {
    #[cfg(target_arch = "x86_64")]
    {
        let mut control = 0_u32;
        // SAFETY: both instructions only access `control`, which is a valid,
        // aligned u32, and the new value only adds two defined MXCSR bits. The
        // register is not restored, which Rust does not formally allow. See the
        // function's comment: this thread only runs audio code, and nothing there
        // depends on denormal numbers.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut control, options(nostack, preserves_flags));
            control |= FLUSH;
            std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const control, options(nostack, preserves_flags));
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        let mut control: u64;
        // SAFETY: FPCR may be read and written in user mode and is private to
        // this thread. Only the defined FZ bit changes. It is not restored, which
        // Rust does not formally allow; the same reasoning applies as above.
        unsafe {
            std::arch::asm!("mrs {}, fpcr", out(reg) control, options(nomem, nostack, preserves_flags));
            control |= FLUSH;
            std::arch::asm!("msr fpcr, {}", in(reg) control, options(nomem, nostack, preserves_flags));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::hint::black_box;

    fn halve_the_smallest_normal() -> f32 {
        black_box(f32::MIN_POSITIVE) * black_box(0.5)
    }

    #[test]
    fn tiny_results_become_zero_on_this_thread_only() {
        let flushed = std::thread::spawn(|| {
            super::flush_to_zero();
            halve_the_smallest_normal()
        });
        assert_eq!(flushed.join().unwrap(), 0.0);
        assert!(halve_the_smallest_normal() > 0.0);
    }
}
