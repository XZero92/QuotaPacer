use super::view::{Frame, Slider};
use crate::native_overlay::layout::{CursorKind, KeyEvent, LogicalRect, WindowInputEvent};
use crate::native_overlay::painter::FocusRing;
use crate::provider::CliInfo;
use crate::settings::{EditableProviderSettings, EditableSettings, Language};
use crate::statusline::StatusLineProfileView;
use crate::usage::ProviderId;
use crate::{ProviderDiscoveryInfo, SettingsSession};
use std::collections::HashMap;
use std::path::PathBuf;

pub const PRESETS: [[u8; 7]; 4] = [
    [5; 7],
    [8, 8, 8, 8, 8, 5, 5],
    [8, 8, 8, 8, 8, 0, 0],
    [4, 4, 4, 4, 4, 10, 10],
];
pub const LANGUAGES: [Language; 2] = [Language::Ko, Language::En];
pub const LANGUAGE_LABELS: [&str; 2] = ["한국어", "English"];

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Target {
    Close,
    Save,
    Language,
    Option(usize),
    Launch,
    ExpandPlan,
    Preset(usize),
    Weight(usize),
    Opacity,
    Scroll,
    KeepEditing,
    Discard,
    SaveAndClose,
    Enabled(ProviderId),
    Detected(ProviderId),
    Choose(ProviderId),
    Reset(ProviderId),
    Consent,
    Scope(ProviderId, String),
    Notifications(ProviderId),
    DeleteHistory,
    ConfirmClearHistory,
    CancelClearHistory,
    StatusLine(String, StatusLineAction),
    ConfirmStatusLine,
    CancelStatusLine,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum StatusLineAction {
    Connect,
    Reconnect,
    Disconnect,
}

#[derive(Clone, Copy)]
pub enum Section {
    Claude,
    Plan,
    Services,
}

impl Section {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "weekly-plan" => Some(Self::Plan),
            "claude" => Some(Self::Claude),
            "services" => Some(Self::Services),
            _ => None,
        }
    }
}

pub enum Effect {
    Close(Option<u64>),
    Save {
        session: u64,
        settings: EditableSettings,
        launch: bool,
        close: bool,
    },
    Language(u64, u64, Language),
    Opacity(u64, u64, u8),
    Choose(ProviderId, String),
    Notifications(ProviderId),
    StatusLine(String, StatusLineAction),
    ClearHistory,
}

#[derive(Default)]
pub struct Input {
    pub redraw: bool,
    pub drag_title: bool,
    pub capture: bool,
    pub cursor: Option<CursorKind>,
    pub effect: Option<Effect>,
}

pub struct Model {
    pub draft: EditableSettings,
    saved: Option<SettingsSession>,
    pub discovery: Vec<ProviderDiscoveryInfo>,
    pub overlay_visible: bool,
    pub weekly_resets: Vec<(ProviderId, i64)>,
    pub launch: bool,
    pub saving: bool,
    pub inspecting: Option<ProviderId>,
    pub requesting_permission: bool,
    pub permission: Option<bool>,
    pub clearing_history: bool,
    pub inspected_versions: HashMap<ProviderId, String>,
    pub profiles: Vec<StatusLineProfileView>,
    pub profile_feedback: String,
    pub pending_profile: Option<(String, StatusLineAction)>,
    pub profile_running: Option<String>,
    pub message: String,
    pub weight_message: String,
    pub list: Option<usize>,
    pub confirm_close: bool,
    pub confirm_clear_history: bool,
    pub focus: Option<Target>,
    pub focus_ring: FocusRing,
    pub hover: Option<Target>,
    pub tooltip: Option<(LogicalRect, String)>,
    pub active: Option<Target>,
    pub opacity_tooltip_until: Option<std::time::Instant>,
    pub scroll: f32,
    pub section: Option<Section>,
    pub plan_opened: bool,
    close_after_busy: bool,
    restore_focus: Option<Target>,
    language_revision: u64,
    opacity_revision: u64,
}

impl Model {
    pub fn new(draft: EditableSettings, section: Option<Section>) -> Self {
        Self {
            draft,
            saved: None,
            discovery: Vec::new(),
            overlay_visible: true,
            weekly_resets: Vec::new(),
            launch: false,
            saving: false,
            inspecting: None,
            requesting_permission: false,
            permission: None,
            clearing_history: false,
            inspected_versions: HashMap::new(),
            profiles: Vec::new(),
            profile_feedback: String::new(),
            pending_profile: None,
            profile_running: None,
            message: String::new(),
            weight_message: String::new(),
            list: None,
            confirm_close: false,
            confirm_clear_history: false,
            focus: None,
            focus_ring: FocusRing::default(),
            hover: None,
            tooltip: None,
            active: None,
            opacity_tooltip_until: None,
            scroll: 0.0,
            section,
            plan_opened: false,
            close_after_busy: false,
            restore_focus: None,
            language_revision: 0,
            opacity_revision: 0,
        }
    }

