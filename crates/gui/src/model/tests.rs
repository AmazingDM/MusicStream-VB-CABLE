use super::*;
use ms_core::i18n::Language;
use std::fs;
#[test]
fn old_settings_and_live_format_paths() {
    let mut cfg: Settings = serde_json::from_str(r#"{"volume":[80,70,60]}"#).unwrap();
    assert_eq!(cfg.mix_rate, MixRate::Standard);
    assert!(cfg.auto_check && !cfg.auto_download && !cfg.voice_expanded);
    cfg.voice_expanded = true;
    cfg.auto_download = true;
    cfg.auto_check = false;
    cfg.mix_rate = MixRate::High;
    let saved = serde_json::to_string(&cfg).unwrap();
    let loaded: Settings = serde_json::from_str(&saved).unwrap();
    assert_eq!(loaded.mix_rate, MixRate::High);
    assert_eq!(loaded.volume, [80, 70, 60]);
    assert!(loaded.voice_expanded && loaded.auto_download && !loaded.auto_check);
    let rows = Formats {
        mix: loaded.mix_rate,
        music: Some(44100),
        mic: Some(mixer::MicFormat {
            rate: 48000,
            channels: 1,
            bits: 16,
            float: false,
        }),
        output: Some(48000),
        monitor: Some(96000),
    }
    .rows();
    assert_eq!(rows[1].1, "44.1 kHz → 96 kHz");
    assert_eq!(rows[2].1, "48 kHz → 96 kHz · PCM16 · 1 ch");
    assert_eq!(rows[3].1, "96 kHz → 48 kHz");
    assert_eq!(rows[4].1, "96 kHz");
}
#[test]
fn missing_settings_and_broken_settings_are_distinct() {
    let dir = std::env::temp_dir().join(format!(
        "musicstream-settings-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    let p = dir.join("settings.json");
    assert_eq!(Settings::load(&p).unwrap().volume, [100, 100, 80]);
    fs::write(&p, b"{").unwrap();
    assert!(Settings::load(&p).is_err());
    assert_eq!(fs::read(&p).unwrap(), b"{");
    fs::write(
        &p,
        r#"{"duck_threshold_db":-99,"mic":"off","volume":[170,0,73]}"#,
    )
    .unwrap();
    let loaded = Settings::load(&p).unwrap();
    assert_eq!(loaded.duck_threshold_db, -60);
    assert_eq!(loaded.mic, "off");
    assert_eq!(loaded.volume, [150, 0, 73]);
    fs::remove_file(p).unwrap();
    fs::remove_dir(dir).unwrap();
}
#[test]
fn dismiss_only_the_error_actually_shown() {
    let mut m = Model::new();
    m.error = Some(Notice::Message(Msg::Feedback));
    m.scan_error = Some(windows::core::Error::from_hresult(
        windows::Win32::Foundation::E_FAIL,
    ));
    assert_ne!(m.display_error(), tr(Msg::Feedback));
    m.dismiss_error();
    assert_eq!(m.display_error(), tr(Msg::Feedback));
    m.dismiss_error();
    assert!(m.display_error().is_empty());
}
#[test]
fn language_settings_keep_audio_options() {
    let cfg: Settings =
        serde_json::from_str(r#"{"language":"fr-FR","mic":"off","duck_threshold_db":-42}"#)
            .unwrap();
    assert_eq!(cfg.language, Language::System);
    let alias: Settings = serde_json::from_str(r#"{"language":"EN-us"}"#).unwrap();
    assert_eq!(alias.language, Language::English);
    assert_eq!(cfg.mic, "off");
    assert_eq!(cfg.duck_threshold_db, -42);
    for lang in Language::ALL {
        let tag = serde_json::to_value(lang).unwrap();
        assert_eq!(Language::parse(tag.as_str().unwrap()), Some(lang));
    }
}
#[test]
fn ducking_settings_round_trip() {
    let mut cfg: Settings = serde_json::from_str(r#"{"volume":[85,100,60]}"#).unwrap();
    assert_eq!(cfg.language, Language::System);
    cfg.language = Language::English;
    assert_eq!(cfg.duck_to, 25);
    assert_eq!(cfg.duck_threshold_db, -36);
    cfg.duck_threshold_db = -47;
    for (i, (pct, _)) in DUCK_OPTIONS.iter().enumerate() {
        cfg.duck_to = *pct;
        let saved: Settings = serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(saved.duck_index(), i);
        assert_eq!(saved.language, Language::English);
        assert_eq!(saved.duck_threshold_db, -47);
        assert_eq!(saved.volume, [85, 100, 60]);
    }
}
#[test]
fn rebind_by_path() {
    let a = |pid, state: &str| AppSession {
        pid,
        state: state.into(),
        path: r"C:\Program Files\My Music.exe".into(),
        exe: "My Music.exe".into(),
        peak: 0.,
    };
    let v = [a(1, "inactive"), a(2, "active")];
    assert_eq!(find_source(&v, 1, &v[0].path, false), Some(1));
    assert_eq!(find_source(&v, 2, "other.exe", false), None);
    assert_eq!(find_source(&[], 1, &v[0].path, false), None);
}
#[test]
fn scans_update_sources_without_overwriting_the_selection_or_other_errors() {
    let app = |pid| AppSession {
        pid,
        exe: format!("{pid}.exe"),
        path: format!("C:\\{pid}.exe"),
        peak: 0.,
        state: "active".into(),
    };
    let mut m = Model::new();
    m.cfg = Settings::default();
    m.error = Some(Notice::Message(Msg::PlayFirst));
    m.apply_catalog(Catalog::default());
    assert!(m.error.is_some());
    m.apply_catalog(Catalog {
        apps: vec![app(1)],
        ..Catalog::default()
    });
    assert!(m.error.is_none());
    assert_eq!(m.pid, 1);
    m.error = Some(Notice::Message(Msg::TsQuit));
    m.apply_catalog(Catalog {
        apps: vec![app(2), app(1)],
        ..Catalog::default()
    });
    assert_eq!(m.pid, 1);
    assert!(matches!(m.error, Some(Notice::Message(Msg::TsQuit))));
}
#[test]
fn temporary_scan_failure_does_not_cancel_audio() {
    let mut m = Model::new();
    let (tx, updates) = mpsc::sync_channel(1);
    m.updates = updates;
    m.loaded = true;
    m.wanted = true;
    m.status = Msg::Waiting;
    m.cfg.source = r"C:\Player.exe".into();
    m.cfg.mic = "off".into();
    m.cfg.monitor = "off".into();
    m.cfg.output = "speakers".into();
    tx.send(Err(windows::core::Error::from_hresult(
        windows::Win32::Foundation::E_FAIL,
    )))
    .unwrap();
    m.tick(false);
    assert!(m.wanted && m.loaded);
    assert_eq!(m.status, Msg::Waiting);
    assert!(m.scan_error.is_some());
    tx.send(Ok(Catalog::default())).unwrap();
    m.tick(false);
    assert!(m.scan_error.is_none());
    assert!(!m.wanted && matches!(m.error, Some(Notice::Endpoint(Msg::Output))));
}

#[test]
fn explicit_pid_survives_another_session_becoming_active() {
    let mut m = Model::new();
    m.cfg = Settings::default();
    let session = |pid, state: &str| AppSession {
        pid,
        path: r"C:\Player.exe".into(),
        exe: "Player.exe".into(),
        peak: 0.,
        state: state.into(),
    };
    m.apply_catalog(Catalog {
        apps: vec![session(1, "active"), session(2, "active")],
        ..Catalog::default()
    });
    m.settings_read_only = true;
    m.choose(0, 1);
    m.apply_catalog(Catalog {
        apps: vec![session(1, "active"), session(2, "inactive")],
        ..Catalog::default()
    });
    assert_eq!(m.pid, 2);
    m.apply_catalog(Catalog {
        apps: vec![session(1, "active")],
        ..Catalog::default()
    });
    assert_eq!(m.pid, 1);
}

#[test]
fn lost_device_and_monitor_feedback() {
    let mut m = Model::new();
    let dev = |name: &str| DeviceInfo {
        index: 0,
        flow: "render",
        name: name.into(),
        id: name.into(),
        is_default: true,
        state: "active".into(),
    };
    m.loaded = true;
    m.catalog.outputs = vec![dev("Speakers"), dev("CABLE In 16ch")];
    m.catalog.inputs = vec![dev("CABLE Output")];
    m.cfg.output = "Speakers".into();
    m.cfg.monitor = "CABLE In 16ch".into();
    m.cfg.mic = "CABLE Output".into();
    m.pid = 42;
    assert!(matches!(m.route(), Err(Notice::Message(Msg::Feedback))));
    m.cfg.mic = "off".into();
    assert_eq!(m.route().unwrap().unwrap().pid, 42);
    m.catalog.outputs.clear();
    m.wanted = true;
    m.counts = [1, 2, 3];
    m.sync();
    assert!(!m.wanted && matches!(m.error, Some(Notice::Endpoint(Msg::Output))));
    assert_eq!(m.counts, [0; 3]);
    m.apply_catalog(Catalog {
        outputs: vec![dev("Speakers"), dev("CABLE In 16ch")],
        ..Catalog::default()
    });
    assert!(m.error.is_none());
    assert!(!m.wanted && m.job.is_none());
}
#[test]
fn no_virtual_feedback() {
    assert!(feedback(
        "CABLE Input (VB-Audio)",
        "CABLE Output (VB-Audio)"
    ));
    assert!(!feedback("CABLE Input", "USB mic"));
    assert!(feedback("CABLE-A Input", "CABLE-A Output"));
    assert!(!feedback("CABLE-A Input", "CABLE-B Output"));
}

#[test]
fn audio_controls_lock_install_until_idle() {
    let mut m = Model::new();
    assert!(m.audio_idle());
    m.testing = true;
    assert!(!m.audio_idle());
    m.testing = false;
    m.wanted = true;
    assert!(!m.audio_idle());
    m.wanted = false;
    assert!(m.audio_idle());
}

#[test]
fn testing_the_mic_does_not_report_ducked_music() {
    let mut m = Model::new();
    m.cfg.mute[0] = false;
    m.ducking = true;
    m.status = Msg::Testing;
    assert!(!m.music_ducked());
    m.status = Msg::Streaming;
    assert!(m.music_ducked());
    m.cfg.mute[0] = true;
    assert!(!m.music_ducked());
}
