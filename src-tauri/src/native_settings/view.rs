mod services;

use super::model::{
    allocations, percentage, Model, Section, Target, LANGUAGES, LANGUAGE_LABELS, PRESETS,
};
use crate::native_overlay::a11y::{A11yTreeSnapshot, ROOT_NODE_ID};
use crate::native_overlay::layout::{ControlId, LogicalRect as R};
use crate::native_overlay::painter::{
    rounded_rect_path, OverlayPainter, DANGER, HAIRLINE, SAFE, SURFACE, SURFACE_2, SURFACE_3,
    TEXT_1, TEXT_2, TRACK, WARN,
};
use crate::settings::Language;
use crate::usage::ProviderId;
use accesskit::{
    Action, HasPopup, Live, Node, NodeId, Orientation, Rect, Role, Toggled, TreeId, TreeInfo,
    TreeUpdate,
};
use cosmic_text::Weight;
use tiny_skia::{Color, FillRule, Paint, Pixmap, Transform};

pub const WIDTH: f32 = 520.0;
pub const HEIGHT: f32 = 660.0;
const HEADER: f32 = 60.0;
const FOOTER: f32 = 52.0;
const LEFT: f32 = 20.0;
const CARD: f32 = WIDTH - LEFT * 2.0;
const INNER: f32 = LEFT + 17.0;
const CONTENT: f32 = CARD - 34.0;
const CARD_BORDER: [u8; 4] = [255, 255, 255, 20];
const CONTROL: [u8; 4] = [0x1d, 0x21, 0x28, 255];
const CONTROL_HOVER: [u8; 4] = [0x26, 0x2b, 0x33, 255];
const CONTROL_BORDER: [u8; 4] = [0x36, 0x3c, 0x46, 255];
const CONTROL_BORDER_HOVER: [u8; 4] = [0x4b, 0x53, 0x60, 255];
const SAFE_STRONG: [u8; 4] = [0x3f, 0xbf, 0x86, 255];
const SELECTED_INK: [u8; 4] = [0xb8, 0xf5, 0xd4, 255];
const PRIMARY_INK: [u8; 4] = [0x0d, 0x18, 0x12, 255];
const THUMB_RADIUS: f32 = 9.0;
const TOOLTIP_SIZE: f32 = 11.0;
const TOOLTIP_LINE: f32 = 15.0;
const TOOLTIP_PAD_X: f32 = 7.0;
const TOOLTIP_PAD_Y: f32 = 4.0;
const DIALOG_WIDTH: f32 = 420.0;
const DIALOG_INSET: f32 = 21.0;
const DIALOG_TITLE_HEIGHT: f32 = 22.0;
const DIALOG_COPY_SIZE: f32 = 13.0;
const DIALOG_COPY_LINE: f32 = DIALOG_COPY_SIZE * 1.5;
const DIALOG_BUTTON_HEIGHT: f32 = 30.0;
const DIALOG_GAP: f32 = 8.0;
const DIALOG_COPY_MARGIN: f32 = 18.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Area {
    Chrome,
    Body,
    Popup,
    Modal,
}

#[derive(Clone, Copy)]
pub struct Slider {
    pub min: f64,
    pub max: f64,
    pub value: f64,
    pub step: f64,
    pub vertical: bool,
}

impl Slider {
    fn fraction(self) -> f32 {
        ((self.value - self.min) / (self.max - self.min).max(1.0)) as f32
    }

    pub fn thumb_fraction_at(self, rect: R, x: f32, y: f32) -> f32 {
        if self.vertical {
            (rect.bottom() - THUMB_RADIUS - y) / (rect.h - THUMB_RADIUS * 2.0)
        } else {
            (x - rect.x - THUMB_RADIUS) / (rect.w - THUMB_RADIUS * 2.0)
        }
    }
}

enum Visual {
    Box([u8; 4], f32),
    BorderedBox([u8; 4], [u8; 4], f32),
    Card,
    Text(f32, [u8; 4], bool),
    DialogDescription,
    Tooltip,
    TooltipArrow,
    Button(Button),
    Switch(bool),
    Slider(Slider),
    Icon(ProviderId),
}

#[derive(Clone, Copy)]
pub enum Button {
    Normal,
    Compact,
    Detected,
    Scope { observed: bool, locked: bool },
    Selected,
    Primary,
    Danger,
    Close,
}

struct Element {
    area: Area,
    rect: R,
    visual: Visual,
    text: String,
    name: String,
    description: String,
    target: Option<Target>,
    role: Option<Role>,
    enabled: bool,
    selected: Option<bool>,
    live: bool,
    tooltip: Option<String>,
    centered: bool,
    right_aligned: bool,
}

impl Element {
    fn new(area: Area, rect: R, visual: Visual) -> Self {
        Self {
            area,
            rect,
            visual,
            text: String::new(),
            name: String::new(),
            description: String::new(),
            target: None,
            role: None,
            enabled: true,
            selected: None,
            live: false,
            tooltip: None,
            centered: false,
            right_aligned: false,
        }
    }
}

pub struct Frame {
    elements: Vec<Element>,
    pub viewport: R,
    pub max_scroll: f32,
    scroll: f32,
    height: f32,
    /// Unscrolled rect of the weekly-plan status line under the sliders.
    weight_help: Option<R>,
}

impl Frame {
    fn new(height: f32) -> Self {
        Self {
            elements: Vec::with_capacity(150),
            viewport: R::new(0.0, HEADER, WIDTH, height - HEADER - FOOTER),
            max_scroll: 0.0,
            scroll: 0.0,
            height,
            weight_help: None,
        }
    }

    fn box_at(&mut self, area: Area, rect: R, color: [u8; 4], radius: f32) {
        self.elements
            .push(Element::new(area, rect, Visual::Box(color, radius)));
    }

    fn bordered_box(&mut self, area: Area, rect: R, fill: [u8; 4], border: [u8; 4], radius: f32) {
        self.elements.push(Element::new(
            area,
            rect,
            Visual::BorderedBox(fill, border, radius),
        ));
    }

    fn panel(&mut self, area: Area, rect: R, label: &str) {
        let mut entry = Element::new(area, rect, Visual::Card);
        entry.role = Some(Role::Group);
        entry.name = label.into();
        self.elements.push(entry);
    }

    fn text(
        &mut self,
        area: Area,
        rect: R,
        text: impl Into<String>,
        size: f32,
        color: [u8; 4],
        bold: bool,
    ) {
        let mut entry = Element::new(area, rect, Visual::Text(size, color, bold));
        entry.text = text.into();
        entry.role = Some(Role::Label);
        self.elements.push(entry);
    }

    fn status(&mut self, area: Area, rect: R, text: &str) {
        self.text(area, rect, text, 12.0, TEXT_2, false);
        self.elements.last_mut().unwrap().live = true;
    }

    fn button(
        &mut self,
        area: Area,
        rect: R,
        target: Target,
        text: &str,
        enabled: bool,
        style: Button,
    ) {
        let mut entry = Element::new(area, rect, Visual::Button(style));
        entry.text = text.into();
        entry.target = Some(target);
        entry.role = Some(Role::Button);
        entry.enabled = enabled;
        self.elements.push(entry);
    }

    fn switch(&mut self, y: f32, target: Target, name: &str, checked: bool, enabled: bool) {
        self.switch_at(INNER + CONTENT - 44.0, y, target, name, checked, enabled);
    }

    fn switch_at(
        &mut self,
        x: f32,
        y: f32,
        target: Target,
        name: &str,
        checked: bool,
        enabled: bool,
    ) {
        let mut entry = Element::new(
            Area::Body,
            R::new(x, y, 44.0, 24.0),
            Visual::Switch(checked),
        );
        entry.target = Some(target);
        entry.name = name.into();
        entry.role = Some(Role::Switch);
        entry.selected = Some(checked);
        entry.enabled = enabled;
        self.elements.push(entry);
    }