    pub fn text<'a>(&self, ko: &'a str, en: &'a str) -> &'a str {
        match self.draft.language {
            Language::Ko => ko,
            Language::En => en,
        }
    }

    pub fn ready(&self) -> bool {
        self.saved.is_some() && !self.busy()
    }

    /// The focused control whose focus ring is painted: like the WebView's
    /// `:focus-visible`, only after keyboard input and while the window is active.
    pub fn ring_target(&self) -> Option<&Target> {
        self.focus.as_ref().filter(|_| self.focus_ring.visible())
    }

    /// Records the window gaining or losing OS focus. Returns whether the painted ring changed.
    pub fn window_focus_changed(&mut self, focused: bool) -> bool {
        self.focus_ring.window_focus_changed(focused) && self.focus.is_some()
    }

    fn busy(&self) -> bool {
        self.saving || self.inspecting.is_some() || self.requesting_permission
    }

    pub fn modal(&self) -> bool {
        self.confirm_close || self.confirm_clear_history || self.pending_profile.is_some()
    }

    pub fn saved_provider(&self, provider: ProviderId) -> Option<&EditableProviderSettings> {
        self.saved
            .as_ref()?
            .settings
            .providers
            .iter()
            .find(|entry| entry.provider == provider)
    }

    fn provider_mut(&mut self, provider: ProviderId) -> Option<&mut EditableProviderSettings> {
        self.draft
            .providers
            .iter_mut()
            .find(|entry| entry.provider == provider)
    }

    pub fn finish_inspection(
        &mut self,
        provider: ProviderId,
        result: Option<Result<(PathBuf, CliInfo), String>>,
    ) -> Option<Effect> {
        self.inspecting = None;
        match result {
            Some(Ok((path, cli))) => {
                if let Some(entry) = self.provider_mut(provider) {
                    entry.enabled = true;
                    entry.executable_path = Some(path.to_string_lossy().into_owned());
                    self.inspected_versions.insert(provider, cli.version);
                }
                self.message.clear();
            }
            Some(Err(error)) => self.message = error,
            None => {}
        }
        self.after_busy()
    }

    pub fn finish_permission(
        &mut self,
        provider: ProviderId,
        result: Result<bool, String>,
    ) -> Option<Effect> {
        self.requesting_permission = false;
        self.permission = Some(result.as_ref().is_ok_and(|granted| *granted));
        if let Ok(granted) = result {
            if let Some(entry) = self.provider_mut(provider) {
                entry.notifications_enabled = granted;
            }
        }
        self.message = match result {
            Ok(true) => String::new(),
            Ok(false) => self.text("알림 권한이 거부되었습니다. 인라인 경고는 계속 표시됩니다.",
                "Notification permission was denied. Inline warnings will remain visible.").into(),
            Err(_) => self.text("알림 권한을 확인할 수 없습니다. 인라인 경고는 계속 표시됩니다.",
                "Notification permission could not be checked. Inline warnings will remain visible.").into(),
        };
        self.after_busy()
    }

    fn after_busy(&mut self) -> Option<Effect> {
        if std::mem::take(&mut self.close_after_busy) {
            self.request_close()
        } else {
            None
        }
    }

    pub fn needs_setup(&self) -> bool {
        ProviderId::REGISTERED.iter().all(|&id| {
            self.saved_provider(id)
                .is_some_and(|p| !p.enabled && p.executable_path.is_none())
                && self
                    .discovery
                    .iter()
                    .any(|p| p.provider == id && p.initial_scan_completed && !p.detected)
        })
    }

    pub fn dirty(&self) -> bool {
        self.saved.as_ref().is_some_and(|saved| {
            self.draft != saved.settings || self.launch != saved.launch_at_login
        })
    }

    pub fn session(&self) -> Option<u64> {
        self.saved.as_ref().map(|saved| saved.session_id)
    }

