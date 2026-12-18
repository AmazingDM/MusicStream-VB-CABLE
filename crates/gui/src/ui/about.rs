use super::{settings::Hit, *};

impl Frame<'_> {
    pub(super) fn about(&self, hit: &mut Hit<'_>, note: &mut String) {
        let Frame {
            a,
            c,
            pad,
            right,
            message,
            colors,
            ..
        } = *self;
        let Palette {
            fg,
            sub,
            accent,
            soft,
            on,
            red,
            line,
            ..
        } = colors;
        let m = &a.model;
        let u = &a.updater;
        let heading = if message < 410. { 24. } else { 32. };
        let header = if message < 410. { 52. } else { 66. };
        // Keep switches and links stationary when a background check reveals actions.
        let status_height = 66.;
        let mut y = settings::TAB_HEIGHT;
        let step = ((message - y - header - 2. * heading - status_height - 6.) / 5.).min(48.);
        let cy = y + header / 2.;
        c.fill(rect(pad, cy - 18., 36., 36.), 9., accent);
        for (i, height) in [9., 17., 24., 14., 8.].into_iter().enumerate() {
            c.fill(
                rect(pad + 5. + i as f32 * 5.8, cy - height / 2., 2.8, height),
                1.4,
                on,
            );
        }
        c.text(rect(pad + 48., cy - 21., 164., 23.), "MusicStream", 8, fg);
        c.text(
            rect(pad + 48., cy + 2., 164., 19.),
            concat!(env!("CARGO_PKG_VERSION"), " · Windows x64"),
            0,
            sub,
        );
        let check = rect(right - 122., cy - 17., 122., 34.);
        if !u.busy() {
            hit(Check, check);
        }
        c.fill(check, 7., soft);
        c.text(
            check,
            tr(Msg::CheckNow),
            5,
            if u.busy() { sub } else { accent },
        );

        y += header;
        self.heading(y, heading, Msg::Updates);
        y += heading;
        let writable = !m.settings_read_only;
        self.switch(
            hit,
            self.row(y, step),
            AutoCheck,
            Msg::AutoCheck,
            writable.then_some(m.cfg.auto_check),
        );
        y += step;
        self.switch(
            hit,
            self.row(y, step),
            AutoDownload,
            Msg::AutoDownload,
            (writable && m.cfg.auto_check).then_some(m.cfg.auto_download),
        );
        y += step;
        let status = match &u.package {
            Some(p) if !u.busy() => {
                format!("{}  ·  v{}", tr(u.status), p.version)
            }
            _ => tr(u.status).to_owned(),
        };
        c.text(
            rect(pad, y, right - pad, 32.),
            &status,
            1,
            if u.error.is_some() { red } else { fg },
        );
        note.clear();
        if u.package.is_none() && u.error.is_none() {
            let hint = if writable && m.cfg.auto_check {
                Msg::CheckHint
            } else {
                Msg::ManualCheck
            };
            c.text(rect(pad, y + 30., right - pad, 28.), tr(hint), 0, sub);
        }
        let details = if u.error.is_some() {
            Some((UpdateError, Msg::Details))
        } else if u
            .package
            .as_ref()
            .is_some_and(|p| !p.notes.trim().is_empty())
        {
            Some((Notes, Msg::Notes))
        } else {
            None
        };
        if let Some((action, label)) = details {
            let r = rect(pad, y + 30., 116., 31.);
            hit(action, r);
            c.fill(r, 6., soft);
            c.text(r, tr(label), 3, accent);
        }
        if u.package.is_some() && !u.busy() {
            let r = rect(right - 154., y + 30., 154., 31.);
            let ready = u.ready();
            let enabled = !ready || m.audio_idle();
            if enabled {
                hit(if ready { Install } else { Download }, r);
            }
            c.fill(r, 7., if enabled { accent } else { line });
            c.text(
                r,
                tr(if ready { Msg::Install } else { Msg::Download }),
                5,
                if enabled { on } else { sub },
            );
            *note = tr(if m.audio_idle() {
                Msg::InstallHint
            } else {
                Msg::StopFirst
            })
            .into();
        }
        y += status_height;
        self.heading(y, heading, Msg::ProjectInfo);
        y += heading;
        let value_x = pad + if t::is_chinese() { 86. } else { 114. };
        for (label, value, action) in [
            (
                Msg::CurrentRelease,
                concat!("v", env!("CARGO_PKG_VERSION")),
                Some(ReleasePage),
            ),
            (Msg::Homepage, crate::update::REPO, Some(Project)),
            (Msg::License, "AGPL-3.0", None),
        ] {
            let mut end = right;
            if let Some(action) = action {
                hit(action, self.row(y, step));
                end -= 22.;
                c.text(rect(end + 2., y, 20., step), "\u{e8a7}", 10, accent);
            }
            c.text(rect(pad, y, value_x - pad - 4., step), tr(label), 9, fg);
            c.text(
                rect(value_x, y, end - value_x, step),
                value,
                4,
                if action.is_some() { accent } else { fg },
            );
            y += step;
        }
    }
}
