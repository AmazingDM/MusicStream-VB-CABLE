use ms_core::i18n::{self as t, tr, Language, Msg};
use ms_core::{
    com::Com,
    device,
    mixer::{self, Controls, Route},
    sessions,
    sink::Sink,
};
use std::collections::HashMap;
use std::{
    sync::{atomic::Ordering, Arc},
    thread,
    time::{Duration, Instant},
};

fn main() {
    Language::System.activate();
    let args = parse_command(std::env::args().skip(1)).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
    let _com = Com::init_mta().unwrap_or_else(|e| {
        eprintln!("{}", t::com_init(t::windows_error(&e)));
        std::process::exit(1)
    });
    let code = match args.cmd.as_str() {
        "list-devices" => list_devices(&args),
        "list-apps" => list_apps(&args),
        "tone" => tone(&args),
        "run" => run(&args),
        "help" | "-h" | "--help" | "" => {
            help();
            0
        }
        other => {
            eprintln!("{}\n", t::unknown_command(other));
            help();
            1
        }
    };
    drop(_com);
    std::process::exit(code);
}

// Select the language before validating the remaining flags, so errors
// and help use the requested language even when --lang comes last.
fn parse_command(args: impl Iterator<Item = String>) -> Result<Args, String> {
    let argv: Vec<_> = args.collect();
    if let Some(i) = argv.iter().position(|arg| arg == "--lang") {
        let lang = argv
            .get(i + 1)
            .and_then(|v| Language::parse(v))
            .ok_or_else(|| tr(Msg::BadLanguage).to_owned())?;
        lang.activate();
    }
    // Keep --lang in the argument stream: deleting it could make a later
    // positional token look like the value of an earlier, incomplete option.
    Args::parse(argv.into_iter())
}
fn help() {
    println!("{}", tr(Msg::CliHelp));
}

fn list_devices(a: &Args) -> i32 {
    let mut items = Vec::new();
    for list in [device::list_render(), device::list_capture()] {
        match list {
            Ok(ds) => items.extend(ds),
            Err(e) => {
                eprintln!("{}", t::enum_error(t::windows_error(&e)));
                return 1;
            }
        }
    }
    if a.has("json") {
        let result: Vec<_>=items.iter().map(|d|serde_json::json!({"flow":d.flow,"index":d.index,"name":d.name,"id":d.id,"default":d.is_default})).collect();
        println!("{}", serde_json::Value::Array(result));
        return 0;
    }
    for flow in ["render", "capture"] {
        println!(
            "[{}]",
            tr(if flow == "render" {
                Msg::Playback
            } else {
                Msg::Recording
            })
        );
        for d in items.iter().filter(|d| d.flow == flow) {
            println!(
                "  {:>2}  {:<42} {}{}",
                d.index,
                truncate(d.display_name(), 42),
                if d.is_default {
                    tr(Msg::DefaultTag)
                } else {
                    ""
                },
                d.id
            );
        }
    }
    println!("\n{}", tr(Msg::CableTip));
    0
}

fn list_apps(a: &Args) -> i32 {
    match sessions::list() {
        Ok(mut list) => {
            list.sort_by(|a, b| b.peak.total_cmp(&a.peak));
            if a.has("json") {
                let result:Vec<_>=list.iter().map(|s|serde_json::json!({"pid":s.pid,"exe":s.exe,"path":s.path,"peak":s.peak,"state":s.state})).collect();
                println!("{}", serde_json::Value::Array(result));
                return 0;
            }
            println!(
                "{:<8} {:<26} {:>7}  {}",
                "PID",
                "EXE",
                tr(Msg::AppPeak),
                tr(Msg::AppState)
            );
            for s in list {
                println!(
                    "{:<8} {:<26} {:>7.3}  {}",
                    s.pid,
                    truncate(&s.exe, 26),
                    s.peak,
                    tr(match s.state.as_str() {
                        "active" => Msg::Active,
                        "inactive" => Msg::Inactive,
                        "expired" => Msg::Expired,
                        _ => Msg::Unknown,
                    })
                );
            }
        }
        Err(e) => {
            eprintln!("{}", t::session_error(t::windows_error(&e)));
            return 1;
        }
    }
    0
}

