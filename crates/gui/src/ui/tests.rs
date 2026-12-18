use super::*;
use crate::model::Model;
use windows::Win32::Graphics::Gdi::*;
#[test]
fn mic_meter_matches_slider_scale() {
    assert_eq!(meter_reading(0.), (0., "−∞ dBFS".into()));
    for db in [-60, -48, -36, -12, 0] {
        let (level, label) = meter_reading(10f32.powf(db as f32 / 10.));
        assert!((level - Threshold.fraction(db)).abs() < 1e-5);
        assert!(label.ends_with(" dBFS"));
    }
    assert_eq!(meter_reading(1e-8).0, 0.);
    assert_eq!(meter_reading(2.).0, 1.);
}
#[test]
fn control_geometry() {
    unsafe {
        let mut a = App::new(Model::new(), Default::default(), 1., 0);
        // Don't rely on the local machine having any audio endpoints.
        a.model.ts = (Some(false), "备份测试".into());
        a.model.settings_read_only = false;
        a.model.cfg.auto_check = true;
        a.model.cfg.monitor = "monitor".into();
        a.model.cfg.mic = "mic".into();
        a.model.error = Some(crate::model::Notice::Message(Msg::NoOutput));
        a.model.cfg.volume = [150, 100, 0];
        a.model.ducking = true;
        a.model.levels = [[1., 0.1]; 3];
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, 1600, 1600);
        let prev = SelectObject(dc, bitmap);
        for scale in [1., 1.25, 1.5, 2.] {
            a.scale = scale;
            for (w, h) in [(406., 460.), (488., 505.), (750., 650.)] {
                use SettingsTab::*;
                for (tab, expanded, failed) in [
                    (Some(General), false, false),
                    (Some(Advanced), false, false),
                    (None, true, false),
                    (None, false, false),
                    (Some(About), false, false),
                    (Some(About), false, true),
                ] {
                    a.tab = tab;
                    a.model.cfg.voice_expanded = expanded;
                    a.updater.error = failed.then(|| "HTTP 404".into());
                    let rc = RECT {
                        right: (w * scale) as i32,
                        bottom: (h * scale) as i32,
                        ..Default::default()
                    };
                    paint(&mut a, dc, rc).unwrap();
                    let has = |key| a.regions.iter().any(|(id, _)| *id == key);
                    for action in [ChooseRate, Settings, Start, Error] {
                        assert!(has(action));
                    }
                    for item in SettingsTab::ALL {
                        assert_eq!(has(Tab(item)), tab.is_some());
                    }
                    for key in [ChooseLanguage, Theme, Tray] {
                        assert_eq!(has(key), tab == Some(General));
                    }
                    for key in [Check, AutoCheck, AutoDownload, ReleasePage, Project] {
                        assert_eq!(has(key), tab == Some(About));
                    }
                    assert_eq!(has(UpdateError), failed);
                    for key in [Limit, Ts] {
                        assert_eq!(has(key), tab == Some(Advanced));
                    }
                    for key in [Slider(Threshold), Number(Threshold)] {
                        assert_eq!(has(key), tab == Some(Advanced) || expanded);
                    }
                    for (i, (id, r)) in a.regions.iter().enumerate() {
                        assert!(
                            r.left >= 0. && r.top >= 0. && r.right <= w && r.bottom <= h,
                            "{id:?} bounds"
                        );
                        assert!(
                            r.right - r.left >= 24. && r.bottom - r.top >= 24.,
                            "{id:?} size"
                        );
                        for (other, s) in &a.regions[..i] {
                            assert!(
                                s.right <= r.left
                                    || s.left >= r.right
                                    || s.bottom <= r.top
                                    || s.top >= r.bottom,
                                "{w}×{h} {id:?} overlaps {other:?}"
                            );
                        }
                    }
                }
            }
        }
        SelectObject(dc, prev);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
    }
}

#[test]
fn tab_navigation_stops_only_the_mic_test() {
    use SettingsTab::*;
    unsafe {
        let hwnd = Default::default();
        let mut app = App::new(Model::new(), Default::default(), 1., 0);
        app.tab = Some(Advanced);
        app.regions = [Tab(General), Tab(Advanced), Tab(About), Duck, Settings]
            .into_iter()
            .map(|id| (id, rect(0., 0., 30., 30.)))
            .collect();
        app.move_focus(false);
        assert_eq!(app.focus, Some(Tab(Advanced)));
        app.move_focus(false);
        assert_eq!(app.focus, Some(Duck));
        app.move_focus(true);
        assert_eq!(app.focus, Some(Tab(Advanced)));
        app.key(hwnd, 27);
        assert_eq!(app.focus, Some(Settings));
        app.action(hwnd, Settings);
        assert_eq!(app.tab, Some(General));
        assert_eq!(app.focus, Some(Tab(General)));
        app.key(hwnd, 39);
        assert_eq!(app.tab, Some(Advanced));
        app.model.testing = true;
        app.action(hwnd, Tab(Advanced));
        assert!(app.model.testing);
        app.key(hwnd, 39);
        assert!(!app.model.testing);
        assert_eq!(app.tab, Some(About));
        app.model.wanted = true;
        app.key(hwnd, 39);
        assert_eq!(app.tab, Some(General));
        app.key(hwnd, 37);
        assert_eq!(app.focus, Some(Tab(About)));
        app.key(hwnd, 27);
        assert_eq!(app.tab, None);
        assert!(app.model.wanted);
        app.action(hwnd, Tab(About));
        assert_eq!(app.tab, Some(About));
        app.action(hwnd, Settings);
        assert_eq!(app.tab, None);
    }
}

#[test]
fn about_controls_follow_update_and_audio_state() {
    let mut a = App::new(Model::new(), Default::default(), 1., 0);
    a.model.settings_read_only = false;
    a.model.cfg.auto_check = false;
    a.model.error = None;
    a.updater = crate::update::Updater::sample(false);
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, 406, 460);
        let prev = SelectObject(dc, bitmap);
        let draw = |app: &mut App| {
            paint(
                app,
                dc,
                RECT {
                    right: 406,
                    bottom: 460,
                    ..Default::default()
                },
            )
            .unwrap();
            app.regions.iter().map(|(id, _)| *id).collect::<Vec<_>>()
        };
        let badge = Tab(SettingsTab::About);
        assert!(draw(&mut a).contains(&badge));
        a.focus = Some(ChooseRate);
        a.move_focus(true);
        assert_eq!(a.focus, Some(badge));
        a.action(Default::default(), badge);
        let actions = draw(&mut a);
        assert!(actions.contains(&Download) && actions.contains(&Notes));
        assert!(actions.contains(&AutoCheck) && !actions.contains(&AutoDownload));
        let positions = |app: &App| {
            app.regions
                .iter()
                .filter(|(id, _)| matches!(id, AutoCheck | ReleasePage | Project))
                .map(|(id, r)| (*id, r.top, r.bottom))
                .collect::<Vec<_>>()
        };
        let before = positions(&a);
        a.updater = crate::update::Updater::new();
        draw(&mut a);
        assert_eq!(positions(&a), before);
        a.updater = crate::update::Updater::sample(true);
        assert!(draw(&mut a).contains(&Install));
        a.model.wanted = true;
        assert!(!draw(&mut a).contains(&Install));
        a.model.wanted = false;
        a.model.testing = true;
        assert!(!draw(&mut a).contains(&Install));
        a.model.testing = false;
        a.model.settings_read_only = true;
        assert!(!draw(&mut a).contains(&AutoCheck));
        SelectObject(dc, prev);
        let _ = DeleteObject(bitmap);
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
    }
}