    #[allow(clippy::too_many_arguments)]
    fn slider_at(
        &mut self,
        area: Area,
        rect: R,
        target: Target,
        name: &str,
        description: String,
        slider: Slider,
        enabled: bool,
    ) {
        let mut entry = Element::new(area, rect, Visual::Slider(slider));
        entry.role = Some(if target == Target::Scroll {
            Role::ScrollBar
        } else {
            Role::Slider
        });
        entry.target = Some(target);
        entry.name = name.into();
        entry.description = description;
        entry.enabled = enabled;
        self.elements.push(entry);
    }

    fn describe(&mut self, area: Area, x: f32, y: f32, width: f32, text: &str) {
        self.text(area, R::new(x, y, width, 36.0), text, 12.0, TEXT_2, false);
    }

    #[cfg(test)]
    pub fn build(model: &mut Model) -> Self {
        Self::build_at_height(model, HEIGHT)
    }

    pub fn build_at_height(model: &mut Model, height: f32) -> Self {
        let mut frame = Self::new(height);
        frame.header(model);
        let services = frame.viewport.y + 2.0;
        let plan = frame.services(model, services);
        if matches!(model.section, Some(Section::Plan)) {
            model.plan_opened = true;
        }
        let opacity = frame.weekly_plan(model, plan);
        let display = frame.opacity(model, opacity);
        let history = frame.display(model, display);
        let end = frame.recent_history(model, history);
        frame.max_scroll = (end + 2.0 - frame.viewport.bottom()).max(0.0);
        if let Some(section) = model.section.take() {
            let top = match section {
                Section::Plan => plan,
                Section::Services => services,
                Section::Claude => frame
                    .element(&Target::Enabled(crate::usage::ProviderId::ClaudeCode))
                    .map_or(services, |e| e.rect.y - 13.0),
            };
            model.scroll = (top - frame.viewport.y - 10.0).clamp(0.0, frame.max_scroll);
        }
        model.scroll = model.scroll.clamp(0.0, frame.max_scroll);
        frame.scroll = model.scroll;
        if frame.max_scroll > 0.0 {
            frame.slider_at(
                Area::Chrome,
                R::new(510.0, HEADER + 3.0, 7.0, frame.viewport.h - 6.0),
                Target::Scroll,
                model.text("설정 스크롤", "Scroll settings"),
                String::new(),
                Slider {
                    min: 0.0,
                    max: frame.max_scroll.into(),
                    value: frame.scroll.into(),
                    step: 48.0,
                    vertical: true,
                },
                true,
            );
        }
        frame.footer(model);
        if let Some(index) = model.list {
            frame.language_list(model, index);
        }
        if model.confirm_close {
            frame.close_dialog(model);
        } else if model.confirm_clear_history {
            frame.clear_history_dialog(model);
        } else if let Some((path, action)) = &model.pending_profile {
            frame.status_dialog(model, path, *action);
        } else if model.list.is_none() {
            if let Some((anchor, text)) = &model.tooltip {
                let mut entry = Element::new(Area::Chrome, *anchor, Visual::Tooltip);
                entry.text = text.clone();
                entry.role = Some(Role::Tooltip);
                frame.elements.push(entry);
            }
        }
        frame
    }

    fn header(&mut self, model: &Model) {
        self.box_at(Area::Chrome, R::new(0.0, 0.0, WIDTH, HEADER), SURFACE, 0.0);
        self.text(
            Area::Chrome,
            R::new(20.0, 12.0, 150.0, 16.0),
            "QUOTAPACER",
            11.0,
            SAFE,
            true,
        );
        self.text(
            Area::Chrome,
            R::new(20.0, 27.0, 440.0, 25.0),
            model.text("설정", "Settings"),
            18.0,
            TEXT_1,
            true,
        );
        self.button(
            Area::Chrome,
            R::new(478.0, 15.0, 30.0, 30.0),
            Target::Close,
            "×",
            true,
            Button::Close,
        );
        let close = self.elements.last_mut().unwrap();
        close.name = model.text("설정 닫기", "Close settings").into();
        close.tooltip = Some(model.text("닫기", "Close").into());
    }

    fn footer(&mut self, model: &Model) {
        let y = self.height - FOOTER;
        self.box_at(Area::Chrome, R::new(0.0, y, WIDTH, FOOTER), SURFACE, 0.0);
        self.box_at(Area::Chrome, R::new(0.0, y, WIDTH, 1.0), HAIRLINE, 0.0);
        let footer_status = if !model.message.is_empty() {
            model.message.as_str()
        } else if model.dirty() {
            model.text(
                "저장되지 않은 변경사항이 있습니다.",
                "You have unsaved changes.",
            )
        } else {
            ""
        };
        self.status(
            Area::Chrome,
            R::new(20.0, y + 10.0, 392.0, 36.0),
            footer_status,
        );
        self.button(
            Area::Chrome,
            R::new(424.0, y + 12.0, 76.0, 30.0),
            Target::Save,
            model.text("저장", "Save"),
            model.ready() && model.dirty(),
            Button::Primary,
        );
    }

    fn heading(&mut self, y: f32, label: &str) {
        self.text(
            Area::Body,
            R::new(INNER, y, CONTENT, 22.0),
            label,
            15.0,
            TEXT_1,
            true,
        );
        self.elements.last_mut().unwrap().role = Some(Role::Heading);
    }

    fn display(&mut self, model: &Model, y: f32) -> f32 {
        let language = model.text("언어", "Language");
        self.panel(Area::Body, R::new(LEFT, y, CARD, 74.0), language);
        self.heading(y + 15.0, language);
        self.describe(
            Area::Body,
            INNER,
            y + 38.0,
            288.0,
            model.text(
                "오버레이, 메뉴와 알림에 사용할 언어입니다.",
                "Used for the overlay, menus, and notifications.",
            ),
        );
        self.button(
            Area::Body,
            R::new(341.0, y + 19.0, 142.0, 36.0),
            Target::Language,
            model.text("한국어", "English"),
            model.ready(),
            Button::Normal,
        );
        let entry = self.elements.last_mut().unwrap();
        entry.role = Some(Role::ComboBox);
        entry.name = model.text("표시 언어", "Display language").into();

        let y = y + 86.0;
        let launch = model.text("로그인 시 자동 실행", "Launch at login");
        let h = if model.draft.language == Language::En {
            92.0
        } else {
            74.0
        };
        self.panel(Area::Body, R::new(LEFT, y, CARD, h), launch);
        self.heading(y + 15.0, launch);
        self.describe(
            Area::Body,
            INNER,
            y + 38.0,
            384.0,
            model.text(
                "시스템에 로그인하면 QuotaPacer와 오버레이를 자동으로 시작합니다.",
                "Automatically starts QuotaPacer and its overlay when you sign in to the system.",
            ),
        );
        self.switch(
            y + (h - 24.0) / 2.0,
            Target::Launch,
            model.text("로그인 시 자동 실행 사용", "Launch QuotaPacer at login"),
            model.launch,
            model.ready(),
        );
        y + h + 12.0
    }