    pub fn set_session(&mut self, session: SettingsSession) {
        self.draft = session.settings.clone();
        let recovered = self.draft.pace_settings.validate().is_err();
        if recovered {
            self.draft.pace_settings.weekday_weights = PRESETS[0];
        }
        self.weight_message = if recovered {
            self.text(
                "잘못된 요일별 강도 초안을 균등 배분으로 복구했습니다.",
                "Invalid daily intensity values were restored to an even distribution.",
            )
        } else {
            self.text(
                "막대를 움직여 주간 사용 패턴을 만들어보세요.",
                "Move the bars to shape your weekly usage pattern.",
            )
        }
        .into();
        self.opacity_tooltip_until = None;
        self.launch = session.launch_at_login;
        self.discovery = session.provider_discovery.clone();
        self.overlay_visible = session.overlay_visible;
        self.weekly_resets = session.weekly_resets.clone();
        self.inspected_versions.clear();
        self.saved = Some(session);
        self.language_revision = 0;
        self.opacity_revision = 0;
    }

    pub fn save_finished(
        &mut self,
        result: Result<SettingsSession, String>,
        close: bool,
    ) -> Option<Effect> {
        self.saving = false;
        let deferred = std::mem::take(&mut self.close_after_busy);
        match result {
            Ok(session) => {
                self.set_session(session);
                self.message = self.text("설정을 저장했습니다.", "Settings saved.").into();
                if close || deferred {
                    return Some(Effect::Close(self.session()));
                }
                None
            }
            Err(error) => {
                self.message = error;
                if deferred && !self.confirm_close {
                    self.request_close()
                } else {
                    None
                }
            }
        }
    }

    pub fn request_close(&mut self) -> Option<Effect> {
        self.list = None;
        if self.busy() {
            self.close_after_busy = true;
            return None;
        }
        if self.pending_profile.is_some() || self.confirm_clear_history {
            self.dismiss_modal();
        }
        if self.dirty() {
            if !self.confirm_close {
                self.restore_focus = self.focus.replace(Target::KeepEditing);
                self.confirm_close = true;
            }
            return None;
        }
        Some(Effect::Close(self.session()))
    }

    fn dismiss_modal(&mut self) {
        self.confirm_close = false;
        self.confirm_clear_history = false;
        self.pending_profile = None;
        self.focus = self.restore_focus.take();
    }

    fn set_weight(&mut self, index: usize, weight: u8) {
        let mut weights = self.draft.pace_settings.weekday_weights;
        weights[index] = weight;
        self.weight_message = if weights == [0; 7] {
            self.text(
                "최소 한 요일의 사용 강도는 1 이상이어야 합니다.",
                "At least one day must have an intensity of 1 or higher.",
            )
            .into()
        } else {
            self.draft.pace_settings.weekday_weights = weights;
            let day = super::view::day_names(self.draft.language)[index];
            let label = super::view::weight_label(self.draft.language, weight);
            match self.draft.language {
                Language::Ko => format!("{day} 강도를 {weight}단계 · {label}으로 변경했습니다."),
                Language::En => format!("{day} intensity changed to level {weight} · {label}."),
            }
        };
        self.message.clear();
    }

    pub fn value(&mut self, target: &Target, value: f64, frame: &Frame) -> Option<Effect> {
        if !value.is_finite() || !frame.available(target, self.modal(), self.list.is_some()) {
            return None;
        }
        match target {
            Target::Weight(index) => {
                self.set_weight(*index, value.round().clamp(0.0, 10.0) as u8);
                self.reveal_weight_help(target, frame);
            }
            Target::Opacity => {
                let opacity = value.round().clamp(40.0, 100.0) as u8;
                self.opacity_tooltip_until =
                    Some(std::time::Instant::now() + std::time::Duration::from_millis(900));
                if opacity != self.draft.overlay_opacity {
                    self.draft.overlay_opacity = opacity;
                    self.message.clear();
                    self.opacity_revision += 1;
                    return self
                        .session()
                        .map(|id| Effect::Opacity(id, self.opacity_revision, opacity));
                }
            }
            Target::Scroll => self.scroll_by(value as f32 - self.scroll, frame),
            _ => {}
        }
        None
    }

