use super::*;

impl Frame<'_> {
    pub(super) fn voice(
        &self,
        hit: &mut dyn FnMut(crate::Action, Rect),
        note: &mut String,
        y: f32,
        step: f32,
    ) {
        let Frame {
            a,
            c,
            w,
            pad,
            right,
            message: _,
            colors,
        } = *self;
        let m = &a.model;
        let Palette {
            bg,
            fg,
            sub,
            accent,
            soft,
            track,
            panel,
            green,
            orange,
            ..
        } = colors;
        let cy = y + step * 0.5;
        c.text(rect(pad, cy - 15., 92., 30.), tr(Msg::Threshold), 9, fg);
        let rail = rect(pad + 95., y + 2., w - 2. * pad - 183., step - 4.);
        let number = rect(right - 82., y + 2., 86., step - 4.);
        hit(Slider(Threshold), rail);
        hit(Number(Threshold), number);
        let x = rail.left + 7.;
        let len = rail.right - rail.left - 14.;
        let f = Threshold.fraction(m.cfg.duck_threshold_db);
        c.fill(rect(x, cy - 2., len, 4.), 2., track);
        c.fill(rect(x, cy - 2., len * f, 4.), 2., accent);
        c.fill(rect(x + len * f - 7., cy - 7., 14., 14.), 7., accent);
        c.fill(rect(x + len * f - 4., cy - 4., 8., 8.), 4., panel);
        if let Some((Threshold, s)) = &a.edit {
            c.fill(number, 5., soft);
            c.text(number, &format!("−{s}| dBFS"), 5, accent);
            *note = tr(Msg::EditThreshold).into();
        } else {
            let label = format!("{} dBFS", m.cfg.duck_threshold_db).replace('-', "−");
            c.text(rect(right - 82., cy - 15., 82., 30.), &label, 4, fg);
        }
        let meter_y = cy + step;
        let issue = m.mic_issue();
        let live = issue.is_none() && m.meter_live();
        let (level, reading) = if live {
            meter_reading(m.mic_power)
        } else {
            (0., issue.map(tr).unwrap_or("—").into())
        };
        let marker = x + len * f;
        let exceeded =
            live && m.mic_power >= ms_core::mixer::threshold_power(m.cfg.duck_threshold_db);
        if !m.wanted && (issue.is_none() || m.testing) {
            let button = rect(
                pad - 3.,
                meter_y - (step - 4.).min(28.) / 2.,
                82.,
                (step - 4.).min(28.),
            );
            hit(TestMic, button);
            c.fill(
                button,
                6.,
                if a.hover == Some(TestMic) {
                    track
                } else {
                    soft
                },
            );
            c.text(
                button,
                if m.testing {
                    tr(Msg::StopMicTest)
                } else {
                    tr(Msg::StartMicTest)
                },
                3,
                accent,
            );
        } else {
            c.text(
                rect(pad, meter_y - 14., 92., 28.),
                tr(Msg::LiveLevel),
                9,
                fg,
            );
        }
        c.fill(rect(x, meter_y - 4., len, 8.), 3., track);
        if level > 0. {
            c.fill(rect(x, meter_y - 4., len * level, 8.), 3., green);
            if exceeded {
                c.fill(
                    rect(marker, meter_y - 4., len * (level - f).max(0.), 8.),
                    2.,
                    orange,
                );
            }
        }
        c.fill(rect(marker - 2., meter_y - 8., 4., 16.), 1., bg);
        c.fill(rect(marker - 1., meter_y - 8., 2., 16.), 1., fg);
        c.text(
            rect(right - 89., meter_y - 14., 89., 28.),
            &reading,
            7,
            if exceeded { accent } else { sub },
        );
        if !matches!(a.edit, Some((Threshold, _))) {
            if let Some(reason) = issue {
                *note = match reason {
                    Msg::Disabled | Msg::Disconnected => tr(Msg::MicSelectHint),
                    Msg::Muted | Msg::ZeroVolume => tr(Msg::MicUnmuteHint),
                    _ => tr(Msg::MicLoading),
                }
                .into();
            } else if live {
                let state = if m.cfg.duck_to == 100 {
                    tr(Msg::DuckingOff)
                } else if m.ducking && m.testing {
                    tr(Msg::Triggered)
                } else if m.ducking {
                    tr(Msg::MusicDucked)
                } else if exceeded {
                    tr(Msg::Above)
                } else {
                    tr(Msg::Below)
                };
                *note = format!(
                    "{}  ·  {state}",
                    if m.testing {
                        tr(Msg::InputOnly)
                    } else {
                        tr(Msg::MicRms)
                    }
                );
            } else if !m.wanted {
                *note = tr(Msg::MicTestHint).into();
            }
        }
    }
}