fn valid_tone(freq: f32, rate: u32) -> bool {
    freq >= 0. && freq < rate as f32 / 2.
}
fn tone(a: &Args) -> i32 {
    let out = a.get("out", "default");
    let secs: f32 = a.get("seconds", "3").parse().unwrap_or(3.0);
    let freq: f32 = a.get("freq", "440").parse().unwrap_or(440.0);
    let sink = match Sink::open(&out) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{}", t::output_error(out, t::windows_error(&e)));
            return 1;
        }
    };
    if !valid_tone(freq, sink.rate) {
        eprintln!("{}", t::bad_value("--freq", freq));
        return 2;
    }
    let level = a
        .get("level", "0.2")
        .parse::<f32>()
        .unwrap_or(0.2)
        .clamp(0., 1.);
    let result = (|| -> windows::core::Result<()> {
        let mut samples = vec![0.; sink.capacity() as usize * 2];
        let mut left = (sink.rate as f32 * secs) as usize;
        let mut phase = 0_f32;
        let mut started = false;
        while left > 0 {
            let frames = left.min(sink.capacity() as usize - sink.queued()?);
            for pair in samples[..frames * 2].as_chunks_mut::<2>().0 {
                pair.fill(level * phase.sin());
                phase = (phase + step_for(freq, sink.rate)) % std::f32::consts::TAU;
            }
            sink.write_exact(&samples[..frames * 2])?;
            if !started {
                sink.start()?;
                started = true;
            }
            left -= frames;
            sink.wait()?;
        }
        while sink.queued()? > 0 {
            sink.wait()?;
        }
        Ok(())
    })();
    if let Err(e) = result {
        eprintln!("{}", t::windows_error(&e));
        return 1;
    }
    0
}
fn step_for(f: f32, rate: u32) -> f32 {
    std::f32::consts::TAU * f / rate as f32
}

fn run(a: &Args) -> i32 {
    let pid_q = match a.opt("pid") {
        Some(v) => v,
        None => {
            eprintln!("{}", tr(Msg::MissingPid));
            return 1;
        }
    };
    let pid = match sessions::resolve(&pid_q) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let optional = |s: String| (!s.is_empty() && s != "none").then_some(s);
    let route = Route {
        rate: if a.get("rate", "48000") == "96000" {
            mixer::MixRate::High
        } else {
            mixer::MixRate::Standard
        },
        pid,
        source_path: ms_core::process::exe_path(pid),
        output: a.get("out", "CABLE Input"),
        mic: optional(a.get("mic", "default")),
        monitor: optional(a.get("monitor", "none")),
    };
    let c = Arc::new(Controls::default());
    c.set(
        ["music-gain", "mic-gain", "monitor-gain"].map(|k| a.get(k, "1").parse().unwrap_or(1.)),
        true,
        a.get("duck-to", "25").parse().unwrap_or(25),
        a.opt("duck-threshold")
            .and_then(|v| v.parse().ok())
            .unwrap_or(mixer::DEFAULT_THRESHOLD_DB),
    );
    let ctl = c.clone();
    let job = thread::spawn(move || mixer::run(&route, &ctl));
    // Count --seconds from actual playback, not COM or async activation.
    while !job.is_finished() && !c.ready.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(5));
    }
    if !a.has("json") && c.ready.load(Ordering::Acquire) {
        if let Some(format) = c.formats.get() {
            for (name, value) in format.rows() {
                println!("{name}  {value}");
            }
        }
    }
    let start = Instant::now();
    let interval = Duration::from_millis(
        a.get("interval", "1000")
            .parse::<u64>()
            .unwrap_or(1000)
            .clamp(100, 5000),
    );
    let secs = a
        .get("seconds", "inf")
        .parse::<f32>()
        .unwrap_or(f32::INFINITY);
    let mut last = start;
    while !job.is_finished() {
        thread::sleep(Duration::from_millis(20));
        let t = start.elapsed().as_secs_f32();
        if t >= secs {
            c.stop.store(true, Ordering::Release);
            break;
        }
        if last.elapsed() < interval {
            continue;
        }
        last = Instant::now();
        let [m, v, _] = c.take_peaks().map(|p| db(p[0].max(p[1])));
        let [main, monitor] = c.underruns.each_ref().map(|a| a.load(Ordering::Relaxed));
        let under = main + monitor;
        if a.has("json") {
            println!(
                r#"{{"t":{t:.2},"music":{m:.1},"mic":{v:.1},"underruns":{under},"main":{main},"monitor":{monitor}}}"#
            );
        } else {
            println!(
                "{t:.1}s  {} {m:.1} dB  {} {v:.1} dB  {}",
                tr(Msg::Music),
                tr(Msg::Mic),
                t::counts(main, monitor, c.drops.load(Ordering::Relaxed))
            );
        }
    }
    match job.join() {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            eprintln!("{e}");
            1
        }
        Err(_) => 1,
    }
}