    fn language_list(&mut self, model: &Model, index: usize) {
        let Some(trigger) = self.element(&Target::Language) else {
            return;
        };
        let anchor = self.project(trigger);
        let h = 82.0;
        let w = 164.0;
        let x = anchor.right() - w;
        let y = if anchor.bottom() + h + 6.0 < self.viewport.bottom() {
            anchor.bottom() + 6.0
        } else {
            anchor.y - h - 6.0
        };
        let mut list = Element::new(
            Area::Popup,
            R::new(x, y, w, h),
            Visual::BorderedBox(SURFACE_2, CONTROL_BORDER, 10.0),
        );
        list.role = Some(Role::ListBox);
        list.name = model
            .text("표시 언어 선택", "Select display language")
            .into();
        self.elements.push(list);
        for (option, label) in LANGUAGE_LABELS.into_iter().enumerate() {
            self.button(
                Area::Popup,
                R::new(x + 6.0, y + 6.0 + option as f32 * 36.0, w - 12.0, 34.0),
                Target::Option(option),
                label,
                true,
                if option == index {
                    Button::Selected
                } else {
                    Button::Normal
                },
            );
            let entry = self.elements.last_mut().unwrap();
            entry.role = Some(Role::ListBoxOption);
            entry.selected = Some(model.draft.language == LANGUAGES[option]);
        }
    }

    fn weekly_plan(&mut self, model: &Model, y: f32) -> f32 {
        let title = model.text("주간 사용 계획", "Weekly usage plan");
        if model.needs_setup() && !model.plan_opened {
            self.panel(Area::Body, R::new(LEFT, y, CARD, 56.0), title);
            self.heading(y + 17.0, title);
            self.button(
                Area::Body,
                R::new(INNER + CONTENT - 100.0, y + 13.0, 100.0, 30.0),
                Target::ExpandPlan,
                model.text("계획 펼치기", "Show plan"),
                true,
                Button::Normal,
            );
            return y + 68.0;
        }
        let clock = crate::overlay_model::ClockContext::local_now();
        let mut reset_lines = Vec::new();
        for &(provider, at) in &model.weekly_resets {
            let name = crate::native_overlay::state::provider_display_name(provider);
            let time = crate::overlay_model::format_clock_hour(at, clock, model.draft.language);
            let line = format!("{name} · {time}");
            if !reset_lines.contains(&line) {
                reset_lines.push(line);
            }
        }
        let card_height = 480.0 + 16.0 * reset_lines.len() as f32;
        self.panel(Area::Body, R::new(LEFT, y, CARD, card_height), title);
        self.heading(y + 15.0, title);
        let total_width = 100.0;
        self.text(
            Area::Body,
            R::new(INNER + CONTENT - total_width, y + 16.0, total_width, 19.0),
            model.text("합계 100.0%", "Total 100.0%"),
            12.0,
            SAFE,
            true,
        );
        self.elements.last_mut().unwrap().right_aligned = true;
        self.describe(
            Area::Body,
            INNER,
            y + 41.0,
            CONTENT,
            model.text(
                "요일별 상대 강도를 정하면 실제 배분을 100%로 계산합니다.",
                "Set a relative intensity for each day; allocation is normalized to 100%.",
            ),
        );

        let weights = model.draft.pace_settings.weekday_weights;
        let shares = allocations(weights);
        let days = day_names(model.draft.language);
        let share_description = days
            .iter()
            .zip(shares)
            .map(|(day, share)| format!("{day} {}", percentage(share)))
            .collect::<Vec<_>>()
            .join(", ");
        let mut allocation = Element::new(
            Area::Body,
            R::new(INNER, y + 74.0, CONTENT, 12.0),
            Visual::Box(TRACK, 6.0),
        );
        allocation.name = format!(
            "{}, {share_description}",
            model.text("요일별 계산 배분", "Calculated daily allocation")
        );
        allocation.role = Some(Role::Image);
        self.elements.push(allocation);
        let mut x = INNER;
        for (index, share) in shares.into_iter().enumerate() {
            let width = f32::from(share) * CONTENT / 1000.0;
            if width >= 1.0 {
                let fill = match index {
                    5 | 6 => [0xd6, 0xa1, 0x58, 255],
                    i if i % 2 == 0 => SAFE_STRONG,
                    _ => [0x66, 0xc1, 0x8f, 255],
                };
                self.box_at(
                    Area::Body,
                    R::new(x, y + 74.0, width - 1.0, 12.0),
                    fill,
                    2.0,
                );
            }
            x += width;
        }
        let widths = match model.draft.language {
            Language::Ko => [63.0, 63.0, 63.0, 63.0],
            Language::En => [49.0, 108.0, 100.0, 113.0],
        };
        let mut preset_x = INNER;
        for (index, label) in preset_labels(model.draft.language).into_iter().enumerate() {
            let selected = weights == PRESETS[index];
            self.button(
                Area::Body,
                R::new(preset_x, y + 98.0, widths[index], 28.0),
                Target::Preset(index),
                label,
                model.ready(),
                if selected {
                    Button::Selected
                } else {
                    Button::Normal
                },
            );
            self.elements.last_mut().unwrap().selected = Some(selected);
            preset_x += widths[index] + 6.0;
        }
        self.bordered_box(
            Area::Body,
            R::new(INNER, y + 138.0, CONTENT, 286.0),
            SURFACE_2,
            CONTROL_BORDER,
            12.0,
        );
        self.text(
            Area::Body,
            R::new(INNER + 11.0, y + 150.0, 212.0, 19.0),
            model.text("요일별 사용 강도", "Daily usage intensity"),
            13.0,
            TEXT_1,
            true,
        );
        self.text(
            Area::Body,
            R::new(INNER + 225.0, y + 151.0, CONTENT - 237.0, 17.0),
            model.text(
                "막대는 자동으로 움직이지 않습니다",
                "Bars do not move automatically",
            ),
            11.0,
            TEXT_2,
            false,
        );
        self.elements.last_mut().unwrap().right_aligned = true;
        let short_days = match model.draft.language {
            Language::Ko => ["월", "화", "수", "목", "금", "토", "일"],
            Language::En => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
        };
        let cell_width = (CONTENT - 22.0 - 24.0) / 7.0;
        for index in 0..7 {
            let x = INNER + 11.0 + (cell_width + 4.0) * index as f32;
            let weight = weights[index];
            let share = percentage(shares[index]);
            let label = weight_label(model.draft.language, weight);
            let (name, description) = match model.draft.language {
                Language::Ko => (
                    format!("{} 상대 사용 강도", days[index]),
                    format!("{label}, 실제 배분 {share}"),
                ),
                Language::En => (
                    format!("{} relative usage intensity", days[index]),
                    format!("{label}, actual allocation {share}"),
                ),
            };
            self.text(
                Area::Body,
                R::new(x, y + 186.0, cell_width, 14.0),
                label,
                10.0,
                [0x82, 0xde, 0xb0, 255],
                false,
            );
            self.elements.last_mut().unwrap().centered = true;
            self.slider_at(
                Area::Body,
                R::new(x + (cell_width - 48.0) / 2.0, y + 210.0, 48.0, 158.0),
                Target::Weight(index),
                &name,
                description,
                Slider {
                    min: 0.0,
                    max: 10.0,
                    value: weight.into(),
                    step: 1.0,
                    vertical: true,
                },
                model.ready(),
            );
            self.text(
                Area::Body,
                R::new(x, y + 372.0, cell_width, 16.0),
                short_days[index],
                12.0,
                TEXT_1,
                true,
            );
            self.elements.last_mut().unwrap().centered = true;
            self.text(
                Area::Body,
                R::new(x, y + 389.0, cell_width, 15.0),
                share,
                11.0,
                [0xb4, 0xbd, 0xc7, 255],
                false,
            );
            self.elements.last_mut().unwrap().centered = true;
        }
        let help = if model.weight_message.is_empty() {
            model.text(
                "막대를 움직여 주간 사용 패턴을 만들어보세요.",
                "Move the bars to shape your weekly usage pattern.",
            )
        } else {
            &model.weight_message
        };
        let help_rect = R::new(INNER + 11.0, y + 406.0, CONTENT - 22.0, 17.0);
        self.weight_help = Some(help_rect);
        self.text(Area::Body, help_rect, help, 11.0, TEXT_2, false);
        self.elements.last_mut().unwrap().live = true;
        self.text(Area::Body, R::new(INNER, y + 439.0, CONTENT, 32.0),
            model.text("요일별 비율은 모든 서비스에 공통으로 적용됩니다. 하루는 각 주간 한도의 초기화 시각부터 24시간입니다.", "Daily shares apply to all services. Each 24-hour day starts at the reset time of its weekly limit."), 11.0, TEXT_2, false);
        for (i, line) in reset_lines.into_iter().enumerate() {
            self.text(
                Area::Body,
                R::new(INNER, y + 471.0 + i as f32 * 16.0, CONTENT, 16.0),
                line,
                11.0,
                TEXT_2,
                false,
            );
        }
        y + card_height + 12.0
    }

