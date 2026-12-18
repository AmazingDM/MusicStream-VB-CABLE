use super::*;
use crate::Action;

pub(super) type Hit<'a> = dyn FnMut(Action, Rect) + 'a;
pub(super) const TAB_HEIGHT: f32 = 48.;
const HEADING: f32 = 34.;

impl Frame<'_> {
    pub(super) fn settings(&self, tab: SettingsTab, hit: &mut Hit<'_>, note: &mut String) {
        let c = self.c;
        let colors = self.colors;
        c.fill(rect(0., TAB_HEIGHT - 1., self.w, 1.), 0., colors.line);
        for (i, item) in SettingsTab::ALL.into_iter().enumerate() {
            let label = match item {
                SettingsTab::General => Msg::Settings,
                SettingsTab::Advanced => Msg::Advanced,
                SettingsTab::About => Msg::About,
            };
            let x = self.pad - 6. + i as f32 * 94.;
            let r = rect(x, 6., 86., 36.);
            hit(Tab(item), r);
            let selected = tab == item;
            c.text(
                r,
                tr(label),
                if selected { 5 } else { 3 },
                if selected { colors.accent } else { colors.sub },
            );
            if selected {
                c.fill(rect(x + 20., TAB_HEIGHT - 3., 46., 3.), 1.5, colors.accent);
            }
        }
        match tab {
            SettingsTab::General => self.general(hit),
            SettingsTab::Advanced => self.advanced(hit, note),
            SettingsTab::About => self.about(hit, note),
        }
    }

    pub(super) fn heading(&self, y: f32, height: f32, label: Msg) {
        if y > TAB_HEIGHT {
            self.c.fill(
                rect(self.pad, y, self.right - self.pad, 1.),
                0.,
                self.colors.line,
            );
        }
        self.c.text(
            rect(self.pad, y + 3., self.right - self.pad, height - 3.),
            tr(label),
            0,
            self.colors.sub,
        );
    }

    pub(super) fn row(&self, y: f32, height: f32) -> Rect {
        rect(
            self.pad - 4.,
            y + 2.,
            self.right - self.pad + 8.,
            height - 4.,
        )
    }

    fn choice(
        &self,
        hit: &mut Hit<'_>,
        y: f32,
        height: f32,
        action: Action,
        title: Msg,
        value: &str,
    ) {
        hit(action, self.row(y, height));
        let x = self.pad + 86.;
        self.c
            .text(rect(self.pad, y, 82., height), tr(title), 9, self.colors.fg);
        self.c.text(
            rect(x, y, self.right - x - 26., height),
            value,
            4,
            self.colors.fg,
        );
        self.c.text(
            rect(self.right - 20., y, 20., height),
            "\u{e70d}",
            10,
            self.colors.sub,
        );
    }

    pub(super) fn switch(
        &self,
        hit: &mut Hit<'_>,
        row: Rect,
        action: Action,
        title: Msg,
        state: Option<bool>,
    ) {
        let Palette {
            fg,
            sub,
            accent,
            on,
            panel,
            line,
            ..
        } = self.colors;
        let cy = (row.top + row.bottom) / 2.;
        if state.is_some() {
            hit(action, row);
        }
        self.c.text(
            rect(self.pad, cy - 14., self.right - self.pad - 48., 28.),
            tr(title),
            9,
            if state.is_some() { fg } else { sub },
        );
        let track = match state {
            Some(true) => accent,
            Some(false) => sub,
            None => line,
        };
        let enabled = state == Some(true);
        self.c
            .fill(rect(self.right - 38., cy - 11., 38., 22.), 11., track);
        self.c.fill(
            rect(
                self.right - if enabled { 19. } else { 35. },
                cy - 8.,
                16.,
                16.,
            ),
            8.,
            if enabled { on } else { panel },
        );
    }

    fn general(&self, hit: &mut Hit<'_>) {
        let m = &self.a.model;
        let step = ((self.message - TAB_HEIGHT - 2. * HEADING - 12.) / 7.).min(52.);
        let mut y = TAB_HEIGHT;
        self.heading(y, HEADING, Msg::AudioDevices);
        y += HEADING;
        for (i, title) in [Msg::Source, Msg::Output, Msg::Mic, Msg::Monitor]
            .into_iter()
            .enumerate()
        {
            self.choice(hit, y, step, Select(i), title, &m.name(i));
            y += step;
        }
        y += 8.;
        self.heading(y, HEADING, Msg::Preferences);
        y += HEADING;
        let theme = [Msg::System, Msg::Light, Msg::Dark][m.cfg.theme];
        self.choice(hit, y, step, Theme, Msg::Appearance, tr(theme));
        self.choice(
            hit,
            y + step,
            step,
            ChooseLanguage,
            Msg::Language,
            m.cfg.language.label(),
        );
        self.switch(
            hit,
            self.row(y + 2. * step, step),
            Tray,
            Msg::MinimizeToTray,
            Some(m.cfg.tray),
        );
    }

    fn advanced(&self, hit: &mut Hit<'_>, note: &mut String) {
        let m = &self.a.model;
        let step = ((self.message - TAB_HEIGHT - 2. * HEADING - 44.) / 5.).min(52.);
        self.heading(TAB_HEIGHT, HEADING, Msg::Ducking);
        let y = TAB_HEIGHT + HEADING;
        let duck = crate::model::DUCK_OPTIONS[m.cfg.duck_index()].1;
        self.choice(hit, y, step, Duck, Msg::WhenSpeaking, tr(duck));
        self.voice(hit, note, y + step, step);
        let y = y + 3. * step + 12.;
        self.heading(y, HEADING, Msg::AudioProcessing);
        let y = y + HEADING;
        self.switch(
            hit,
            self.row(y, step),
            Limit,
            Msg::Limiter,
            Some(m.cfg.limit),
        );
        self.switch(hit, self.row(y + step, step), Ts, Msg::TsTitle, m.ts.0);
        self.c.text(
            rect(self.pad, y + 2. * step - 4., self.right - self.pad, 28.),
            &m.ts.1,
            0,
            self.colors.sub,
        );
    }
}
