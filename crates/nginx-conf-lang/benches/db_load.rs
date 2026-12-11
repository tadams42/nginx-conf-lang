//! How long loading the embedded directive database takes: `nginx.json` deserialised and the TOML
//! files merged, which the first use of `db::database()` pays once. `directive-db.md` records the
//! result. Run with `cargo bench -p nginx-conf-lang --bench db_load`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use nginx_conf_lang::db::{Database, embedded_sources};

const RUNS: u32 = 50;

fn main() {
    let (json, overlays, modules) = embedded_sources();
    let mut times: Vec<Duration> = (0..RUNS)
        .map(|_| {
            let start = Instant::now();
            let db = Database::from_sources(black_box(json), overlays, modules);
            let elapsed = start.elapsed();
            assert!(black_box(db).is_ok(), "the embedded database loads");
            elapsed
        })
        .collect();
    times.sort_unstable();
    let pick = |q: usize| {
        times
            .get(times.len() * q / 100)
            .copied()
            .unwrap_or_default()
    };
    println!(
        "db load ({} KiB JSON, {} overlays, {} modules), {RUNS} runs: min {:?}, median {:?}, p90 {:?}",
        json.len() / 1024,
        overlays.len(),
        modules.len(),
        pick(0),
        pick(50),
        pick(90),
    );
}