    fn opacity(&mut self, model: &Model, y: f32) -> f32 {
        let title = model.text("오버레이 투명도", "Overlay opacity");
        let hidden_notice = !model.overlay_visible;
        let card_height = if hidden_notice { 138.0 } else { 116.0 };
        self.panel(Area::Body, R::new(LEFT, y, CARD, card_height), title);
        self.heading(y + 15.0, title);
        let opacity = model.draft.overlay_opacity;
        self.text(
            Area::Body,
            R::new(INNER + CONTENT - 56.0, y + 16.0, 56.0, 19.0),
            format!("{opacity}%"),
            12.0,
            SAFE,
            true,
        );
        self.elements.last_mut().unwrap().right_aligned = true;
        self.describe(
            Area::Body,
            INNER,
            y + 38.0,
            CONTENT,
            model.text(
                "낮을수록 배경이 더 많이 비칩니다. 최소 40%입니다.",
                "Lower values reveal more of the background. The minimum is 40%.",
            ),
        );
        self.slider_at(
            Area::Body,
            R::new(INNER, y + 71.0, CONTENT, 23.0),
            Target::Opacity,
            title,
            model
                .text(
                    &format!("{opacity}% · 낮을수록 더 투명함"),
                    &format!("{opacity}% · lower is more transparent"),
                )
                .into(),
            Slider {
                min: 40.0,
                max: 100.0,
                value: opacity.into(),
                step: 1.0,
                vertical: false,
            },
            model.ready(),
        );
        if hidden_notice {
            self.text(
                Area::Body,
                R::new(INNER, y + 104.0, CONTENT, 18.0),
                model.text(
                    "오버레이가 숨겨져 있어 미리보기가 보이지 않습니다.",
                    "Overlay is hidden, so live preview isn't visible.",
                ),
                11.0,
                WARN,
                false,
            );
        }
        if model.active == Some(Target::Opacity) || model.opacity_tooltip_until.is_some() {
            let thumb_x = INNER
                + THUMB_RADIUS
                + (CONTENT - THUMB_RADIUS * 2.0) * (f32::from(opacity) - 40.0) / 60.0;
            let x = thumb_x.clamp(INNER + 21.0, INNER + CONTENT - 21.0);
            self.box_at(
                Area::Body,
                R::new(x - 21.0, y + 43.0, 42.0, 24.0),
                SAFE,
                6.0,
            );
            self.elements.push(Element::new(
                Area::Body,
                R::new(x - 4.0, y + 66.0, 8.0, 5.0),
                Visual::TooltipArrow,
            ));
            self.text(
                Area::Body,
                R::new(x - 21.0, y + 48.0, 42.0, 16.0),
                format!("{opacity}%"),
                12.0,
                PRIMARY_INK,
                true,
            );
            self.elements.last_mut().unwrap().centered = true;
        }
        y + card_height + 12.0
    }

    fn clear_history_dialog(&mut self, model: &Model) {
        let title = model.text("최근 이력을 삭제할까요?", "Delete recent history?");
        let description = model.text(
            "최대 25시간의 사용률 이력과 알림 중복 방지 상태가 삭제되며 예측이 다시 관측 중 상태로 돌아갑니다.",
            "Deletes up to 25 hours of pace history and notification deduplication state. Forecasts will return to observing.",
        );
        self.confirmation_dialog(
            title,
            description,
            &[
                (
                    Target::ConfirmClearHistory,
                    model.text("삭제", "Delete"),
                    Button::Danger,
                ),
                (
                    Target::CancelClearHistory,
                    model.text("취소", "Cancel"),
                    Button::Normal,
                ),
            ],
            !model.clearing_history && !model.saving,
        );
    }

    fn close_dialog(&mut self, model: &Model) {
        let title = model.text("변경사항을 저장할까요?", "Save your changes?");
        let description = model.text(
            "저장하지 않으면 오버레이 미리보기를 포함한 변경사항이 사라집니다.",
            "Unsaved changes, including the overlay preview, will be lost.",
        );
        self.confirmation_dialog(
            title,
            description,
            &[
                (
                    Target::SaveAndClose,
                    model.text("저장", "Save"),
                    Button::Primary,
                ),
                (
                    Target::Discard,
                    model.text("변경사항 폐기", "Discard changes"),
                    Button::Danger,
                ),
                (
                    Target::KeepEditing,
                    model.text("계속 편집", "Keep editing"),
                    Button::Normal,
                ),
            ],
            !model.saving,
        );
    }

    fn confirmation_dialog(
        &mut self,
        title: &str,
        description: &str,
        buttons: &[(Target, &str, Button)],
        enabled: bool,
    ) {
        self.box_at(
            Area::Modal,
            R::new(0.0, 0.0, WIDTH, self.height),
            [5, 7, 10, 184],
            0.0,
        );
        // Measure dialog content with the same font and scale as the paint pass.
        let pending_layout = R::new(0.0, 0.0, 0.0, 0.0);
        self.bordered_box(
            Area::Modal,
            pending_layout,
            SURFACE_2,
            [255, 255, 255, 31],
            14.0,
        );
        let dialog = self.elements.last_mut().unwrap();
        dialog.role = Some(Role::AlertDialog);
        dialog.name = title.into();
        dialog.description = description.into();
        self.text(Area::Modal, pending_layout, title, 18.0, TEXT_1, true);
        let mut copy = Element::new(Area::Modal, pending_layout, Visual::DialogDescription);
        copy.role = Some(Role::Label);
        copy.text = description.into();
        self.elements.push(copy);
        for (target, label, style) in buttons {
            self.button(
                Area::Modal,
                pending_layout,
                target.clone(),
                label,
                enabled,
                *style,
            );
        }
    }

    fn layout_confirmation_dialog(&mut self, painter: &mut OverlayPainter, scale: f32) {
        let Some(start) = self
            .elements
            .iter()
            .position(|entry| entry.role == Some(Role::AlertDialog))
        else {
            return;
        };
        let [card, heading, description, buttons @ ..] = &mut self.elements[start..] else {
            return;
        };
        let inner_width = DIALOG_WIDTH - DIALOG_INSET * 2.0;
        let fixed_height = DIALOG_INSET * 2.0
            + DIALOG_TITLE_HEIGHT
            + DIALOG_GAP
            + DIALOG_COPY_MARGIN
            + DIALOG_BUTTON_HEIGHT;
        let max_lines = ((self.height - 48.0 - fixed_height) / DIALOG_COPY_LINE)
            .floor()
            .max(1.0);
        let copy_height = painter.measure_wrapped_height(
            &description.text,
            DIALOG_COPY_SIZE,
            DIALOG_COPY_LINE,
            Weight::SEMIBOLD,
            inner_width,
            max_lines * DIALOG_COPY_LINE,
            scale,
        );
        let height = fixed_height + copy_height;
        let left = (WIDTH - DIALOG_WIDTH) / 2.0;
        let top = (self.height - height) / 2.0;
        card.rect = R::new(left, top, DIALOG_WIDTH, height);
        let x = left + DIALOG_INSET;
        let y = top + DIALOG_INSET;
        heading.rect = R::new(x, y, inner_width, DIALOG_TITLE_HEIGHT);
        description.rect = R::new(
            x,
            y + DIALOG_TITLE_HEIGHT + DIALOG_GAP,
            inner_width,
            copy_height,
        );
        let button_y = description.rect.bottom() + DIALOG_COPY_MARGIN;
        let mut right = x + inner_width;
        for button in buttons.iter_mut().rev() {
            let natural_width = painter
                .measure_text_width(&button.text, 12.0, Weight::BOLD, scale)
                .ceil()
                + 24.0;
            let width = if matches!(button.visual, Visual::Button(Button::Primary)) {
                natural_width.max(76.0)
            } else {
                natural_width
            };
            button.rect = R::new(right - width, button_y, width, DIALOG_BUTTON_HEIGHT);
            right = button.rect.x - DIALOG_GAP;
        }
    }
}

