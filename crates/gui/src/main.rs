#![windows_subsystem = "windows"]
use ms_core::i18n::{tr, Language, Msg};
mod model;
mod rate_sync;
mod settings;
mod ts;
mod ui;
mod update;
use model::{Model, Notice};
use ms_core::mixer::{DEFAULT_THRESHOLD_DB, MAX_THRESHOLD_DB, MIN_THRESHOLD_DB};
use std::{cell::RefCell, mem::size_of};
use windows::{
    core::{w, Result, HSTRING, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{LibraryLoader::GetModuleHandleW, Registry::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};
const TRAY_MSG: u32 = WM_APP + 1;
#[derive(Clone, Copy, PartialEq, Debug)]
enum Parameter {
    Volume(usize),
    Threshold,
}
use Parameter::*;

impl Parameter {
    fn bounds(self) -> (i32, i32) {
        match self {
            Volume(_) => (0, 150),
            Threshold => (MIN_THRESHOLD_DB, MAX_THRESHOLD_DB),
        }
    }
    fn at(self, fraction: f32) -> i32 {
        let (lo, hi) = self.bounds();
        lo + ((hi - lo) as f32 * fraction.clamp(0., 1.)).round() as i32
    }
    fn fraction(self, value: i32) -> f32 {
        let (lo, hi) = self.bounds();
        (value - lo) as f32 / (hi - lo) as f32
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum SettingsTab {
    General,
    Advanced,
    About,
}
impl SettingsTab {
    const ALL: [Self; 3] = [Self::General, Self::Advanced, Self::About];
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Action {
    Select(usize),
    Mute(usize),
    Slider(Parameter),
    Number(Parameter),
    Settings,
    Voice,
    Tab(SettingsTab),
    Project,
    ReleasePage,
    AutoCheck,
    AutoDownload,
    Check,
    Download,
    Install,
    Notes,
    UpdateError,
    Start,
    TestMic,
    Duck,
    ChooseLanguage,
    ChooseRate,
    Theme,
    Tray,
    Limit,
    Ts,
    Error,
}
use Action::*;
struct App {
    model: Model,
    canvas: Option<ui::Canvas>,
    regions: Vec<(Action, ui::Rect)>,
    hover: Option<Action>,
    focus: Option<Action>,
    drag: Option<Parameter>,
    edit: Option<(Parameter, String)>,
    tab: Option<SettingsTab>,
    updater: update::Updater,
    dark: bool,
    scale: f32,
    icon: HICON,
    hidden: bool,
    taskbar: u32,
}
thread_local! {static STATE:RefCell<Option<App>>=const{RefCell::new(None)};}
fn system_dark() -> bool {
    unsafe {
        let mut val = 1u32;
        let mut len = 4;
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut val as *mut u32).cast()),
            Some(&mut len),
        );
        val == 0
    }
}
unsafe fn popup(hwnd: HWND, names: &[String], checked: Option<usize>, pt: POINT) -> Option<usize> {
    let menu = CreatePopupMenu().ok()?;
    for (i, s) in names.iter().enumerate() {
        let flags = if checked == Some(i) {
            MF_CHECKED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(menu, flags, i + 1, &HSTRING::from(s.replace('&', "&&")));
    }
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTALIGN,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    )
    .0;
    let _ = DestroyMenu(menu);
    (id > 0).then(|| id as usize - 1)
}
// Not every Windows installation has dialog resources for both UI languages.
// If the localized dialog could not be created, retain the translated body
// and let Windows choose button captions. A failed confirmation never means Yes.
unsafe fn show_dialog(
    hwnd: HWND,
    body: &str,
    title: &str,
    style: MESSAGEBOX_STYLE,
) -> MESSAGEBOX_RESULT {
    let body = HSTRING::from(body);
    let title = HSTRING::from(title);
    let result = MessageBoxExW(hwnd, &body, &title, style, ms_core::i18n::lang_id());
    if result.0 == 0 {
        MessageBoxW(hwnd, &body, &title, style)
    } else {
        result
    }
}
impl App {
    fn new(model: Model, icon: HICON, scale: f32, taskbar: u32) -> Self {
        Self {
            model,
            canvas: None,
            regions: Vec::new(),
            hover: None,
            focus: None,
            drag: None,
            edit: None,
            tab: None,
            updater: update::Updater::new(),
            dark: false,
            scale,
            icon,
            hidden: false,
            taskbar,
        }
    }

    fn hit(&self, x: f32, y: f32) -> Option<Action> {
        self.regions
            .iter()
            .find(|(_, r)| x >= r.left && x <= r.right && y >= r.top && y <= r.bottom)
            .map(|&(id, _)| id)
    }
    unsafe fn theme(&mut self, hwnd: HWND) {
        self.dark = match self.model.cfg.theme {
            1 => false,
            2 => true,
            _ => system_dark(),
        };
        let v = self.dark as i32;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&v as *const i32).cast(),
            4,
        );
    }
    unsafe fn update_caption(&self, hwnd: HWND) {
        let mut title = String::from(concat!("MusicStream v", env!("CARGO_PKG_VERSION")));
        if let Some(p) = &self.updater.package {
            let message = if self.updater.ready() {
                Msg::ReadyInstall
            } else {
                Msg::NewVersion
            };
            title.push_str(&format!("   ·   {}  {}", tr(message), p.version));
        }
        let _ = SetWindowTextW(hwnd, &HSTRING::from(title));
    }
    fn set_value(&mut self, param: Parameter, value: i32) {
        let (min, max) = param.bounds();
        let value = value.clamp(min, max);
        match param {
            Volume(i) if self.model.disabled(i) => return,
            Volume(i) => self.model.cfg.volume[i] = value as u16,
            Threshold => self.model.cfg.duck_threshold_db = value,
        }
        self.model.changed();
    }
    fn adjust(&mut self, param: Parameter, delta: i32) {
        let current = match param {
            Volume(i) => self.model.cfg.volume[i] as i32,
            Threshold => self.model.cfg.duck_threshold_db,
        };
        self.set_value(param, current + delta);
    }
    fn slide(&mut self, param: Parameter, x: f32) {
        if let Some((_, r)) = self.regions.iter().find(|(id, _)| *id == Slider(param)) {
            let fraction = (x - r.left - 7.) / (r.right - r.left - 14.);
            self.set_value(param, param.at(fraction));
        }
    }
    fn commit(&mut self) {
        if let Some((param, s)) = self.edit.take() {
            if let Ok(value) = s.parse::<i32>() {
                // The threshold editor displays a fixed minus sign.
                self.set_value(param, if param == Threshold { -value } else { value });
            }
        }
    }
    unsafe fn tray_icon(&self, hwnd: HWND, add: bool) -> bool {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY_MSG,
            hIcon: self.icon,
            ..Default::default()
        };
        for (d, v) in data.szTip.iter_mut().zip("MusicStream".encode_utf16()) {
            *d = v;
        }
        Shell_NotifyIconW(if add { NIM_ADD } else { NIM_DELETE }, &data).as_bool()
    }
    unsafe fn action(&mut self, hwnd: HWND, action: Action) {
        let mut pt = POINT::default();
        if let Some((_, r)) = self.regions.iter().find(|(id, _)| *id == action) {
            pt.x = (r.left * self.scale) as i32;
            pt.y = (r.bottom * self.scale) as i32;
            let _ = ClientToScreen(hwnd, &mut pt);
        }
        match action {
            Select(i) => {
                let (names, checked) = self.model.choices(i);
                if names.is_empty() {
                    self.model.error = Some(Notice::Message(if i == 0 {
                        Msg::PlayFirst
                    } else {
                        Msg::NoDevices
                    }));
                } else if let Some(j) = popup(hwnd, &names, checked, pt) {
                    self.model.choose(i, j);
                }
            }
            Mute(i) => {
                self.model.cfg.mute[i] ^= true;
                self.model.changed();
            }
            Number(i) | Slider(i) => self.edit = Some((i, String::new())),
            Voice => {
                self.model.cfg.voice_expanded ^= true;
                if !self.model.cfg.voice_expanded {
                    self.model.stop_test();
                }
                self.model.changed();
            }
            Settings | Tab(_) => {
                let next = match action {
                    Tab(tab) => Some(tab),
                    _ if self.tab.is_some() => None,
                    _ => Some(SettingsTab::General),
                };
                if self.tab == next {
                    return;
                }
                self.tab = next;
                self.model.stop_test();
                self.model.reset_ts_status();
                self.regions.clear();
                if self.drag.take().is_some() {
                    let _ = ReleaseCapture();
                }
                self.focus = self.focus.map(|_| next.map_or(Settings, Tab));
                self.hover = None;
            }
            Project | ReleasePage => {
                let mut url = format!("https://github.com/{}", update::REPO);
                if action == ReleasePage {
                    url.push_str(concat!("/releases/tag/v", env!("CARGO_PKG_VERSION")));
                }
                let result = ShellExecuteW(
                    hwnd,
                    w!("open"),
                    &HSTRING::from(&url),
                    None,
                    None,
                    SW_SHOWNORMAL,
                );
                if result.0 as isize <= 32 {
                    self.model.error = Some(Notice::External(ms_core::i18n::open_link_error(url)));
                }
            }
            AutoCheck => {
                self.model.cfg.auto_check ^= true;
                self.model.changed();
                if self.model.cfg.auto_check {
                    self.updater.check();
                }
            }
            AutoDownload => {
                self.model.cfg.auto_download ^= true;
                self.model.changed();
                if self.model.cfg.auto_download {
                    self.updater.download();
                }
            }
            Check => self.updater.check(),
            Download => self.updater.download(),
            Notes => {
                if let Some(p) = &self.updater.package {
                    show_dialog(hwnd, &p.notes, tr(Msg::Notes), MB_OK | MB_ICONINFORMATION);
                }
            }
            UpdateError => {
                if let Some(error) = &self.updater.error {
                    show_dialog(hwnd, error, tr(Msg::UpdateFailed), MB_OK | MB_ICONERROR);
                }
            }
            Install => {
                if !self.model.audio_idle() || !self.updater.ready() || self.updater.busy() {
                    return;
                }
                if let Err(e) = self.model.flush_settings() {
                    self.model.error = Some(Notice::SaveSettings(e));
                    return;
                }
                match self.updater.install() {
                    Ok(()) => {
                        PostQuitMessage(0);
                    }
                    Err(e) => {
                        self.updater.error = Some(e);
                        self.updater.status = Msg::UpdateFailed;
                    }
                }
            }
            TestMic => self.model.toggle_test(),
            Start => self.model.toggle(),
            Duck => {
                let choices = model::DUCK_OPTIONS.map(|(_, label)| tr(label).to_owned());
                if let Some(i) = popup(hwnd, &choices, Some(self.model.cfg.duck_index()), pt) {
                    self.model.cfg.duck_to = model::DUCK_OPTIONS[i].0;
                    self.model.changed();
                }
            }
            ChooseRate => {
                if self.model.audio_idle() {
                    use ms_core::mixer::MixRate;
                    let rates = [MixRate::Standard, MixRate::High];
                    let choices = [
                        format!("{}{}", rates[0].label(), tr(Msg::DefaultSuffix)),
                        rates[1].label().into(),
                    ];
                    let selected = rates.iter().position(|r| *r == self.model.cfg.mix_rate);
                    if let Some(i) = popup(hwnd, &choices, selected, pt) {
                        let rate = rates[i];
                        if rate == MixRate::High
                            && !rate_sync::confirm_96k(hwnd, &self.model.cfg.output)
                        {
                            return;
                        }
                        self.model.cfg.mix_rate = rate;
                        self.model.changed();
                        self.model.request_scan();
                    }
                } else if let Some(formats) = self.model.formats() {
                    let mut body = formats
                        .rows()
                        .into_iter()
                        .map(|(name, value)| format!("{name}    {value}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                    body.push_str("\n\n");
                    body.push_str(tr(Msg::SharedHint));
                    show_dialog(hwnd, &body, tr(Msg::Formats), MB_OK | MB_ICONINFORMATION);
                }
            }
            ChooseLanguage => {
                let languages = Language::ALL;
                let choices = languages.map(|lang| lang.label().to_owned());
                let selected = languages
                    .iter()
                    .position(|lang| *lang == self.model.cfg.language);
                if let Some(i) = popup(hwnd, &choices, selected, pt) {
                    self.model.cfg.language = languages[i];
                    self.model.cfg.language.activate();
                    self.update_caption(hwnd);
                    self.canvas = None;
                    self.model.changed();
                    self.model.reset_ts_status();
                }
            }
            Theme => {
                if let Some(i) = popup(
                    hwnd,
                    &[
                        tr(Msg::System).into(),
                        tr(Msg::Light).into(),
                        tr(Msg::Dark).into(),
                    ],
                    Some(self.model.cfg.theme),
                    pt,
                ) {
                    self.model.cfg.theme = i;
                    self.model.changed();
                    self.theme(hwnd);
                }
            }
            Tray => {
                self.model.cfg.tray ^= true;
                self.model.changed();
            }
            Limit => {
                self.model.cfg.limit ^= true;
                self.model.changed();
            }
            Ts => {
                let Some(restore) = self.model.ts.0 else {
                    return;
                };
                let question = if restore {
                    tr(Msg::TsRestore)
                } else {
                    tr(Msg::TsEnable)
                };
                if show_dialog(
                    hwnd,
                    question,
                    tr(Msg::TsTitle),
                    MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
                ) == IDYES
                {
                    self.model.change_ts(restore);
                }
            }
            Error => {
                show_dialog(
                    hwnd,
                    &self.model.display_error(),
                    "MusicStream",
                    MB_OK | MB_ICONINFORMATION,
                );
                self.model.dismiss_error();
            }
        }
    }
    fn move_focus(&mut self, reverse: bool) {
        let n = self.regions.len();
        let current = self
            .regions
            .iter()
            .position(|(id, _)| Some(*id) == self.focus);
        for offset in 1..=n {
            let index = if reverse {
                (current.unwrap_or(0) + n - offset) % n
            } else {
                (current.map_or(0, |i| i + 1) + offset - 1) % n
            };
            let id = self.regions[index].0;
            // The tab strip is one stop. The mixer update badge is a standalone button.
            if matches!((self.tab, id), (Some(selected), Tab(item)) if selected != item) {
                continue;
            }
            self.focus = Some(id);
            return;
        }
    }

    unsafe fn key(&mut self, hwnd: HWND, k: u16) {
        if let Some((_, s)) = &mut self.edit {
            match k {
                8 => {
                    s.pop();
                }
                13 => self.commit(),
                27 => self.edit = None,
                48..=57 | 96..=105 if s.len() < 3 => {
                    s.push((b'0' + (if k >= 96 { k - 96 } else { k - 48 }) as u8) as char)
                }
                9 => self.commit(),
                _ => {}
            }
            if k != 9 {
                return;
            }
        }
        match k {
            9 => self.move_focus(GetKeyState(VK_SHIFT.0 as i32) < 0),
            27 if self.tab.is_some() => self.action(hwnd, Settings),
            13 | 32 => {
                if let Some(id) = self
                    .focus
                    .filter(|id| self.regions.iter().any(|(key, _)| key == id))
                {
                    self.action(hwnd, id);
                } else if self.focus.is_none() && self.tab != Some(SettingsTab::About) {
                    self.action(hwnd, Start);
                }
            }
            37 | 39 if self.tab.is_some() && matches!(self.focus, Some(Tab(_))) => {
                let tabs = SettingsTab::ALL;
                if let Some(i) = tabs.iter().position(|&t| self.focus == Some(Tab(t))) {
                    let step = if k == 37 { tabs.len() - 1 } else { 1 };
                    self.action(hwnd, Tab(tabs[(i + step) % tabs.len()]));
                }
            }
            37..=40 => {
                if let Some(Slider(i) | Number(i)) = self.focus {
                    self.adjust(i, if k == 37 || k == 40 { -1 } else { 1 });
                }
            }
            _ => {}
        }
    }
    unsafe fn message(&mut self, hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        let mut point = POINT {
            x: lp.0 as i16 as i32,
            y: (lp.0 >> 16) as i16 as i32,
        };
        if msg == WM_MOUSEWHEEL {
            let _ = ScreenToClient(hwnd, &mut point);
        }
        let x = point.x as f32 / self.scale;
        let y = point.y as f32 / self.scale;
        let action = self.hit(x, y);
        match msg {
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_PAINT | WM_PRINTCLIENT | WM_PRINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = if msg == WM_PAINT {
                    BeginPaint(hwnd, &mut ps)
                } else {
                    HDC(wp.0 as _)
                };
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                if ui::paint(self, dc, rc).is_err() {
                    self.canvas = None;
                }
                if msg == WM_PAINT {
                    let _ = EndPaint(hwnd, &ps);
                }
                return Some(LRESULT(0));
            }
            WM_TIMER => {
                let visible = !self.hidden && !IsIconic(hwnd).as_bool();
                let changed = self
                    .updater
                    .tick(&self.model.cfg, self.model.settings_read_only);
                if changed {
                    self.update_caption(hwnd);
                }
                let audio_changed = self
                    .model
                    .tick(visible && self.tab == Some(SettingsTab::Advanced));
                if !visible || !(audio_changed || changed) {
                    return Some(LRESULT(0));
                }
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                self.commit();
                self.focus = None;
                if let Some(Slider(i)) = action {
                    if msg == WM_LBUTTONDBLCLK {
                        self.set_value(
                            i,
                            match i {
                                Volume(_) => 100,
                                Threshold => DEFAULT_THRESHOLD_DB,
                            },
                        );
                    } else {
                        self.drag = Some(i);
                        SetCapture(hwnd);
                        self.slide(i, x);
                    }
                } else if let Some(a) = action.filter(|_| msg == WM_LBUTTONDOWN) {
                    self.action(hwnd, a);
                }
            }
            WM_MOUSEMOVE => {
                if let Some(i) = self.drag {
                    self.slide(i, x);
                } else if self.hover == action {
                    return Some(LRESULT(0));
                }
                self.hover = action;
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    ..Default::default()
                };
                let _ = TrackMouseEvent(&mut track);
            }
            0x02A3 => self.hover = None,
            WM_LBUTTONUP | WM_CAPTURECHANGED => {
                if self.drag.take().is_some() && msg == WM_LBUTTONUP {
                    let _ = ReleaseCapture();
                }
            }
            WM_MOUSEWHEEL => {
                if let Some(Slider(i) | Number(i)) = action {
                    self.adjust(i, ((wp.0 >> 16) as i16 as i32).signum());
                }
            }
            WM_KEYDOWN => {
                // Holding Enter after editing a number must not toggle streaming.
                if lp.0 & (1 << 30) == 0 || !matches!(wp.0, 13 | 32) {
                    self.key(hwnd, wp.0 as u16);
                }
            }
            WM_KILLFOCUS => self.commit(),
            WM_SETTINGCHANGE => {
                if self.model.cfg.language == Language::System && Language::System.activate() {
                    self.update_caption(hwnd);
                    self.canvas = None;
                    if self.tab == Some(SettingsTab::Advanced) {
                        self.model.reset_ts_status();
                    }
                }
                self.theme(hwnd);
            }
            WM_DEVICECHANGE => self.model.request_scan(),
            WM_SIZE => {
                if wp.0 == SIZE_MINIMIZED as usize {
                    self.model.reset_ts_status();
                    self.model.stop_test();
                }
                if wp.0 == SIZE_MINIMIZED as usize
                    && self.model.cfg.tray
                    && !self.hidden
                    && self.tray_icon(hwnd, true)
                {
                    self.hidden = true;
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(lp.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: (426. * self.scale) as i32,
                    y: (506. * self.scale) as i32,
                };
                return Some(LRESULT(0));
            }
            WM_DPICHANGED => {
                self.scale = (wp.0 & 65535) as f32 / 96.;
                let r = &*(lp.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            TRAY_MSG => {
                let option = match lp.0 as u32 {
                    WM_LBUTTONUP => Some(0),
                    WM_RBUTTONUP => {
                        let _ = GetCursorPos(&mut point);
                        let _ = SetForegroundWindow(hwnd);
                        popup(
                            hwnd,
                            &[
                                tr(Msg::OpenApp).into(),
                                if self.model.wanted {
                                    tr(Msg::StreamStop)
                                } else {
                                    tr(Msg::StreamStart)
                                }
                                .into(),
                                tr(Msg::Exit).into(),
                            ],
                            None,
                            point,
                        )
                    }
                    _ => None,
                };
                match option {
                    Some(0) => {
                        self.hidden = false;
                        self.tray_icon(hwnd, false);
                        let _ = ShowWindow(hwnd, SW_RESTORE);
                        let _ = SetForegroundWindow(hwnd);
                    }
                    Some(1) => self.model.toggle(),
                    Some(2) => {
                        let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                    }
                    _ => {}
                }
            }
            x if x == self.taskbar && self.hidden => {
                if !self.tray_icon(hwnd, true) {
                    self.hidden = false;
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
            }
            WM_DESTROY => {
                self.tray_icon(hwnd, false);
                return Some(LRESULT(0));
            }
            _ => return None,
        }
        let _ = InvalidateRect(hwnd, None, false);
        Some(LRESULT(0))
    }
}
unsafe extern "system" fn wnd(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Even a close dispatched by a nested menu loop must shut down the audio worker.
    if msg == WM_DESTROY {
        PostQuitMessage(0);
    }
    // Menus and dialogs pump nested messages. Never alias the mutable application state.
    let handled = STATE.with(|s| {
        s.try_borrow_mut()
            .ok()?
            .as_mut()?
            .message(hwnd, msg, wp, lp)
    });
    handled.unwrap_or_else(|| DefWindowProcW(hwnd, msg, wp, lp))
}
unsafe fn run() -> Result<()> {
    Language::System.activate();
    update::cleanup();
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let instance = HINSTANCE(GetModuleHandleW(None)?.0);
    let name = w!("MusicStream.Window");
    let icon =
        LoadIconW(instance, PCWSTR(101 as _)).or_else(|_| LoadIconW(None, IDI_APPLICATION))?;
    let wc = WNDCLASSW {
        style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd),
        hInstance: instance,
        hCursor: LoadCursorW(None, IDC_ARROW)?,
        hIcon: icon,
        lpszClassName: name,
        ..Default::default()
    };
    if RegisterClassW(&wc) == 0 {
        return Err(windows::core::Error::from_win32());
    }
    let scale = GetDpiForSystem() as f32 / 96.;
    let hwnd = CreateWindowExW(
        WINDOW_EX_STYLE::default(),
        name,
        &HSTRING::from(concat!("MusicStream v", env!("CARGO_PKG_VERSION"))),
        WS_OVERLAPPEDWINDOW,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        (560. * scale) as i32,
        (604. * scale) as i32,
        None,
        None,
        instance,
        None,
    )?;
    let mut app = App::new(
        Model::new(),
        icon,
        GetDpiForWindow(hwnd) as f32 / 96.,
        RegisterWindowMessageW(w!("TaskbarCreated")),
    );
    app.theme(hwnd);
    STATE.with(|s| *s.borrow_mut() = Some(app));
    SetTimer(hwnd, 1, 40, None);
    let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    STATE.with(|s| s.borrow_mut().take());
    Ok(())
}
fn main() {
    unsafe {
        if let Err(e) = run() {
            show_dialog(
                HWND::default(),
                &ms_core::i18n::windows_error(&e),
                "MusicStream",
                MB_ICONERROR,
            );
        }
    }
}

#[cfg(test)]
mod parameter_tests {
    use super::*;
    #[test]
    fn slider_round_trip() {
        for p in [Volume(0), Threshold] {
            let (lo, hi) = p.bounds();
            assert_eq!(p.at(-1.), lo);
            assert_eq!(p.at(2.), hi);
            for v in lo..=hi {
                assert_eq!(p.at(p.fraction(v)), v);
            }
        }
    }
}