    fn activate(&mut self, target: &Target) -> Option<Effect> {
        match target {
            Target::Close => return self.request_close(),
            Target::Language => {
                self.list = if self.list.is_some() {
                    None
                } else {
                    Some(usize::from(self.draft.language == Language::En))
                };
            }
            Target::Option(index) => {
                self.list = None;
                self.focus = Some(Target::Language);
                let language = LANGUAGES[*index];
                if language != self.draft.language {
                    self.draft.language = language;
                    self.message.clear();
                    self.weight_message = self
                        .text(
                            "막대를 움직여 주간 사용 패턴을 만들어보세요.",
                            "Move the bars to shape your weekly usage pattern.",
                        )
                        .into();
                    self.language_revision += 1;
                    return self
                        .session()
                        .map(|id| Effect::Language(id, self.language_revision, language));
                }
            }
            Target::Launch => {
                self.launch = !self.launch;
                self.message.clear();
            }
            Target::ExpandPlan => {
                self.plan_opened = true;
                self.focus = Some(Target::Preset(0));
                self.section = Some(Section::Plan);
            }
            Target::Preset(index) => {
                self.draft.pace_settings.weekday_weights = PRESETS[*index];
                let name = super::view::preset_labels(self.draft.language)[*index];
                self.weight_message = match self.draft.language {
                    Language::Ko => format!("{name} 강도 패턴을 적용했습니다."),
                    Language::En => format!("{name} intensity pattern applied."),
                };
                self.message.clear();
            }
            Target::Enabled(provider) | Target::Detected(provider) => {
                if let Some(entry) = self.provider_mut(*provider) {
                    entry.enabled = matches!(target, Target::Detected(_)) || !entry.enabled;
                }
                if matches!(target, Target::Detected(_)) {
                    self.focus = Some(Target::Enabled(*provider));
                }
                self.message.clear();
            }
            Target::Choose(provider) => {
                self.inspecting = Some(*provider);
                self.message.clear();
                let name = crate::native_overlay::state::provider_display_name(*provider);
                let title = self
                    .text(
                        &format!("{name} CLI 실행 파일 선택"),
                        &format!("Choose the {name} CLI executable"),
                    )
                    .to_owned();
                return Some(Effect::Choose(*provider, title));
            }
            Target::Reset(provider) => {
                if let Some(entry) = self.provider_mut(*provider) {
                    entry.executable_path = None;
                }
                self.inspected_versions.remove(provider);
                self.focus = Some(Target::Choose(*provider));
                self.message.clear();
            }
            Target::Consent => {
                if let Some(entry) = self.provider_mut(ProviderId::ClaudeCode) {
                    entry.oauth_consent = !entry.oauth_consent;
                }
                self.message.clear();
            }
            Target::Scope(provider, scope) => {
                if let Some(entry) = self.provider_mut(*provider) {
                    if let Some(index) = entry
                        .hidden_scopes
                        .iter()
                        .position(|hidden| hidden == scope)
                    {
                        entry.hidden_scopes.remove(index);
                    } else {
                        entry.hidden_scopes.push(scope.clone());
                    }
                    entry.hidden_scopes =
                        crate::settings::normalize_hidden_scopes(&entry.hidden_scopes);
                }
                self.message.clear();
            }
            Target::Notifications(provider) => {
                if let Some(entry) = self.provider_mut(*provider) {
                    if !entry.notifications_enabled {
                        self.requesting_permission = true;
                        return Some(Effect::Notifications(*provider));
                    }
                    entry.notifications_enabled = false;
                    self.message.clear();
                }
            }
            Target::DeleteHistory => {
                if !self.clearing_history && !self.saving {
                    self.confirm_clear_history = true;
                    self.restore_focus = self.focus.replace(Target::CancelClearHistory);
                }
            }
            Target::ConfirmClearHistory => {
                self.dismiss_modal();
                self.clearing_history = true;
                self.message.clear();
                return Some(Effect::ClearHistory);
            }
            Target::StatusLine(path, action) => {
                self.pending_profile = Some((path.clone(), *action));
                self.restore_focus = self.focus.replace(Target::CancelStatusLine);
            }
            Target::ConfirmStatusLine => {
                let pending = self.pending_profile.take();
                self.dismiss_modal();
                if let Some((path, action)) = pending {
                    self.profile_running = Some(path.clone());
                    self.profile_feedback.clear();
                    return Some(Effect::StatusLine(path, action));
                }
            }
            Target::KeepEditing | Target::CancelStatusLine | Target::CancelClearHistory => {
                self.dismiss_modal()
            }
            Target::Discard => return Some(Effect::Close(self.session())),
            Target::Save | Target::SaveAndClose => {
                if let Some(session) = self.session().filter(|_| self.ready() && self.dirty()) {
                    self.saving = true;
                    self.message.clear();
                    return Some(Effect::Save {
                        session,
                        settings: self.draft.clone(),
                        launch: self.launch,
                        close: *target == Target::SaveAndClose,
                    });
                }
            }
            _ => {}
        }
        None
    }