impl Frame {
    fn element(&self, target: &Target) -> Option<&Element> {
        self.elements
            .iter()
            .find(|entry| entry.target.as_ref() == Some(target))
    }

    fn project(&self, entry: &Element) -> R {
        let mut rect = entry.rect;
        if entry.area == Area::Body {
            rect.y -= self.scroll;
        }
        rect
    }

    /// Viewport rect of the weekly-plan status line, after scrolling.
    pub fn weight_help_rect(&self) -> Option<R> {
        self.weight_help.map(|mut rect| {
            rect.y -= self.scroll;
            rect
        })
    }

    pub fn body_rect(&self, target: &Target) -> Option<R> {
        self.element(target)
            .filter(|entry| entry.area == Area::Body)
            .map(|entry| self.project(entry))
    }

    pub fn slider(&self, target: &Target) -> Option<(R, Slider)> {
        let entry = self.element(target)?;
        match entry.visual {
            Visual::Slider(slider) if entry.enabled => Some((self.project(entry), slider)),
            _ => None,
        }
    }

    pub fn scroll_thumb(&self, rect: R) -> R {
        let height = (rect.h * self.viewport.h / (self.viewport.h + self.max_scroll)).max(28.0);
        let travel = (rect.h - height).max(0.0);
        R::new(
            rect.x,
            rect.y + self.scroll / self.max_scroll.max(1.0) * travel,
            rect.w,
            height,
        )
    }

    pub fn available(&self, target: &Target, modal: bool, popup: bool) -> bool {
        self.element(target).is_some_and(|entry| {
            entry.enabled
                && (entry.area == Area::Modal) == modal
                && (popup || entry.area != Area::Popup)
        })
    }

    pub fn tab_order(&self, modal: bool) -> Vec<Target> {
        self.elements
            .iter()
            .filter_map(|entry| {
                let target = entry.target.as_ref()?;
                (entry.enabled
                    && *target != Target::Scroll
                    && entry.area != Area::Popup
                    && (entry.area == Area::Modal) == modal)
                    .then(|| target.clone())
            })
            .collect()
    }

    pub fn tooltip_at(&self, x: f32, y: f32) -> Option<(R, String)> {
        self.elements.iter().rev().find_map(|entry| {
            let tooltip = entry.tooltip.as_ref()?;
            let rect = self.project(entry);
            (rect.contains(x, y) && (entry.area != Area::Body || self.viewport.contains(x, y)))
                .then(|| (rect, tooltip.clone()))
        })
    }

    pub fn hit(&self, x: f32, y: f32, modal: bool) -> Option<Target> {
        self.elements.iter().rev().find_map(|entry| {
            let target = entry.target.as_ref()?;
            (entry.enabled
                && (entry.area == Area::Modal) == modal
                && (entry.area != Area::Body || self.viewport.contains(x, y))
                && self.project(entry).contains(x, y))
            .then(|| target.clone())
        })
    }

    pub fn tree(&self, model: &Model, scale: f32) -> A11yTreeSnapshot {
        let mut root = Node::new(Role::Window);
        root.set_label(model.text("QuotaPacer 설정", "QuotaPacer Settings"));
        root.set_bounds(bounds(R::new(0.0, 0.0, WIDTH, self.height), scale));
        let mut scroll = Node::new(Role::ScrollView);
        scroll.set_label(model.text("설정", "Settings"));
        scroll.set_bounds(bounds(self.viewport, scale));
        let scroll_id = NodeId(2);
        let mut snapshot = A11yTreeSnapshot {
            tree: TreeUpdate {
                nodes: Vec::new(),
                tree: Some(TreeInfo::new(ROOT_NODE_ID)),
                tree_id: TreeId::ROOT,
                focus: ROOT_NODE_ID,
            },
            control_map: Default::default(),
        };
        let mut dialog: Option<usize> = None;
        let mut list: Option<usize> = None;
        let mut combo: Option<usize> = None;
        let mut groups: Vec<(usize, f32)> = Vec::new();
        for (index, entry) in self.elements.iter().enumerate() {
            let Some(role) = entry.role else { continue };
            if model.modal() != (entry.area == Area::Modal) {
                continue;
            }
            let id = NodeId(index as u64 + 3);
            let mut node = Node::new(role);
            let name = if entry.name.is_empty() {
                &entry.text
            } else {
                &entry.name
            };
            node.set_label(name.as_str());
            let rect = self.project(entry);
            let rect = if entry.area == Area::Body {
                let top = rect.y.clamp(self.viewport.y, self.viewport.bottom());
                let bottom = rect.bottom().clamp(self.viewport.y, self.viewport.bottom());
                R::new(rect.x, top, rect.w, bottom - top)
            } else {
                rect
            };
            node.set_bounds(bounds(rect, scale));
            if !entry.description.is_empty() {
                node.set_description(entry.description.as_str());
            } else if let Some(tooltip) = &entry.tooltip {
                node.set_description(tooltip.as_str());
            }
            if entry.live {
                node.set_live(Live::Polite);
            }
            if let Some(target) = &entry.target {
                snapshot
                    .control_map
                    .insert(id, ControlId::Settings(target.clone()));
                if entry.enabled {
                    node.add_action(Action::Focus);
                    node.add_action(Action::ScrollIntoView);
                    if let Visual::Slider(slider) = entry.visual {
                        node.add_action(Action::SetValue);
                        node.add_action(Action::Increment);
                        node.add_action(Action::Decrement);
                        node.set_min_numeric_value(slider.min);
                        node.set_max_numeric_value(slider.max);
                        node.set_numeric_value(slider.value);
                        node.set_numeric_value_step(slider.step);
                        node.set_value(entry.description.as_str());
                        node.set_orientation(if slider.vertical {
                            Orientation::Vertical
                        } else {
                            Orientation::Horizontal
                        });
                        if *target == Target::Scroll {
                            node.add_action(Action::ScrollUp);
                            node.add_action(Action::ScrollDown);
                        }
                    } else {
                        node.add_action(Action::Click);
                    }
                } else {
                    node.set_disabled();
                }
                if *target == Target::Language {
                    node.set_expanded(model.list.is_some());
                    node.set_has_popup(HasPopup::Listbox);
                    node.set_value(entry.text.as_str());
                    if entry.enabled {
                        node.add_action(if model.list.is_some() {
                            Action::Collapse
                        } else {
                            Action::Expand
                        });
                    }
                    combo = Some(snapshot.tree.nodes.len());
                }
                if model.focus.as_ref() == Some(target) && entry.enabled {
                    snapshot.tree.focus = id;
                }
            }
            if let Some(selected) = entry.selected {
                if role == Role::ListBoxOption {
                    node.set_selected(selected);
                } else {
                    node.set_toggled(if selected {
                        Toggled::True
                    } else {
                        Toggled::False
                    });
                }
            }
            let parent = match (entry.area, role) {
                (Area::Modal, Role::AlertDialog) => {
                    node.set_modal();
                    dialog = Some(snapshot.tree.nodes.len());
                    &mut root
                }
                (Area::Modal, _) => &mut snapshot.tree.nodes[dialog.unwrap()].1,
                (Area::Popup, Role::ListBox) => {
                    list = Some(snapshot.tree.nodes.len());
                    node.set_orientation(Orientation::Vertical);
                    let combo = &mut snapshot.tree.nodes[combo.unwrap()].1;
                    combo.set_controls([id]);
                    combo
                }
                (Area::Popup, _) => {
                    if matches!(entry.target, Some(Target::Option(option)) if model.list == Some(option))
                    {
                        snapshot.tree.nodes[combo.unwrap()]
                            .1
                            .set_active_descendant(id);
                    }
                    &mut snapshot.tree.nodes[list.unwrap()].1
                }
                (Area::Body, _) => {
                    while groups.last().is_some_and(|(_, end)| entry.rect.y >= *end) {
                        groups.pop();
                    }
                    let parent = groups.last().map(|(index, _)| *index);
                    if role == Role::Group {
                        groups.push((snapshot.tree.nodes.len(), entry.rect.bottom()));
                    }
                    match parent {
                        Some(index) => &mut snapshot.tree.nodes[index].1,
                        None => &mut scroll,
                    }
                }
                _ => &mut root,
            };
            parent.push_child(id);
            snapshot.tree.nodes.push((id, node));
        }
        if !model.modal() {
            let insert_at = usize::min(3, root.children().len());
            let mut children = root.children().to_vec();
            children.insert(insert_at, scroll_id);
            root.set_children(children);
            snapshot.tree.nodes.push((scroll_id, scroll));
        }
        snapshot.tree.nodes.push((ROOT_NODE_ID, root));
        snapshot
    }

