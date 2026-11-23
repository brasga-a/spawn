//! Rough per-call overhead of a timing scope and of a filtered-out log call.
//!
//! Opt-in and informational (no assertion on time): run on the reference
//! hardware with
//! `cargo test --release -p spawn-profiler --features timing --test overhead -- --ignored --nocapture`.
//! A proper benchmark (`criterion` or `divan`, DEPENDENCIES) replaces it once
//! one is chosen.

use std::hint::black_box;
use std::time::Instant;

const ITERATIONS: u32 = 1_000_000;

#[test]
#[ignore = "timing measurement; run manually on the reference hardware"]
fn report_scope_and_filtered_log_overhead() {
    let start = Instant::now();
    for i in 0..ITERATIONS {
        spawn_profiler::scope!("overhead.scope");
        black_box(i);
    }
    let scope_ns = start.elapsed().as_nanos() as f64 / f64::from(ITERATIONS);

    let start = Instant::now();
    for i in 0..ITERATIONS {
        spawn_profiler::trace!("filtered {}", black_box(i); value = i);
    }
    let log_ns = start.elapsed().as_nanos() as f64 / f64::from(ITERATIONS);

    let mut stats = Vec::new();
    spawn_profiler::drain_thread_scopes(&mut stats);
    println!(
        "timing={} scope: {scope_ns:.1} ns/call, filtered trace!: {log_ns:.2} ns/call, recorded={}",
        spawn_profiler::TIMING_ENABLED,
        stats.first().map_or(0, |scope| scope.calls)
    );
}