    pub fn apply_action(
        &mut self,
        target: Target,
        action: accesskit::Action,
        value: Option<f64>,
        frame: &Frame,
    ) -> Option<Effect> {
        use accesskit::Action;
        if !frame.available(&target, self.modal(), self.list.is_some()) {
            return None;
        }
        match action {
            Action::Focus | Action::ScrollIntoView => {
                self.reveal(&target, frame);
                if action == Action::Focus {
                    self.focus = Some(target);
                    // Assistive-technology focus is shown like keyboard focus.
                    self.focus_ring.keyboard_input();
                }
            }
            Action::Click => {
                self.reveal(&target, frame);
                return self.activate(&target);
            }
            Action::Expand if self.list.is_none() => {
                self.reveal(&target, frame);
                return self.activate(&target);
            }
            Action::Collapse => self.list = None,
            Action::SetValue => return self.value(&target, value.unwrap_or(f64::NAN), frame),
            Action::Increment | Action::Decrement => {
                if let Some((_, slider)) = frame.slider(&target) {
                    let direction = if action == Action::Increment {
                        1.0
                    } else {
                        -1.0
                    };
                    return self.value(&target, slider.value + slider.step * direction, frame);
                }
            }
            Action::ScrollUp | Action::ScrollDown => self.scroll_by(
                if action == Action::ScrollUp {
                    -48.0
                } else {
                    48.0
                },
                frame,
            ),
            _ => {}
        }
        None
    }

    fn scroll_by(&mut self, offset: f32, frame: &Frame) {
        self.scroll = (self.scroll + offset).clamp(0.0, frame.max_scroll);
        self.list = None;
        self.tooltip = None;
    }

    fn reveal(&mut self, target: &Target, frame: &Frame) {
        if let Some(rect) = frame.body_rect(target) {
            let padding = 6.0;
            let top = frame.viewport.y + padding;
            let bottom = frame.viewport.bottom() - padding;
            let offset = if rect.y < top {
                rect.y - top
            } else if rect.bottom() > bottom {
                rect.bottom() - bottom
            } else {
                return;
            };
            self.scroll_by(offset, frame);
        }
    }

    /// Scrolls just far enough to show the weekly-plan status line below the
    /// sliders (for example the "at least one day" rejection), while keeping
    /// the top of the slider being changed inside the viewport.
    fn reveal_weight_help(&mut self, slider: &Target, frame: &Frame) {
        let Some(help) = frame.weight_help_rect() else {
            return;
        };
        let padding = 6.0;
        let top = frame.viewport.y + padding;
        let bottom = frame.viewport.bottom() - padding;
        if help.bottom() <= bottom {
            return;
        }
        let mut offset = help.bottom() - bottom;
        if let Some(rect) = frame.body_rect(slider) {
            offset = offset.min((rect.y - top).max(0.0));
        }
        if offset > 0.0 {
            self.scroll_by(offset, frame);
        }
    }

    fn tab(&mut self, backwards: bool, frame: &Frame) {
        let order = frame.tab_order(self.modal());
        self.list = None;
        let next = self.focus.as_ref().and_then(|focus| {
            order
                .iter()
                .position(|target| target == focus)
                .map(|index| {
                    if backwards {
                        (index + order.len() - 1) % order.len()
                    } else {
                        (index + 1) % order.len()
                    }
                })
        });
        if let Some(target) = order.get(next.unwrap_or_else(|| {
            if backwards {
                order.len().saturating_sub(1)
            } else {
                0
            }
        })) {
            self.reveal(target, frame);
            self.focus = Some(target.clone());
        }
    }