    pub fn paint(&mut self, model: &Model, painter: &mut OverlayPainter, scale: f32) -> Pixmap {
        if model.modal() {
            self.layout_confirmation_dialog(painter, scale);
        }
        if let (Some(entry), Some((anchor, text))) = (self.elements.last_mut(), &model.tooltip) {
            if matches!(entry.visual, Visual::Tooltip) {
                let width = painter
                    .measure_text_width(text, TOOLTIP_SIZE, Weight::SEMIBOLD, scale)
                    .ceil()
                    .clamp(1.0, 300.0);
                let max_height = (self.height - (TOOLTIP_PAD_Y + 6.0) * 2.0).max(TOOLTIP_LINE);
                let height = painter.measure_wrapped_height(
                    text,
                    TOOLTIP_SIZE,
                    TOOLTIP_LINE,
                    Weight::SEMIBOLD,
                    width,
                    max_height,
                    scale,
                );
                let w = width + TOOLTIP_PAD_X * 2.0;
                let h = height + TOOLTIP_PAD_Y * 2.0;
                let x = (anchor.x + (anchor.w - w) / 2.0).clamp(6.0, WIDTH - w - 6.0);
                let below = anchor.bottom() + 5.0;
                let y = if below + h <= self.height - 6.0 {
                    below
                } else {
                    (anchor.y - h - 5.0).max(6.0)
                };
                entry.rect = R::new(x, y, w, h);
            }
        }
        let width = (WIDTH * scale).round() as u32;
        let height = (self.height * scale).round() as u32;
        let mut canvas = painter.ensure_pixmap(width, height);
        canvas.fill(color(SURFACE));
        // Paint body first, then cover its top and bottom with opaque chrome.
        // This keeps glyphs and tracks clipped without a second viewport buffer.
        for entry in self
            .elements
            .iter()
            .filter(|entry| entry.area == Area::Body)
        {
            let rect = self.project(entry);
            if rect.bottom() > self.viewport.y && rect.y < self.viewport.bottom() {
                self.draw(entry, rect, model, painter, &mut canvas, scale);
            }
        }
        for entry in self
            .elements
            .iter()
            .filter(|entry| entry.area != Area::Body)
        {
            self.draw(entry, entry.rect, model, painter, &mut canvas, scale);
        }
        canvas
    }

