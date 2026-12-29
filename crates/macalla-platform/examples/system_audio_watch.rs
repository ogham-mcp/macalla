// SPDX-License-Identifier: MIT
//! Capture what this computer plays and print, once a second, how much
//! 16 kHz audio has come out against the wall clock, and how often the
//! capture was rebuilt. For checking by hand that a change of output format
//! (connecting AirPods, opening their microphone) on macOS, or of default
//! output (a headset made the communications or the default device, or
//! unplugged) on Windows, is followed in place and the output stays on
//! meeting time.
//!
//! ```sh
//! cargo run -p macalla-platform --example system_audio_watch -- --seconds 120
//! ```
//!
//! Each line is `wall_ms`, `samples_16k`, `ahead_ms` (the samples as
//! milliseconds, less the wall clock: near 0 is on time, negative is behind
//! by the chain's latency), `rebuilds`, `last` (the last rebuild's reason)
//! and the capture's current `rate` and `channels`. The first line, and
//! every line whose `rebuilds` moved, add the rates Core Audio reports
//! then (macOS): `stream_hz`, the aggregate device's input stream;
//! `aggregate_hz`, the aggregate device's nominal rate; and `output_hz`,
//! the default output device's nominal rate; `?` where unread.
//!
//! On Windows, after each try at a rebuild, a line starting `legs`
//! follows, with `rebuilds` and one entry per output: what the try did
//! with it (`kept`, `relabelled`, `reopened`, `dropped`, or `failed` to
//! open), its roles (`console`, `communications`, or both), its rate and
//! channels, and its endpoint id.
//!
//! It writes no audio anywhere. On macOS the first start asks for
//! permission to record system audio; refused, it delivers zeros, which
//! still count.

use macalla_platform::system_audio::{
    DeviceRates, LegFate, LegReport, RebuildReason, SystemAudio, MIN_RING_SECONDS,
};
use std::time::{Duration, Instant};

fn main() {
    let seconds = match seconds_from(std::env::args().skip(1)) {
        Ok(seconds) => seconds,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    if let Err(message) = run(seconds) {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

fn seconds_from(mut args: impl Iterator<Item = String>) -> Result<u64, String> {
    let mut seconds = 120;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seconds" => {
                let value = args.next().ok_or("--seconds needs a number")?;
                seconds = value
                    .parse()
                    .map_err(|_| format!("--seconds: not a number: {value}"))?;
            }
            other => return Err(format!("unknown argument: {other} (try --seconds 120)")),
        }
    }
    Ok(seconds)
}

fn run(seconds: u64) -> Result<(), String> {
    let mut audio =
        SystemAudio::start(MIN_RING_SECONDS).map_err(|e| format!("system audio: {e}"))?;
    let start = Instant::now();
    let until = start + Duration::from_secs(seconds);
    let mut next_line = start + Duration::from_secs(1);
    let mut chunk = Vec::new();
    let mut samples: u64 = 0;
    let mut ended = None;
    let mut shown_rebuilds = None;
    let mut shown_legs = (0, Vec::new());
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
        chunk.clear();
        if let Err(error) = audio.poll_into(&mut chunk) {
            samples += chunk.len() as u64;
            ended = Some(error);
            break;
        }
        samples += chunk.len() as u64;
        if Instant::now() >= next_line {
            let rates = (shown_rebuilds != Some(audio.rebuilds())).then(|| audio.device_rates());
            shown_rebuilds = Some(audio.rebuilds());
            line(&audio, start, samples, rates.flatten());
            next_line += Duration::from_secs(1);
        }
        // Both, so a rebuild that leaves the legs as the last did is shown.
        let legs = (audio.rebuilds(), audio.last_legs());
        if legs != shown_legs {
            println!("legs rebuilds={} {}", legs.0, legs_line(&legs.1));
            shown_legs = legs;
        }
    }
    let ended_with = ended.map(|e| e.to_string());
    chunk.clear();
    let rebuilds = audio.rebuilds();
    let last = audio.last_rebuild();
    let (rate, channels) = (audio.input_rate(), audio.channels());
    let finished = audio.finish_into(&mut chunk);
    samples += chunk.len() as u64;
    let wall_ms = start.elapsed().as_millis() as i64;
    println!(
        "final wall_ms={wall_ms} samples_16k={samples} ahead_ms={} rebuilds={rebuilds} last={} rate={rate} channels={channels}",
        ahead_ms(samples, wall_ms),
        reason(last),
    );
    if let Some(error) = ended_with {
        println!("ended: {error}");
    }
    if let Err(error) = finished {
        println!("finish: {error}");
    }
    Ok(())
}

fn line(audio: &SystemAudio, start: Instant, samples: u64, rates: Option<DeviceRates>) {
    let wall_ms = start.elapsed().as_millis() as i64;
    let rates = rates.map_or(String::new(), |r| {
        format!(
            " stream_hz={} aggregate_hz={} output_hz={}",
            hz(r.stream),
            hz(r.aggregate_nominal),
            hz(r.output_nominal)
        )
    });
    println!(
        "wall_ms={wall_ms} samples_16k={samples} ahead_ms={} rebuilds={} last={} rate={} channels={}{rates}",
        ahead_ms(samples, wall_ms),
        audio.rebuilds(),
        reason(audio.last_rebuild()),
        audio.input_rate(),
        audio.channels(),
    );
}

/// One entry per output: `fate(roles, rate/channels, id)`.
fn legs_line(legs: &[LegReport]) -> String {
    legs.iter()
        .map(|leg| {
            let fate = match leg.fate {
                LegFate::Kept => "kept",
                LegFate::Relabelled => "relabelled",
                LegFate::Reopened => "reopened",
                LegFate::Dropped => "dropped",
                LegFate::Failed => "failed",
                _ => "other",
            };
            let roles = match (leg.console, leg.communications) {
                (true, true) => "console+communications",
                (true, false) => "console",
                (false, true) => "communications",
                (false, false) => "none",
            };
            let format = leg
                .format
                .map_or("?".into(), |(rate, channels)| format!("{rate}/{channels}"));
            format!("{fate}({roles}, {format}, {})", leg.id)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn hz(rate: Option<f64>) -> String {
    rate.map_or("?".into(), |r| format!("{r}"))
}

fn ahead_ms(samples: u64, wall_ms: i64) -> i64 {
    (samples * 1_000 / 16_000) as i64 - wall_ms
}

fn reason(last: Option<RebuildReason>) -> String {
    match last {
        None => "none".into(),
        Some(RebuildReason::FormatChanged { from, to }) => format!(
            "format:{}/{}->{}",
            from.sample_rate,
            from.channels,
            to.map_or("unreadable".into(), |to| format!(
                "{}/{}",
                to.sample_rate, to.channels
            )),
        ),
        Some(RebuildReason::OutputChanged {
            console,
            communications,
        }) => format!("output:console={console},communications={communications}"),
        Some(RebuildReason::OutputLost) => "output-lost".into(),
        Some(other) => format!("{other:?}"),
    }
}