fn db(v: f32) -> f32 {
    if v <= 0.000_01 {
        -100.0
    } else {
        20.0 * v.log10()
    }
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

struct Args {
    cmd: String,
    flags: HashMap<String, String>,
}

impl Args {
    fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut it = args.peekable();
        let mut has_language = it.peek().is_some_and(|arg| arg == "--lang");
        if has_language {
            it.next();
            it.next();
        }
        let cmd = it.next().unwrap_or_default();
        let mut flags = HashMap::new();
        while let Some(k) = it.next() {
            let name = k.strip_prefix("--").ok_or_else(|| t::extra_arg(&k))?;
            if name == "lang" {
                if has_language {
                    return Err(t::duplicate(&k));
                }
                has_language = true;
                it.next(); // Already validated by parse_command.
                continue;
            }
            let allowed = match cmd.as_str() {
                "run" => matches!(
                    name,
                    "pid"
                        | "rate"
                        | "mic"
                        | "out"
                        | "monitor"
                        | "duck-to"
                        | "duck-threshold"
                        | "music-gain"
                        | "mic-gain"
                        | "monitor-gain"
                        | "interval"
                        | "json"
                        | "seconds"
                ),
                "tone" => matches!(name, "out" | "seconds" | "freq" | "level"),
                "list-apps" | "list-devices" => name == "json",
                _ => false,
            };
            if !allowed {
                return Err(t::unknown_arg(k));
            }
            let value = if name == "json" {
                String::new()
            } else {
                it.next()
                    .filter(|s| !s.trim().is_empty() && !s.starts_with("--"))
                    .ok_or_else(|| t::missing_value(&k))?
            };
            match name {
                "rate" if !matches!(value.as_str(), "48000" | "96000") => {
                    return Err(t::bad_value(k, value))
                }
                "duck-threshold"
                    if !matches!(
                        value.parse::<i32>(),
                        Ok(mixer::MIN_THRESHOLD_DB..=mixer::MAX_THRESHOLD_DB)
                    ) =>
                {
                    return Err(tr(Msg::BadThreshold).into())
                }
                "duck-to" if !matches!(value.as_str(), "10" | "25" | "50" | "100") => {
                    return Err(tr(Msg::BadDepth).into())
                }
                "interval" => {
                    if value.parse::<u64>().is_err() {
                        return Err(t::bad_interval(value));
                    }
                }
                "seconds" | "freq" | "level" | "music-gain" | "mic-gain" | "monitor-gain" => {
                    let v = value.parse::<f32>().map_err(|_| t::number_required(&k))?;
                    let valid = match name {
                        "seconds" => v > 0.,
                        "freq" => v >= 0.,
                        "level" => (0.0..=1.).contains(&v),
                        _ => (0.0..=2.).contains(&v),
                    };
                    if !v.is_finite() || !valid {
                        return Err(t::bad_value(k, value));
                    }
                }
                _ => {}
            }
            if flags.insert(name.to_string(), value).is_some() {
                return Err(t::duplicate(k));
            }
        }
        Ok(Args { cmd, flags })
    }

    fn has(&self, k: &str) -> bool {
        self.flags.contains_key(k)
    }

    fn get(&self, k: &str, default: &str) -> String {
        self.flags
            .get(k)
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    fn opt(&self, k: &str) -> Option<String> {
        self.flags.get(k).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tone_respects_the_shared_output_nyquist_limit() {
        assert!(!valid_tone(23000., 44100));
        assert!(!valid_tone(24000., 48000));
        assert!(valid_tone(30000., 96000));
        assert!(valid_tone(440., 16000));
    }
    #[test]
    fn invalid_flags_cannot_launch_audio() {
        for args in [
            "run --pid --out default",
            "run --mic",
            "run --rate 44100",
            "run --rate 96",
            "run --pid 123 --seconds NaN",
            "run --mic-gain inf",
            "tone --level bad",
            "run --duck-to 0",
            "run --duck-threshold -61",
            "run --duck-threshold 1",
            "run --duck-threshold -22.5",
            "run --pid 1 --pid 2",
            "run --micc none",
        ] {
            assert!(
                Args::parse(args.split_whitespace().map(str::to_owned)).is_err(),
                "{args}"
            );
        }
        assert!(sessions::resolve("").is_err());
        assert!(sessions::resolve("0").is_err());
        assert!(sessions::resolve("+0").is_err());
    }
}