    fn draw(
        &self,
        entry: &Element,
        rect: R,
        model: &Model,
        painter: &mut OverlayPainter,
        canvas: &mut Pixmap,
        scale: f32,
    ) {
        let target = entry.target.as_ref();
        let focused = target.is_some() && target == model.ring_target();
        let hovered = target.is_some() && target == model.hover.as_ref();
        let active = target.is_some() && target == model.active.as_ref();
        match entry.visual {
            Visual::Box(fill, radius) => fill_rect(canvas, rect, fill, radius, scale),
            Visual::BorderedBox(fill, border, radius) => {
                fill_rect(canvas, rect, fill, radius, scale);
                stroke_outline(canvas, rect, border, radius, scale);
            }
            Visual::Card => {
                fill_rect(canvas, rect, [255, 255, 255, 9], 14.0, scale);
                stroke_outline(canvas, rect, CARD_BORDER, 14.0, scale);
            }
            Visual::Icon(provider) => painter.draw_provider_icon(
                canvas,
                provider,
                rect.x,
                rect.y,
                rect.w,
                TEXT_1,
                Transform::from_scale(scale, scale),
            ),
            Visual::Text(size, ink, bold) => {
                let weight = if bold { Weight::BOLD } else { Weight::SEMIBOLD };
                if rect.h > size * 2.1 {
                    painter.draw_text_wrapped(
                        canvas,
                        &entry.text,
                        rect.x,
                        rect.y,
                        size,
                        size * 1.33,
                        weight,
                        ink,
                        rect.w,
                        rect.h,
                        scale,
                    );
                } else {
                    let offset = if entry.centered || entry.right_aligned {
                        let width = painter.measure_text_width(&entry.text, size, weight, scale);
                        let spare = (rect.w - width).max(0.0);
                        if entry.centered {
                            spare / 2.0
                        } else {
                            spare
                        }
                    } else {
                        0.0
                    };
                    painter.draw_text_clipped(
                        canvas,
                        &entry.text,
                        rect.x + offset,
                        rect.y,
                        size,
                        weight,
                        ink,
                        rect.w,
                        scale,
                    );
                }
            }
            Visual::DialogDescription => painter.draw_text_wrapped(
                canvas,
                &entry.text,
                rect.x,
                rect.y,
                DIALOG_COPY_SIZE,
                DIALOG_COPY_LINE,
                Weight::SEMIBOLD,
                TEXT_2,
                rect.w,
                rect.h,
                scale,
            ),
            Visual::Tooltip => {
                fill_rect(canvas, rect, SURFACE_3, 5.0, scale);
                stroke_outline(canvas, rect, CONTROL_BORDER, 5.0, scale);
                painter.draw_text_wrapped(
                    canvas,
                    &entry.text,
                    rect.x + TOOLTIP_PAD_X,
                    rect.y + TOOLTIP_PAD_Y,
                    TOOLTIP_SIZE,
                    TOOLTIP_LINE,
                    Weight::SEMIBOLD,
                    TEXT_1,
                    rect.w - TOOLTIP_PAD_X * 2.0,
                    rect.h - TOOLTIP_PAD_Y * 2.0,
                    scale,
                );
            }
            Visual::TooltipArrow => {
                let mut path = tiny_skia::PathBuilder::new();
                path.move_to(rect.x, rect.y);
                path.line_to(rect.right(), rect.y);
                path.line_to(rect.x + rect.w / 2.0, rect.bottom());
                path.close();
                let mut paint = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                paint.set_color(color(SAFE));
                if let Some(path) = path.finish() {
                    canvas.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        Transform::from_scale(scale, scale),
                        None,
                    );
                }
            }
            Visual::Button(style) => {
                let opacity = if entry.enabled {
                    1.0
                } else if matches!(style, Button::Scope { locked: true, .. }) {
                    0.72
                } else if matches!(style, Button::Detected | Button::Scope { .. })
                    || matches!(target, Some(Target::Language | Target::Preset(_)))
                {
                    0.55
                } else {
                    0.45
                };
                let (fill, ink, outline, radius) = match style {
                    Button::Primary => {
                        let fill = if active {
                            [0x5f, 0xd7, 0x9a, 255]
                        } else if hovered {
                            [0x8a, 0xef, 0xbc, 255]
                        } else {
                            SAFE
                        };
                        (fill, PRIMARY_INK, None, 8.0)
                    }
                    Button::Danger => ([255, 107, 110, 26], [255, 157, 162, 255], None, 8.0),
                    Button::Close => {
                        let alpha = if active {
                            33
                        } else if hovered {
                            20
                        } else {
                            0
                        };
                        (
                            [255, 255, 255, alpha],
                            if hovered { TEXT_1 } else { TEXT_2 },
                            None,
                            15.0,
                        )
                    }
                    Button::Detected => (
                        [95, 224, 166, if hovered { 51 } else { 31 }],
                        SAFE,
                        Some([95, 224, 166, 89]),
                        rect.h / 2.0,
                    ),
                    Button::Scope { .. } if entry.selected == Some(true) => {
                        ([95, 224, 166, 41], SELECTED_INK, Some(SAFE_STRONG), 8.0)
                    }
                    Button::Scope { .. } if hovered && entry.enabled => {
                        (CONTROL_HOVER, TEXT_1, Some(CONTROL_BORDER_HOVER), 8.0)
                    }
                    Button::Scope { .. } => (CONTROL, TEXT_2, Some(CONTROL_BORDER), 8.0),
                    _ if matches!(target, Some(Target::Option(_))) => {
                        let fill = if matches!(style, Button::Selected) {
                            [95, 224, 166, 46]
                        } else {
                            [0; 4]
                        };
                        let ink = if entry.selected == Some(true) {
                            SELECTED_INK
                        } else if matches!(style, Button::Selected) {
                            [238, 251, 244, 255]
                        } else {
                            [199, 205, 213, 255]
                        };
                        (fill, ink, None, 7.0)
                    }
                    _ if target == Some(&Target::Language) => {
                        if hovered || model.list.is_some() {
                            (CONTROL_HOVER, TEXT_1, Some(CONTROL_BORDER_HOVER), 8.0)
                        } else {
                            (CONTROL, TEXT_1, Some(CONTROL_BORDER), 8.0)
                        }
                    }
                    _ if matches!(target, Some(Target::Preset(_))) && (hovered || active) => (
                        if active { SURFACE } else { CONTROL_HOVER },
                        [213, 219, 226, 255],
                        Some(CONTROL_BORDER_HOVER),
                        8.0,
                    ),
                    Button::Selected => ([95, 224, 166, 41], SELECTED_INK, Some(SAFE_STRONG), 8.0),
                    _ if matches!(target, Some(Target::Preset(_))) => {
                        (CONTROL, [178, 186, 196, 255], Some(CONTROL_BORDER), 8.0)
                    }
                    Button::Normal | Button::Compact => {
                        let alpha = if active {
                            33
                        } else if hovered {
                            20
                        } else {
                            15
                        };
                        ([255, 255, 255, alpha], TEXT_1, None, 8.0)
                    }
                };
                fill_rect(canvas, rect, dim(fill, opacity), radius, scale);
                if let Some(outline) = outline {
                    stroke_outline(canvas, rect, dim(outline, opacity), radius, scale);
                }
                let ink = if matches!(style, Button::Primary) && !entry.enabled {
                    PRIMARY_INK
                } else {
                    dim(ink, opacity)
                };
                let display = entry.text.as_str();
                if matches!(style, Button::Close) {
                    let x = rect.x + rect.w / 2.0;
                    let y = rect.y + rect.h / 2.0;
                    draw_mark(
                        canvas,
                        &[
                            [(x - 4.0, y - 4.0), (x + 4.0, y + 4.0)],
                            [(x - 4.0, y + 4.0), (x + 4.0, y - 4.0)],
                        ],
                        ink,
                        scale,
                    );
                    painter_focus(painter, canvas, rect, scale, focused);
                    return;
                }
                if let Button::Scope { observed, .. } = style {
                    let selected = entry.selected == Some(true);
                    let x = rect.x + 9.0;
                    let y = rect.y + (rect.h - 14.0) / 2.0;
                    let check = R::new(x, y, 14.0, 14.0);
                    if selected {
                        fill_rect(canvas, check, dim(SAFE, opacity), 4.0, scale);
                        draw_mark(
                            canvas,
                            &[
                                [(x + 3.5, y + 7.0), (x + 6.0, y + 9.5)],
                                [(x + 6.0, y + 9.5), (x + 10.5, y + 4.5)],
                            ],
                            dim(PRIMARY_INK, opacity),
                            scale,
                        );
                    } else {
                        stroke_outline(
                            canvas,
                            check,
                            dim(CONTROL_BORDER_HOVER, opacity),
                            4.0,
                            scale,
                        );
                    }
                    let note = model.text("미관측", "Not observed");
                    let note_width = if observed {
                        0.0
                    } else {
                        painter.measure_text_width(note, 10.0, Weight::SEMIBOLD, scale) + 6.0
                    };
                    let text_width = painter.draw_text_clipped(
                        canvas,
                        display,
                        x + 20.0,
                        rect.y + (rect.h - 15.0) / 2.0,
                        12.0,
                        Weight::SEMIBOLD,
                        ink,
                        rect.w - 39.0 - note_width,
                        scale,
                    );
                    if !observed {
                        painter.draw_text(
                            canvas,
                            note,
                            x + 26.0 + text_width,
                            rect.y + (rect.h - 12.5) / 2.0,
                            10.0,
                            Weight::SEMIBOLD,
                            dim(TEXT_2, opacity),
                            scale,
                        );
                    }
                    painter_focus(painter, canvas, rect, scale, focused);
                    return;
                }
                if target == Some(&Target::Language) {
                    let x = rect.right() - 17.0;
                    let y = rect.y + rect.h / 2.0;
                    let sign = if model.list.is_some() { -1.0 } else { 1.0 };
                    draw_mark(
                        canvas,
                        &[
                            [(x - 5.0, y - sign * 2.5), (x, y + sign * 2.5)],
                            [(x, y + sign * 2.5), (x + 5.0, y - sign * 2.5)],
                        ],
                        ink,
                        scale,
                    );
                }
                if matches!(target, Some(Target::Option(_))) && entry.selected == Some(true) {
                    let x = rect.right() - 13.0;
                    let y = rect.y + rect.h / 2.0;
                    draw_mark(
                        canvas,
                        &[
                            [(x - 5.0, y), (x - 2.0, y + 3.0)],
                            [(x - 2.0, y + 3.0), (x + 4.0, y - 4.0)],
                        ],
                        SAFE,
                        scale,
                    );
                }
                let is_language = matches!(target, Some(Target::Language | Target::Option(_)));
                let size = if is_language {
                    16.0
                } else if matches!(style, Button::Compact | Button::Detected) {
                    11.0
                } else {
                    12.0
                };
                let weight = if matches!(target, Some(Target::Preset(_) | Target::Language))
                    || (is_language && entry.selected != Some(true))
                {
                    Weight::SEMIBOLD
                } else {
                    Weight::BOLD
                };
                let text_space = if is_language {
                    rect.w - 36.0
                } else {
                    rect.w - 10.0
                };
                let width = painter
                    .measure_text_width(display, size, weight, scale)
                    .min(text_space);
                painter.draw_text_clipped(
                    canvas,
                    display,
                    if is_language {
                        rect.x
                            + if target == Some(&Target::Language) {
                                12.0
                            } else {
                                9.0
                            }
                    } else {
                        rect.x + (rect.w - width) / 2.0
                    },
                    rect.y + (rect.h - size * 1.25) / 2.0,
                    size,
                    weight,
                    ink,
                    width + 1.0,
                    scale,
                );
            }
            Visual::Switch(checked) => {
                let opacity = if entry.enabled { 1.0 } else { 0.55 };
                fill_rect(
                    canvas,
                    rect,
                    dim(if checked { SAFE_STRONG } else { TRACK }, opacity),
                    12.0,
                    scale,
                );
                let x = if checked {
                    rect.right() - 21.0
                } else {
                    rect.x + 3.0
                };
                fill_rect(
                    canvas,
                    R::new(x, rect.y + 3.0, 18.0, 18.0),
                    dim(TEXT_1, opacity),
                    9.0,
                    scale,
                );
            }
            Visual::Slider(_) if target == Some(&Target::Scroll) => {
                let thumb = self.scroll_thumb(rect);
                fill_rect(
                    canvas,
                    R::new(thumb.x + 2.0, thumb.y, 4.0, thumb.h),
                    if hovered {
                        [80, 88, 102, 255]
                    } else {
                        [58, 65, 76, 255]
                    },
                    3.0,
                    scale,
                );
            }
            Visual::Slider(slider) => {
                let opacity = if entry.enabled { 1.0 } else { 0.55 };
                let fraction = slider.fraction().clamp(0.0, 1.0);
                let center_x = rect.x + rect.w / 2.0;
                let center_y = rect.y + rect.h / 2.0;
                let (track, progress, thumb_x, thumb_y) = if slider.vertical {
                    for tick in 0..=10 {
                        let y = rect.y
                            + THUMB_RADIUS
                            + (rect.h - THUMB_RADIUS * 2.0) * tick as f32 / 10.0;
                        fill_rect(
                            canvas,
                            R::new(center_x - 13.0, y - 0.5, 26.0, 1.0),
                            CONTROL_BORDER,
                            0.0,
                            scale,
                        );
                    }
                    let filled = rect.h * fraction;
                    (
                        R::new(center_x - 3.0, rect.y, 6.0, rect.h),
                        R::new(center_x - 3.0, rect.bottom() - filled, 6.0, filled),
                        center_x,
                        rect.bottom() - THUMB_RADIUS - (rect.h - THUMB_RADIUS * 2.0) * fraction,
                    )
                } else {
                    (
                        R::new(rect.x, center_y - 3.0, rect.w, 6.0),
                        R::new(rect.x, center_y - 3.0, rect.w * fraction, 6.0),
                        rect.x + THUMB_RADIUS + (rect.w - THUMB_RADIUS * 2.0) * fraction,
                        center_y,
                    )
                };
                fill_rect(canvas, track, dim(TRACK, opacity), 3.0, scale);
                fill_rect(canvas, progress, dim(SAFE_STRONG, opacity), 3.0, scale);
                stroke_outline(canvas, track, dim(HAIRLINE, opacity), 3.0, scale);
                let highlighted = entry.enabled && (hovered || active);
                let border = if highlighted { SAFE } else { SAFE_STRONG };
                let center = if highlighted {
                    [0xf0, 0xff, 0xf7, 255]
                } else {
                    [0xd9, 0xf8, 0xe8, 255]
                };
                fill_rect(
                    canvas,
                    R::new(thumb_x - 10.0, thumb_y - 8.0, 20.0, 20.0),
                    dim([0, 0, 0, 72], opacity),
                    10.0,
                    scale,
                );
                fill_rect(
                    canvas,
                    R::new(thumb_x - THUMB_RADIUS, thumb_y - THUMB_RADIUS, 18.0, 18.0),
                    dim(border, opacity),
                    THUMB_RADIUS,
                    scale,
                );
                fill_rect(
                    canvas,
                    R::new(thumb_x - 6.0, thumb_y - 6.0, 12.0, 12.0),
                    dim(center, opacity),
                    6.0,
                    scale,
                );
            }
        }
        painter_focus(painter, canvas, rect, scale, focused);
    }
}