    fn key(&mut self, key: KeyEvent, frame: &Frame) -> Option<Effect> {
        if let KeyEvent::Tab { shift } = key {
            self.tab(shift, frame);
            return None;
        }
        if key == KeyEvent::Save {
            if !self.modal() && self.list.is_none() {
                return self.activate(&Target::Save);
            }
            return None;
        }
        if key == KeyEvent::Escape {
            if self.list.take().is_some() {
                return None;
            }
            if self.modal() {
                if !self.saving {
                    self.dismiss_modal();
                }
                return None;
            }
            return self.request_close();
        }
        if let Some(index) = self.list.as_mut() {
            match key {
                KeyEvent::Up | KeyEvent::Home => *index = 0,
                KeyEvent::Down | KeyEvent::End => *index = 1,
                KeyEvent::Enter | KeyEvent::Space => {
                    let selected = *index;
                    return self.activate(&Target::Option(selected));
                }
                _ => {}
            }
            return None;
        }
        if let Some(target) = self
            .focus
            .clone()
            .filter(|t| frame.available(t, self.modal(), false))
        {
            if let Some((_, slider)) = frame.slider(&target) {
                let next = match key {
                    KeyEvent::Up | KeyEvent::Right => Some(slider.value + slider.step),
                    KeyEvent::Down | KeyEvent::Left => Some(slider.value - slider.step),
                    KeyEvent::Home => Some(slider.min),
                    KeyEvent::End => Some(slider.max),
                    _ => None,
                };
                if let Some(next) = next {
                    return self.value(&target, next.clamp(slider.min, slider.max), frame);
                }
            }
            if matches!(key, KeyEvent::Enter | KeyEvent::Space)
                || (target == Target::Language && matches!(key, KeyEvent::Up | KeyEvent::Down))
            {
                return self.activate(&target);
            }
        }
        if !self.modal() {
            let offset = match key {
                KeyEvent::PageUp => -frame.viewport.h * 0.87,
                KeyEvent::PageDown => frame.viewport.h * 0.87,
                KeyEvent::Up => -30.0,
                KeyEvent::Down => 30.0,
                KeyEvent::Home => -self.scroll,
                KeyEvent::End => frame.max_scroll - self.scroll,
                _ => 0.0,
            };
            if offset != 0.0 {
                self.scroll_by(offset, frame);
            }
        }
        None
    }

    fn pointer_value(&mut self, target: &Target, x: f32, y: f32, frame: &Frame) -> Option<Effect> {
        let (rect, slider) = frame.slider(target)?;
        if *target == Target::Scroll {
            let thumb = frame.scroll_thumb(rect);
            let top = frame.viewport.y + 3.0;
            let travel = (frame.viewport.h - 6.0 - thumb.h).max(1.0);
            let value = ((y - top - thumb.h / 2.0) / travel).clamp(0.0, 1.0);
            return self.value(target, f64::from(value * frame.max_scroll), frame);
        }
        let fraction = slider.thumb_fraction_at(rect, x, y);
        self.value(target, slider.at_fraction(fraction), frame)
    }

    pub fn input(
        &mut self,
        event: WindowInputEvent,
        frame: &Frame,
        coordinate_scale: f32,
    ) -> Input {
        let point = |x: i32, y: i32| (x as f32 / coordinate_scale, y as f32 / coordinate_scale);
        let mut input = Input::default();
        match event {
            WindowInputEvent::Key(key) => {
                self.focus_ring.keyboard_input();
                input.effect = self.key(key, frame);
                input.redraw = true;
            }
            WindowInputEvent::Wheel { delta } if !self.modal() => {
                self.scroll_by(-(f32::from(delta) / 120.0) * 54.0, frame);
                input.redraw = true;
            }
            WindowInputEvent::Hover { x, y } => {
                let (x, y) = point(x, y);
                let target = frame.hit(x, y, self.modal());
                let tooltip = if self.modal() || self.list.is_some() || self.active.is_some() {
                    None
                } else {
                    frame.tooltip_at(x, y)
                };
                let moved = target != self.hover || tooltip != self.tooltip;
                self.tooltip = tooltip;
                if let Some(Target::Option(index)) = target {
                    self.list = Some(index);
                }
                let dragging = self
                    .active
                    .clone()
                    .filter(|target| frame.slider(target).is_some());
                if let Some(dragging) = dragging.as_ref() {
                    input.effect = self.pointer_value(dragging, x, y, frame);
                }
                self.hover = target;
                input.cursor = Some(if self.hover.is_some() || dragging.is_some() {
                    CursorKind::Hand
                } else {
                    CursorKind::Arrow
                });
                input.redraw = moved || dragging.is_some();
            }
            WindowInputEvent::Leave => {
                input.redraw = self.hover.take().is_some() | self.tooltip.take().is_some();
                input.cursor = Some(CursorKind::Arrow);
            }
            WindowInputEvent::LeftDown { x, y } => {
                let (x, y) = point(x, y);
                let target = frame.hit(x, y, self.modal());
                // A press moves focus like the WebView's controls, without a focus ring.
                self.focus_ring.pointer_input();
                self.tooltip = None;
                if !matches!(target, Some(Target::Option(_) | Target::Language)) {
                    self.list = None;
                }
                if let Some(target) = target {
                    if !matches!(target, Target::Option(_) | Target::Scroll) {
                        self.focus = Some(target.clone());
                    }
                    if frame.slider(&target).is_some() {
                        input.effect = self.pointer_value(&target, x, y, frame);
                    }
                    self.active = Some(target);
                    input.capture = true;
                } else if !self.modal()
                    && LogicalRect::new(0.0, 0.0, frame.viewport.w, frame.viewport.y).contains(x, y)
                {
                    input.drag_title = true;
                }
                input.redraw = true;
            }
            WindowInputEvent::LeftUp { x, y } => {
                let (x, y) = point(x, y);
                if let Some(target) = self.active.take() {
                    if frame.slider(&target).is_some() {
                        input.effect = self.pointer_value(&target, x, y, frame);
                    } else if frame.hit(x, y, self.modal()) == Some(target.clone()) {
                        input.effect = self.activate(&target);
                    }
                }
                if self.focus == Some(Target::Opacity) {
                    self.opacity_tooltip_until = None;
                }
                input.redraw = true;
            }
            _ => {}
        }
        input
    }
}

