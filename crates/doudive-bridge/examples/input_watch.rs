//! Run beside a separately launched, signed local check-devices probe.
//! Reads only the input activity flag. Never list clients or open audio.
use std::time::{Duration, Instant};

fn main() {
    let Some(before) = doudive_bridge::other_mic_inputs() else {
        eprintln!("Input observation unavailable");
        std::process::exit(2);
    };
    let start = Instant::now();
    let mut seen = false;
    println!("watching");
    while start.elapsed() < Duration::from_secs(9) {
        std::thread::sleep(Duration::from_millis(200));
        let Some(sample) = doudive_bridge::other_mic_inputs() else {
            continue;
        };
        let changed = sample.iter().any(|id| !before.contains(id));
        if changed && !seen {
            println!("observed input start +{}ms", start.elapsed().as_millis());
            seen = true;
        }
        if !changed && seen {
            println!("observed input end +{}ms", start.elapsed().as_millis());
            return;
        }
    }
    eprintln!("no complete input activity interval");
    std::process::exit(1);
}