fn dim(mut color: [u8; 4], opacity: f32) -> [u8; 4] {
    color[3] = (f32::from(color[3]) * opacity).round() as u8;
    color
}

fn painter_focus(
    painter: &OverlayPainter,
    canvas: &mut Pixmap,
    rect: R,
    scale: f32,
    focused: bool,
) {
    if focused {
        painter.draw_focus_ring(canvas, rect, 8.0, Transform::from_scale(scale, scale));
    }
}

fn draw_mark(canvas: &mut Pixmap, lines: &[[(f32, f32); 2]], ink: [u8; 4], scale: f32) {
    use tiny_skia::{LineCap, PathBuilder, Stroke};
    let mut path = PathBuilder::new();
    for [(x0, y0), (x1, y1)] in lines {
        path.move_to(*x0, *y0);
        path.line_to(*x1, *y1);
    }
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color(ink));
    if let Some(path) = path.finish() {
        canvas.stroke_path(
            &path,
            &paint,
            &Stroke {
                width: 1.65,
                line_cap: LineCap::Round,
                ..Stroke::default()
            },
            Transform::from_scale(scale, scale),
            None,
        );
    }
}

fn bounds(rect: R, scale: f32) -> Rect {
    Rect {
        x0: (rect.x * scale).into(),
        y0: (rect.y * scale).into(),
        x1: (rect.right() * scale).into(),
        y1: (rect.bottom() * scale).into(),
    }
}

fn color(rgba: [u8; 4]) -> Color {
    Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3])
}

fn stroke_outline(canvas: &mut Pixmap, rect: R, rgba: [u8; 4], radius: f32, scale: f32) {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color(rgba));
    let path = rounded_rect_path(
        rect.x + 0.5,
        rect.y + 0.5,
        rect.w - 1.0,
        rect.h - 1.0,
        radius - 0.5,
    );
    canvas.stroke_path(
        &path,
        &paint,
        &tiny_skia::Stroke {
            width: 1.0,
            ..Default::default()
        },
        Transform::from_scale(scale, scale),
        None,
    );
}

fn fill_rect(canvas: &mut Pixmap, rect: R, rgba: [u8; 4], r: f32, scale: f32) {
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color(rgba));
    let path = rounded_rect_path(
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        r.min(rect.w / 2.0).min(rect.h / 2.0),
    );
    canvas.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::from_scale(scale, scale),
        None,
    );
}

pub fn preset_labels(language: Language) -> [&'static str; 4] {
    match language {
        Language::Ko => ["균등 배분", "평일 중심", "평일 전용", "주말 중심"],
        Language::En => [
            "Even",
            "Weekday focused",
            "Weekdays only",
            "Weekend focused",
        ],
    }
}

pub fn day_names(language: Language) -> [&'static str; 7] {
    match language {
        Language::Ko => [
            "월요일",
            "화요일",
            "수요일",
            "목요일",
            "금요일",
            "토요일",
            "일요일",
        ],
        Language::En => [
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ],
    }
}

pub fn weight_label(language: Language, weight: u8) -> &'static str {
    let (ko, en) = match weight {
        0 => ("사용 안 함", "Off"),
        1..=2 => ("매우 낮음", "Very low"),
        3..=4 => ("낮음", "Low"),
        5 => ("보통", "Medium"),
        6..=8 => ("높음", "High"),
        _ => ("매우 높음", "Very high"),
    };
    match language {
        Language::Ko => ko,
        Language::En => en,
    }
}