impl Slider {
    fn at_fraction(self, fraction: f32) -> f64 {
        (self.min + f64::from(fraction.clamp(0.0, 1.0)) * (self.max - self.min)).round()
    }
}

/// Largest-remainder allocation in tenths of a percent. Equal remainders
/// retain the order of the week, independent of floating-point rounding.
pub fn allocations(mut weights: [u8; 7]) -> [u16; 7] {
    if weights == [0; 7] || weights.iter().any(|&value| value > 10) {
        weights = PRESETS[0];
    }
    let total = weights.iter().map(|&n| u16::from(n)).sum::<u16>();
    let numerators = weights.map(|n| u16::from(n) * 1000);
    let mut result = numerators.map(|n| n / total);
    let mut order = [0, 1, 2, 3, 4, 5, 6];
    order.sort_by_key(|&i| std::cmp::Reverse(numerators[i] % total));
    let remaining = 1000 - result.iter().sum::<u16>();
    for i in order.into_iter().take(usize::from(remaining)) {
        result[i] += 1;
    }
    result
}

pub fn percentage(tenths: u16) -> String {
    format!("{}.{:01}%", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::PaceSettings;

    fn ready() -> Model {
        let settings = EditableSettings {
            pace_settings: PaceSettings::default(),
            providers: Vec::new(),
            overlay_opacity: 90,
            language: Language::En,
        };
        let mut model = Model::new(settings.clone(), None);
        model.set_session(SettingsSession {
            session_id: 42,
            settings,
            launch_at_login: false,
            provider_discovery: Vec::new(),
            overlay_visible: true,
            weekly_resets: Vec::new(),
        });
        model
    }

    fn key(model: &mut Model, event: KeyEvent) -> Option<Effect> {
        let frame = Frame::build(model);
        model
            .input(WindowInputEvent::Key(event), &frame, 1.0)
            .effect
    }

    #[test]
    fn largest_remainder_allocation_totals_one_hundred_percent() {
        assert_eq!(allocations(PRESETS[0]), [143, 143, 143, 143, 143, 143, 142]);
        assert_eq!(allocations([0; 7]), allocations(PRESETS[0]));
        assert_eq!(allocations([11, 0, 0, 0, 0, 0, 0]), allocations(PRESETS[0]));
        assert_eq!(
            allocations([0, 1, 1, 1, 0, 0, 0]),
            [0, 334, 333, 333, 0, 0, 0]
        );
        assert_eq!(allocations(PRESETS[2]), [200, 200, 200, 200, 200, 0, 0]);
        assert_eq!(allocations(PRESETS[3]).into_iter().sum::<u16>(), 1000);
    }

    #[test]
    fn zero_week_is_refused_and_presets_remain_editable() {
        let mut model = ready();
        model.draft.pace_settings.weekday_weights = [1, 0, 0, 0, 0, 0, 0];
        model.focus = Some(Target::Weight(0));
        key(&mut model, KeyEvent::Home);
        assert_eq!(model.draft.pace_settings.weekday_weights[0], 1);
        assert!(model.weight_message.starts_with("At least one day"));
        key(&mut model, KeyEvent::End);
        assert_eq!(model.draft.pace_settings.weekday_weights[0], 10);
        model.focus = Some(Target::Preset(1));
        key(&mut model, KeyEvent::Space);
        assert_eq!(model.draft.pace_settings.weekday_weights, PRESETS[1]);
    }

    #[test]
    fn keyboard_listbox_previews_and_restores_focus() {
        let mut model = ready();
        model.focus = Some(Target::Language);
        key(&mut model, KeyEvent::Down);
        assert_eq!(model.list, Some(1));
        key(&mut model, KeyEvent::Home);
        let effect = key(&mut model, KeyEvent::Enter);
        assert!(matches!(
            effect,
            Some(Effect::Language(42, 1, Language::Ko))
        ));
        assert_eq!(model.focus, Some(Target::Language));
        assert_eq!(model.list, None);
        key(&mut model, KeyEvent::Space);
        key(&mut model, KeyEvent::Escape);
        assert!(!model.confirm_close);
        assert_eq!(model.list, None);
    }

    #[test]
    fn dirty_window_traps_focus_and_returns_it_after_escape() {
        let mut model = ready();
        model.focus = Some(Target::Launch);
        key(&mut model, KeyEvent::Space);
        key(&mut model, KeyEvent::Escape);
        assert_eq!(model.focus, Some(Target::KeepEditing));
        key(&mut model, KeyEvent::Tab { shift: false });
        assert_eq!(model.focus, Some(Target::SaveAndClose));
        key(&mut model, KeyEvent::Tab { shift: true });
        assert_eq!(model.focus, Some(Target::KeepEditing));
        key(&mut model, KeyEvent::Escape);
        assert!(!model.confirm_close);
        assert_eq!(model.focus, Some(Target::Launch));
        key(&mut model, KeyEvent::Escape);
        key(&mut model, KeyEvent::Tab { shift: true });
        assert!(matches!(
            key(&mut model, KeyEvent::Enter),
            Some(Effect::Close(Some(42)))
        ));
    }

    #[test]
    fn refused_zero_week_scrolls_its_message_into_view_and_keeps_the_slider_visible() {
        let mut model = ready();
        model.draft.providers = vec![EditableProviderSettings {
            provider: ProviderId::Codex,
            enabled: true,
            executable_path: None,
            notifications_enabled: false,
            oauth_consent: false,
            hidden_scopes: Vec::new(),
        }];
        model.draft.pace_settings.weekday_weights = [0, 0, 0, 0, 0, 0, 5];
        model.scroll = 0.0;
        let before = Frame::build(&mut model);
        let help = before.weight_help_rect().unwrap();
        assert!(help.bottom() > before.viewport.bottom() - 6.0);

        model.focus = Some(Target::Weight(6));
        key(&mut model, KeyEvent::Home);
        assert_eq!(model.draft.pace_settings.weekday_weights[6], 5);
        assert!(model.weight_message.starts_with("At least one day"));
        assert!(model.scroll > 0.0);

        let after = Frame::build(&mut model);
        let help = after.weight_help_rect().unwrap();
        assert!(help.bottom() <= after.viewport.bottom() - 6.0 + 0.01);
        let slider = after.body_rect(&Target::Weight(6)).unwrap();
        assert!(slider.y >= after.viewport.y + 6.0 - 0.01);

        // Once visible, further changes do not move the page.
        let scroll = model.scroll;
        key(&mut model, KeyEvent::End);
        assert_eq!(model.draft.pace_settings.weekday_weights[6], 10);
        assert_eq!(model.scroll, scroll);
    }

    #[test]
    fn english_weight_message_uses_the_middle_dot_separator() {
        let mut model = ready();
        model.focus = Some(Target::Weight(0));
        key(&mut model, KeyEvent::End);
        assert!(model.weight_message.contains("level 10 · "));
        assert!(!model.weight_message.contains(" ? "));
    }

    #[test]
    fn deep_link_and_tab_reveal_sliders_inside_the_viewport() {
        let mut model = ready();
        model.section = Some(Section::Plan);
        let frame = Frame::build(&mut model);
        assert!(model.scroll > 0.0);
        let weight = frame.body_rect(&Target::Weight(0)).unwrap();
        assert!(frame.viewport.contains(weight.x, weight.y));
        model.scroll = 0.0;
        model.focus = Some(Target::Weight(6));
        key(&mut model, KeyEvent::Tab { shift: false });
        assert_eq!(model.focus, Some(Target::Opacity));
        let frame = Frame::build(&mut model);
        let opacity = frame.body_rect(&Target::Opacity).unwrap();
        assert!(frame.viewport.contains(opacity.x, opacity.bottom()));
    }
}
