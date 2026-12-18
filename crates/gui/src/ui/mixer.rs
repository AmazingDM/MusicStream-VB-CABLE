use super::*;

impl Frame<'_> {
    pub(super) fn mixer(&self, hit: &mut dyn FnMut(crate::Action, Rect), note: &mut String) {
        let Frame {
            a,
            c,
            w,
            pad,
            right,
            message,
            colors,
        } = *self;
        let m = &a.model;
        let Palette {
            fg,
            sub,
            line,
            accent,
            soft,
            track,
            red,
            panel,
            green,
            orange,
            ..
        } = colors;
        let half = w / 2.;
        for i in 0..2 {
            let (x, end) = if i == 0 {
                (pad, half - 19.)
            } else {
                (half + 19., right)
            };
            let r = rect(x - 4., 4., end - x + 8., 55.);
            hit(Select(i), r);
            c.text(
                rect(x, 7., end - x, 20.),
                [tr(Msg::Source), tr(Msg::Output)][i],
                0,
                sub,
            );
            let mut name = m.name(i);
            if i == 1 && name.starts_with("CABLE Input (") {
                if let Some((s, _)) = name.split_once(" (") {
                    name = s.into();
                }
            }
            c.text(rect(x, 27., end - x - 20., 30.), &name, 2, fg);
            c.text(rect(end - 18., 27., 18., 30.), "\u{e70d}", 10, sub);
        }
        c.text(rect(half - 15., 22., 30., 30.), "\u{e72a}", 6, sub);
        let open = m.cfg.voice_expanded;
        let height = if open { 98. } else { 38. };
        let top = 64. + height;
        c.fill(rect(0., 64., w, height), 0., panel);
        c.fill(rect(pad, 64., w - 2. * pad, 1.), 0., line);
        let tab = rect(pad - 4., 66., w - 2. * pad - 164., 34.);
        let choice = rect(right - 164., 66., 168., 34.);
        hit(Voice, tab);
        c.text(
            rect(pad, 66., 19., 34.),
            if open { "\u{e70e}" } else { "\u{e70d}" },
            10,
            accent,
        );
        c.text(
            rect(pad + 26., 66., tab.right - pad - 26., 34.),
            tr(Msg::WhenSpeaking),
            1,
            fg,
        );
        hit(Duck, choice);
        c.text(
            rect(choice.left, 66., 140., 34.),
            tr(crate::model::DUCK_OPTIONS[m.cfg.duck_index()].1),
            4,
            accent,
        );
        c.text(rect(right - 18., 66., 18., 34.), "\u{e70d}", 10, sub);
        if open {
            self.voice(hit, note, 102., 30.);
        }
        let step = (message - top) / 3.;
        for i in 0..3 {
            let y = top + i as f32 * step;
            let center = y + (step * 0.32).max(20.);
            let off = m.disabled(i);
            let mute = m.cfg.mute[i];
            let ducked = i == 0 && m.music_ducked();
            c.fill(rect(pad, y, w - 2. * pad, 1.), 0., line);
            let ico = rect(pad, center - 17., 34., 34.);
            if !off {
                hit(Mute(i), ico);
            }
            let x = pad + ((w - 2. * pad) * 0.46).clamp(158., 310.);
            let left = pad + 44.;
            if i > 0 {
                let start = if off { pad } else { left - 4. };
                hit(
                    Select(i + 1),
                    rect(start, center - 18., x - 6. - start, 36.),
                );
                c.text(rect(x - 28., center - 13., 20., 26.), "\u{e70d}", 10, sub);
                c.text(
                    rect(left, center - 1., x - left - 31., 19.),
                    &m.name(i + 1),
                    0,
                    sub,
                );
            }
            c.fill(
                ico,
                8.,
                if off {
                    line
                } else if a.hover == Some(Mute(i)) {
                    track
                } else {
                    soft
                },
            );
            c.text(
                ico,
                if off || mute {
                    "\u{e74f}"
                } else {
                    ["\u{e8d6}", "\u{e720}", "\u{e7f6}"][i]
                },
                6,
                if off {
                    sub
                } else if mute {
                    red
                } else {
                    accent
                },
            );
            c.text(
                rect(
                    left,
                    if i == 0 { center - 16. } else { center - 18. },
                    x - left - 28.,
                    if i == 0 { 32. } else { 19. },
                ),
                if ducked {
                    tr(Msg::MusicDucked)
                } else {
                    [tr(Msg::Music), tr(Msg::Mic), tr(Msg::Monitor)][i]
                },
                1,
                if off {
                    sub
                } else if ducked {
                    accent
                } else {
                    fg
                },
            );

            let end = right - 119.;
            let levels = m.levels[i];
            let db = |v: f32| 20. * v.max(0.00001).log10();
            let n = ((end - x) / 5.).floor() as usize;
            for (ch, v) in levels.into_iter().enumerate() {
                let lit = ((db(v) + 60.) / 60.).clamp(0., 1.);
                for k in 0..n {
                    let pos = (k + 1) as f32 / n as f32;
                    let col = if pos > lit || off {
                        track
                    } else if pos > 0.95 {
                        red
                    } else if pos > 0.8 {
                        orange
                    } else {
                        green
                    };
                    c.fill(
                        rect(x + k as f32 * 5., center - 6. + ch as f32 * 7., 3.5, 5.),
                        0.8,
                        col,
                    );
                }
            }
            let peak = db(levels[0].max(levels[1]));
            let read = if off {
                tr(Msg::Disabled).into()
            } else if mute {
                tr(Msg::Muted).into()
            } else if peak < -60. {
                "−∞ dB".into()
            } else {
                format!("{peak:.0} dB")
            };
            c.text(
                rect(end + 2., center - 13., 57., 26.),
                &read,
                7,
                if mute && !off { red } else { sub },
            );
            let number = rect(right - 57., center - 16., 57., 32.);
            if !off {
                hit(Number(Volume(i)), number);
            }
            if let Some((_, s)) = a.edit.as_ref().filter(|(j, _)| *j == Volume(i)) {
                c.fill(number, 5., soft);
                c.text(number, &format!("{s}|"), 5, accent);
            } else {
                c.text(
                    number,
                    &format!("{}%", m.cfg.volume[i]),
                    4,
                    if off { sub } else { fg },
                );
            }
            let mid = (y + step * 0.75).max(center + 31.);
            let x = pad + 7.;
            let len = w - 2. * x;
            let f = Volume(i).fraction(m.cfg.volume[i] as i32);
            if !off {
                hit(Slider(Volume(i)), rect(pad, mid - 12., w - pad * 2., 24.));
            }
            c.fill(rect(x, mid - 2.5, len, 5.), 2.5, track);
            let col = if off || mute { sub } else { accent };
            c.fill(rect(x, mid - 2.5, len * f, 5.), 2.5, col);
            c.fill(rect(x + len * f - 7.5, mid - 7.5, 15., 15.), 7.5, col);
            c.fill(rect(x + len * f - 4.5, mid - 4.5, 9., 9.), 4.5, panel);
        }
        if matches!(a.edit, Some((Volume(_), _))) {
            *note = tr(Msg::EditGain).into();
        } else if let Some(Select(i)) = a.hover {
            *note = m.name(i);
        } else if let Some(Mute(i)) = a.hover {
            *note = if m.cfg.mute[i] {
                tr(Msg::Unmute)
            } else {
                tr(Msg::Mute)
            }
            .into();
        } else if m.counts != [0; 3] {
            *note = t::counts(m.counts[0], m.counts[1], m.counts[2]);
        } else if m.clip.is_some_and(|t| t.elapsed().as_millis() < 900) {
            *note = if m.cfg.limit {
                tr(Msg::LimitHint)
            } else {
                tr(Msg::Clipping)
            }
            .into();
        }
    }
}
