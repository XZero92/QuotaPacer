use super::view::{Frame, Slider};
use crate::native_overlay::layout::{CursorKind, KeyEvent, LogicalRect, WindowInputEvent};
use crate::settings::{EditableSettings, Language};
use crate::{ProviderDiscoveryInfo, SettingsSession};

pub const PRESETS: [[u8; 7]; 3] = [[5; 7], [8, 8, 8, 8, 8, 5, 5], [4, 4, 4, 4, 4, 10, 10]];
pub const LANGUAGES: [Language; 2] = [Language::Ko, Language::En];
pub const LANGUAGE_LABELS: [&str; 2] = ["한국어", "English"];

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Target {
    Close,
    Save,
    Language,
    Option(usize),
    Launch,
    Preset(usize),
    Weight(usize),
    Opacity,
    Scroll,
    KeepEditing,
    Discard,
    SaveAndClose,
}

#[derive(Clone, Copy)]
pub enum Section {
    Plan,
    Services,
}

impl Section {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "weekly-plan" => Some(Self::Plan),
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
    pub launch: bool,
    pub saving: bool,
    pub message: String,
    pub weight_message: String,
    pub list: Option<usize>,
    pub confirm_close: bool,
    pub focus: Option<Target>,
    pub hover: Option<Target>,
    pub active: Option<Target>,
    pub opacity_tooltip_until: Option<std::time::Instant>,
    pub scroll: f32,
    pub section: Option<Section>,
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
            launch: false,
            saving: false,
            message: String::new(),
            weight_message: String::new(),
            list: None,
            confirm_close: false,
            focus: None,
            hover: None,
            active: None,
            opacity_tooltip_until: None,
            scroll: 0.0,
            section,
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
        self.saved.is_some() && !self.saving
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
        self.launch = session.launch_at_login;
        self.discovery = session.provider_discovery.clone();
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
        if self.saving {
            self.close_after_busy = true;
            return None;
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
                Language::En => format!("{day} intensity changed to level {weight} ? {label}."),
            }
        };
        self.message.clear();
    }

    pub fn value(&mut self, target: &Target, value: f64, frame: &Frame) -> Option<Effect> {
        if !value.is_finite() || !frame.available(target, self.confirm_close, self.list.is_some()) {
            return None;
        }
        match target {
            Target::Weight(index) => {
                self.set_weight(*index, value.round().clamp(0.0, 10.0) as u8);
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
                    self.weight_message.clear();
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
            Target::Preset(index) => {
                self.draft.pace_settings.weekday_weights = PRESETS[*index];
                let name = super::view::preset_labels(self.draft.language)[*index];
                self.weight_message = match self.draft.language {
                    Language::Ko => format!("{name} 강도 패턴을 적용했습니다."),
                    Language::En => format!("{name} intensity pattern applied."),
                };
                self.message.clear();
            }
            Target::KeepEditing => self.dismiss_modal(),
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
        if !frame.available(&target, self.confirm_close, self.list.is_some()) {
            return None;
        }
        match action {
            Action::Focus | Action::ScrollIntoView => {
                self.reveal(&target, frame);
                if action == Action::Focus {
                    self.focus = Some(target);
                }
            }
            Action::Click => return self.activate(&target),
            Action::Expand if self.list.is_none() => return self.activate(&target),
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

    fn tab(&mut self, backwards: bool, frame: &Frame) {
        let order = frame.tab_order(self.confirm_close);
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
        if key == KeyEvent::Escape {
            if self.list.take().is_some() {
                return None;
            }
            if self.confirm_close {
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
            .filter(|t| frame.available(t, self.confirm_close, false))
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
        if !self.confirm_close {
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
        let fraction = if slider.vertical {
            1.0 - (y - rect.y) / rect.h
        } else {
            (x - rect.x) / rect.w
        };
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
                input.effect = self.key(key, frame);
                input.redraw = true;
            }
            WindowInputEvent::Wheel { delta } if !self.confirm_close => {
                self.scroll_by(-(f32::from(delta) / 120.0) * 54.0, frame);
                input.redraw = true;
            }
            WindowInputEvent::Hover { x, y } => {
                let (x, y) = point(x, y);
                let target = frame.hit(x, y, self.confirm_close);
                let moved = target != self.hover;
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
                input.redraw = self.hover.take().is_some();
                input.cursor = Some(CursorKind::Arrow);
            }
            WindowInputEvent::LeftDown { x, y } => {
                let (x, y) = point(x, y);
                let target = frame.hit(x, y, self.confirm_close);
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
                } else if !self.confirm_close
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
                    } else if frame.hit(x, y, self.confirm_close) == Some(target.clone()) {
                        input.effect = self.activate(&target);
                    }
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
        assert_eq!(allocations(PRESETS[2]).into_iter().sum::<u16>(), 1000);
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
