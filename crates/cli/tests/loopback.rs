//! Hardware test. Run explicitly with a local playback endpoint.
//! Compare the arrival times of the same bursts on two process loopback taps.
//! This excludes DAC, virtual-cable and voice-chat network delay.
use ms_core::{com::Com, process_capture::ProcessCapture, sink::Sink};
use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn absent_pid_cannot_open_a_stream() {
    let output = Command::new(env!("CARGO_BIN_EXE_ms-engine"))
        .args([
            "run",
            "--pid",
            "4294967295",
            "--lang",
            "zh-CN",
            "--mic",
            "none",
            "--out",
            "default",
            "--seconds",
            "0.15",
            "--interval",
            "100",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("音源进程"));
}

#[test]
#[ignore = "renders a low-level synthetic source for the loopback test"]
fn source() {
    let _com = Com::init_mta().unwrap();
    let sink = Sink::open("default").unwrap();
    let mut buffer = vec![0.; 2 * sink.capacity() as usize];
    let mut pos = 0;
    let rate = sink.rate as usize;
    while pos < rate * 4 {
        let n = (sink.capacity() as usize - sink.queued().unwrap()) * 2;
        for p in buffer[..n].as_chunks_mut::<2>().0 {
            let gate = pos >= rate && pos % (rate / 2) < rate * 5 / 32;
            p.fill(if gate {
                0.00003 * (pos as f32 * std::f32::consts::TAU * 440. / rate as f32).sin()
            } else {
                0.
            });
            pos += 1;
        }
        sink.write_exact(&buffer[..n]).unwrap();
        if pos == n / 2 {
            sink.start().unwrap();
        }
        sink.wait().unwrap();
    }
}

#[test]
#[ignore = "requires Windows process loopback and an active playback device"]
fn loopback_latency() {
    check_latency("48000");
}
#[test]
#[ignore = "requires Windows process loopback and an active playback device"]
fn loopback_latency_96k() {
    check_latency("96000");
}
fn check_latency(rate: &str) {
    let _com = Com::init_mta().unwrap();
    let mut src = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "source"])
        .spawn()
        .unwrap();
    let mix = Command::new(env!("CARGO_BIN_EXE_ms-engine"))
        .stdout(Stdio::piped())
        .args([
            "run",
            "--out",
            "default",
            "--mic",
            "none",
            "--seconds",
            "4.2",
            "--lang",
            "en-US",
            "--rate",
            rate,
            "--pid",
            &src.id().to_string(),
        ])
        .spawn()
        .unwrap();
    let inputs = [
        ProcessCapture::open(src.id()).unwrap(),
        ProcessCapture::open(mix.id()).unwrap(),
    ];
    let mut on = [false; 2];
    let mut taps = [vec![], vec![]];
    let mut buf = Vec::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(3900) {
        for (i, cap) in inputs.iter().enumerate() {
            buf.clear();
            cap.drain(&mut buf).unwrap();
            if buf.is_empty() {
                continue;
            }
            let high = buf.iter().any(|x| x.abs() > 0.00001);
            if high && !on[i] {
                taps[i].push(start.elapsed().as_micros() as i64);
            }
            on[i] = high;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(src.wait().unwrap().success());
    let result = mix.wait_with_output().unwrap();
    let log = String::from_utf8(result.stdout).unwrap();
    print!("{log}");
    assert!(result.status.success());
    let khz = rate.parse::<u32>().unwrap() / 1000;
    assert!(log
        .lines()
        .any(|line| line.starts_with(&format!("Mix rate  {khz} kHz"))));
    let mut delays: Vec<_> = taps[0]
        .iter()
        .zip(&taps[1])
        .map(|(a, b)| (b - a) as f32 / 1000.)
        .collect();
    println!("relative loopback latency (ms): {delays:?}, taps (us): {taps:?}");
    assert_eq!(taps[0].len(), 6);
    assert_eq!(taps[1].len(), 6);
    delays.sort_by(f32::total_cmp);
    assert!(delays[0] >= 0. && delays[5] < 150.);
}

#[test]
fn localized_help_errors_and_audio_context() {
    let cli = env!("CARGO_BIN_EXE_ms-engine");
    for (tag, usage, missing, process) in [
        ("en-US", "Usage", "Missing --pid", "Source process"),
        ("zh-CN", "用法", "缺少 --pid", "音源进程"),
    ] {
        let help = Command::new(cli)
            .args(["--lang", tag, "help"])
            .output()
            .unwrap();
        assert!(help.status.success());
        let text = String::from_utf8(help.stdout).unwrap();
        assert!(text.contains(usage) && text.contains("--duck-threshold"));
        let bad = Command::new(cli)
            .args(["run", "--lang", tag])
            .output()
            .unwrap();
        assert!(!bad.status.success());
        assert!(String::from_utf8_lossy(&bad.stderr).contains(missing));
        let err = Command::new(cli)
            .args(["run", "--pid", "4294967295", "--mic", "none", "--lang", tag])
            .output()
            .unwrap();
        assert!(!err.status.success());
        assert!(String::from_utf8_lossy(&err.stderr).contains(process));
    }
    let invalid = Command::new(cli)
        .args(["--lang", "invalid", "help"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
}

#[test]
fn language_option_does_not_join_unrelated_arguments() {
    let cli = env!("CARGO_BIN_EXE_ms-engine");
    for (args, expected) in [
        (
            vec![
                "run",
                "--pid",
                "--lang",
                "en-US",
                "4294967295",
                "--mic",
                "none",
                "--seconds",
                "0.1",
            ],
            "--pid requires a value",
        ),
        (
            vec!["--lang", "en-US", "help", "--lang", "zh-CN"],
            "Duplicate option --lang",
        ),
        (vec!["help", "--lang"], "--lang"),
    ] {
        let output = Command::new(cli).args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}
