//! Prints which make of processor this is for the sound of our coder: AMD, Intel or other.
//!
//! `cargo run --release -p brmble-testkit --example make`
//!
//! The encoder of libopus searches with `RCPPS` and `RSQRTPS`, in `op_pvq_search_sse2` of celt/x86/vq_sse2.c. Those two
//! are approximations, and each make rounds them in its own way. So the same program makes slightly different packets
//! on another make, and `compare/results/exam-makes.json` says what follows from that.
//!
//! This looks at what the two give and not at the name of the processor, because that is what matters: over all
//! fractions in two exponents it makes a hash of each. The four that are known here were the same on ten machines, of
//! three generations of AMD and two of Intel.

use std::process::ExitCode;

/// Of `RCPPS` and of `RSQRTPS`.
const AMD: [u64; 2] = [0xa5d4_65a4_be88_2325, 0xff46_4cd3_7f62_2325];
const INTEL: [u64; 2] = [0xcc61_cd32_b346_2325, 0xb5f5_9e23_cb72_2325];

#[cfg(target_arch = "x86_64")]
fn hashes() -> [u64; 2] {
    use std::arch::x86_64::{_mm_cvtss_f32, _mm_rcp_ps, _mm_rsqrt_ps, _mm_set1_ps};

    let mut hashes = [0xcbf2_9ce4_8422_2325; 2];
    for bits in 1.0f32.to_bits()..4.0f32.to_bits() {
        // SAFETY: every x86-64 processor has SSE, and these only take values.
        let both = unsafe {
            let x = _mm_set1_ps(f32::from_bits(bits));
            [_mm_rcp_ps(x), _mm_rsqrt_ps(x)].map(|x| _mm_cvtss_f32(x))
        };
        for (hash, value) in hashes.iter_mut().zip(both) {
            *hash = (*hash ^ u64::from(value.to_bits())).wrapping_mul(0x100_0000_01b3);
        }
    }
    hashes
}

#[cfg(not(target_arch = "x86_64"))]
fn hashes() -> [u64; 2] {
    [0; 2]
}

fn main() -> ExitCode {
    let found = hashes();
    let make = match found {
        AMD => "AMD",
        INTEL => "Intel",
        _ => {
            eprintln!("nobody made the exam on this one: {found:016x?}");
            "other"
        }
    };
    println!("{make}");
    ExitCode::SUCCESS
}
