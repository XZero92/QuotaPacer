mod services;

use super::model::{
    allocations, percentage, Model, Section, Target, LANGUAGES, LANGUAGE_LABELS, PRESETS,
};
use crate::native_overlay::a11y::{A11yTreeSnapshot, ROOT_NODE_ID};
use crate::native_overlay::layout::{ControlId, LogicalRect as R};
use crate::native_overlay::painter::{
    rounded_rect_path, OverlayPainter, DANGER, DANGER_SOFT, HAIRLINE, SAFE, SAFE_TINT, SURFACE,
    SURFACE_2, SURFACE_3, TEXT_1, TEXT_2, TEXT_3, TRACK,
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
}

enum Visual {
    Box([u8; 4], f32),
    Card,
    Text(f32, [u8; 4], bool),
    Button(Button),
    Switch(bool),
    Slider(Slider),
    Icon(ProviderId),
}

#[derive(Clone, Copy)]
pub enum Button {
    Normal,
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
        let mut entry = Element::new(
            Area::Body,
            R::new(437.0, y, 44.0, 24.0),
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
        let plan = frame.display(model, frame.viewport.y + 2.0);
        let opacity = frame.weekly_plan(model, plan);
        let services = frame.opacity(model, opacity);
        let end = frame.services(model, services);
        frame.max_scroll = (end + 2.0 - frame.viewport.bottom()).max(0.0);
        if let Some(section) = model.section.take() {
            let top = match section {
                Section::Plan => plan,
                Section::Services => services,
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
        } else if let Some((path, action)) = &model.pending_profile {
            frame.status_dialog(model, path, *action);
        } else if model.list.is_none() {
            if let Some((anchor, text)) = &model.tooltip {
                let w = 420.0;
                let h = if text.chars().count() > 100 {
                    82.0
                } else {
                    37.0
                };
                let x = anchor.x.clamp(8.0, WIDTH - w - 8.0);
                let y = if anchor.bottom() + h + 6.0 < height - 6.0 {
                    anchor.bottom() + 6.0
                } else {
                    (anchor.y - h - 6.0).max(7.0)
                };
                frame.box_at(Area::Chrome, R::new(x, y, w, h), SURFACE_3, 8.0);
                frame.text(
                    Area::Chrome,
                    R::new(x + 9.0, y + 6.0, w - 18.0, h - 12.0),
                    text,
                    11.0,
                    TEXT_1,
                    false,
                );
                frame.elements.last_mut().unwrap().role = Some(Role::Tooltip);
            }
        }
        frame
    }

    fn header(&mut self, model: &Model) {
        self.box_at(Area::Chrome, R::new(0.0, 0.0, WIDTH, HEADER), SURFACE, 0.0);
        self.box_at(
            Area::Chrome,
            R::new(0.0, HEADER - 1.0, WIDTH, 1.0),
            HAIRLINE,
            0.0,
        );
        self.text(
            Area::Chrome,
            R::new(20.0, 15.0, 150.0, 16.0),
            "QUOTAPACER",
            11.0,
            SAFE,
            true,
        );
        self.text(
            Area::Chrome,
            R::new(20.0, 32.0, 440.0, 25.0),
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
        close.tooltip = Some(close.name.clone());
    }

    fn footer(&mut self, model: &Model) {
        let y = self.height - FOOTER;
        self.box_at(Area::Chrome, R::new(0.0, y, WIDTH, FOOTER), SURFACE, 0.0);
        self.box_at(Area::Chrome, R::new(0.0, y, WIDTH, 1.0), HAIRLINE, 0.0);
        self.status(
            Area::Chrome,
            R::new(20.0, y + 10.0, 373.0, 40.0),
            &model.message,
        );
        self.button(
            Area::Chrome,
            R::new(424.0, y + 11.0, 76.0, 30.0),
            Target::Save,
            model.text("저장", "Save"),
            model.ready() && model.dirty(),
            Button::Primary,
        );
    }

    fn heading(&mut self, y: f32, label: &str) {
        self.text(
            Area::Body,
            R::new(INNER, y, CARD - 32.0, 22.0),
            label,
            15.0,
            TEXT_1,
            true,
        );
        self.elements.last_mut().unwrap().role = Some(Role::Heading);
    }

    fn display(&mut self, model: &Model, y: f32) -> f32 {
        let language = model.text("언어", "Language");
        self.panel(Area::Body, R::new(LEFT, y, CARD, 72.0), language);
        self.heading(y + 14.0, language);
        self.describe(
            Area::Body,
            INNER,
            y + 36.0,
            304.0,
            model.text(
                "오버레이, 메뉴와 알림에 사용할 언어입니다.",
                "Used for the overlay, menus, and notifications.",
            ),
        );
        self.button(
            Area::Body,
            R::new(341.0, y + 18.0, 142.0, 36.0),
            Target::Language,
            model.text("한국어", "English"),
            model.ready(),
            Button::Normal,
        );
        let entry = self.elements.last_mut().unwrap();
        entry.role = Some(Role::ComboBox);
        entry.name = model.text("표시 언어", "Display language").into();

        let y = y + 84.0;
        let launch = model.text("로그인 시 자동 실행", "Launch at login");
        self.panel(Area::Body, R::new(LEFT, y, CARD, 82.0), launch);
        self.heading(y + 14.0, launch);
        self.describe(
            Area::Body,
            INNER,
            y + 36.0,
            396.0,
            model.text(
                "시스템에 로그인하면 QuotaPacer와 오버레이를 자동으로 시작합니다.",
                "Automatically starts QuotaPacer and its overlay when you sign in to the system.",
            ),
        );
        self.switch(
            y + 25.0,
            Target::Launch,
            model.text("로그인 시 자동 실행 사용", "Launch QuotaPacer at login"),
            model.launch,
            model.ready(),
        );
        y + 94.0
    }

    fn language_list(&mut self, model: &Model, index: usize) {
        let Some(trigger) = self.element(&Target::Language) else {
            return;
        };
        let anchor = self.project(trigger);
        let y = if anchor.bottom() + 77.0 < self.viewport.bottom() {
            anchor.bottom() + 4.0
        } else {
            anchor.y - 76.0
        };
        let mut list = Element::new(
            Area::Popup,
            R::new(anchor.x, y, anchor.w, 72.0),
            Visual::Box(SURFACE_3, 8.0),
        );
        list.role = Some(Role::ListBox);
        list.name = model
            .text("표시 언어 선택", "Select display language")
            .into();
        self.elements.push(list);
        for (option, label) in LANGUAGE_LABELS.into_iter().enumerate() {
            self.button(
                Area::Popup,
                R::new(
                    anchor.x + 3.0,
                    y + 3.0 + option as f32 * 33.0,
                    anchor.w - 6.0,
                    31.0,
                ),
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
        self.panel(Area::Body, R::new(LEFT, y, CARD, 440.0), title);
        self.heading(y + 14.0, title);
        self.text(
            Area::Body,
            R::new(393.0, y + 16.0, 87.0, 19.0),
            model.text("합계 100.0%", "Total 100.0%"),
            12.0,
            SAFE,
            true,
        );
        self.describe(
            Area::Body,
            INNER,
            y + 36.0,
            CARD - 32.0,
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
            R::new(INNER, y + 66.0, CARD - 32.0, 12.0),
            Visual::Box(TRACK, 4.0),
        );
        allocation.name = format!(
            "{}, {share_description}",
            model.text("요일별 계산 배분", "Calculated daily allocation")
        );
        allocation.role = Some(Role::Image);
        self.elements.push(allocation);
        let mut x = INNER;
        for (index, share) in shares.into_iter().enumerate() {
            let width = f32::from(share) * (CARD - 32.0) / 1000.0;
            if width >= 1.0 {
                let fill = match index {
                    5 | 6 => [0xd6, 0xa1, 0x58, 255],
                    i if i % 2 == 0 => [0x3f, 0xbf, 0x86, 255],
                    _ => [0x66, 0xc1, 0x8f, 255],
                };
                self.box_at(
                    Area::Body,
                    R::new(x, y + 66.0, width - 1.0, 12.0),
                    fill,
                    2.0,
                );
            }
            x += width;
        }
        let widths = match model.draft.language {
            Language::Ko => [63.0, 63.0, 63.0],
            Language::En => [49.0, 108.0, 113.0],
        };
        let mut preset_x = INNER;
        for (index, label) in preset_labels(model.draft.language).into_iter().enumerate() {
            let selected = weights == PRESETS[index];
            self.button(
                Area::Body,
                R::new(preset_x, y + 92.0, widths[index], 28.0),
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
        self.box_at(
            Area::Body,
            R::new(INNER, y + 131.0, CARD - 34.0, 263.0),
            SURFACE_2,
            10.0,
        );
        self.text(
            Area::Body,
            R::new(INNER + 8.0, y + 136.0, 219.0, 19.0),
            model.text("요일별 사용 강도", "Daily usage intensity"),
            13.0,
            TEXT_1,
            true,
        );
        self.text(
            Area::Body,
            R::new(INNER + 240.0, y + 137.0, 198.0, 17.0),
            model.text(
                "막대는 자동으로 움직이지 않습니다",
                "Bars do not move automatically",
            ),
            11.0,
            TEXT_2,
            false,
        );
        let short_days = match model.draft.language {
            Language::Ko => ["월", "화", "수", "목", "금", "토", "일"],
            Language::En => ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"],
        };
        for index in 0..7 {
            let x = INNER + 9.0 + index as f32 * 63.0;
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
                R::new(x, y + 161.0, 48.0, 14.0),
                label,
                10.0,
                SAFE,
                false,
            );
            self.elements.last_mut().unwrap().centered = true;
            self.slider_at(
                Area::Body,
                R::new(x, y + 181.0, 48.0, 152.0),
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
                R::new(x, y + 336.0, 48.0, 15.0),
                short_days[index],
                11.0,
                TEXT_1,
                true,
            );
            self.elements.last_mut().unwrap().centered = true;
            self.text(
                Area::Body,
                R::new(x, y + 352.0, 48.0, 15.0),
                share,
                11.0,
                SAFE,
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
        let help_rect = R::new(INNER, y + 370.0, CARD - 32.0, 30.0);
        self.weight_help = Some(help_rect);
        self.status(Area::Body, help_rect, help);
        self.describe(
            Area::Body,
            INNER,
            y + 399.0,
            CARD - 32.0,
            model.text(
                "각 요일은 주간 제한 창의 초기화 시각부터 시작되는 24시간 구간입니다.",
                "Each day is a 24-hour segment beginning at the weekly limit's reset time.",
            ),
        );
        y + 452.0
    }

    fn opacity(&mut self, model: &Model, y: f32) -> f32 {
        let title = model.text("오버레이 투명도", "Overlay opacity");
        self.panel(Area::Body, R::new(LEFT, y, CARD, 108.0), title);
        self.heading(y + 14.0, title);
        self.describe(
            Area::Body,
            INNER,
            y + 36.0,
            CARD - 32.0,
            model.text(
                "낮을수록 배경이 더 많이 비칩니다. 최소 40%입니다.",
                "Lower values reveal more of the background. The minimum is 40%.",
            ),
        );
        let opacity = model.draft.overlay_opacity;
        let width = CARD - 48.0;
        self.slider_at(
            Area::Body,
            R::new(INNER + 8.0, y + 69.0, width, 23.0),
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
        if model.active == Some(Target::Opacity) || model.opacity_tooltip_until.is_some() {
            let x = INNER + 8.0 + width * (f32::from(opacity) - 40.0) / 60.0;
            self.box_at(
                Area::Body,
                R::new(x - 19.0, y + 46.0, 38.0, 22.0),
                SURFACE_3,
                6.0,
            );
            self.text(
                Area::Body,
                R::new(x - 13.0, y + 50.0, 33.0, 15.0),
                format!("{opacity}%"),
                11.0,
                TEXT_1,
                true,
            );
        }
        y + 120.0
    }

    fn close_dialog(&mut self, model: &Model) {
        self.box_at(
            Area::Modal,
            R::new(0.0, 0.0, WIDTH, self.height),
            [0, 0, 0, 156],
            0.0,
        );
        let title = model.text("변경사항을 저장할까요?", "Save your changes?");
        let description = model.text(
            "저장하지 않으면 오버레이 미리보기를 포함한 변경사항이 사라집니다.",
            "Unsaved changes, including the overlay preview, will be lost.",
        );
        let center = self.height / 2.0;
        self.panel(
            Area::Modal,
            R::new(62.0, center - 78.0, 396.0, 156.0),
            title,
        );
        let dialog = self.elements.last_mut().unwrap();
        dialog.role = Some(Role::AlertDialog);
        dialog.description = description.into();
        self.text(
            Area::Modal,
            R::new(80.0, center - 60.0, 360.0, 24.0),
            title,
            16.0,
            TEXT_1,
            true,
        );
        self.describe(Area::Modal, 80.0, center - 28.0, 360.0, description);
        for (offset, width, target, label, style) in [
            (
                0.0,
                74.0,
                Target::SaveAndClose,
                model.text("저장", "Save"),
                Button::Primary,
            ),
            (
                82.0,
                125.0,
                Target::Discard,
                model.text("변경사항 폐기", "Discard changes"),
                Button::Danger,
            ),
            (
                215.0,
                112.0,
                Target::KeepEditing,
                model.text("계속 편집", "Keep editing"),
                Button::Normal,
            ),
        ] {
            self.button(
                Area::Modal,
                R::new(80.0 + offset, center + 23.0, width, 34.0),
                target,
                label,
                !model.saving,
                style,
            );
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

    pub fn paint(&self, model: &Model, painter: &mut OverlayPainter, scale: f32) -> Pixmap {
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
        let focused = target.is_some() && target == model.focus.as_ref();
        let hovered = target.is_some() && target == model.hover.as_ref();
        match entry.visual {
            Visual::Box(fill, radius) => fill_rect(canvas, rect, fill, radius, scale),
            Visual::Card => {
                fill_rect(canvas, rect, [0x18, 0x1a, 0x1e, 255], 14.0, scale);
                stroke_outline(canvas, rect, [255, 255, 255, 23], 14.0, scale);
            }
            Visual::Icon(provider) => painter.draw_provider_icon(
                canvas,
                provider,
                rect.x,
                rect.y,
                rect.w,
                TEXT_2,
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
                    let offset = if entry.centered {
                        let width = painter.measure_text_width(&entry.text, size, weight, scale);
                        (rect.w - width).max(0.0) / 2.0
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
            Visual::Button(style) => {
                let (fill, ink) = match style {
                    Button::Primary if entry.enabled => (SAFE, SURFACE),
                    Button::Primary => ([0x31, 0x6c, 0x57, 255], SURFACE),
                    Button::Danger => (DANGER_SOFT, DANGER),
                    Button::Selected => (SAFE_TINT, SAFE),
                    Button::Close if !hovered => (SURFACE, TEXT_2),
                    _ => (SURFACE_3, if entry.enabled { TEXT_1 } else { TEXT_3 }),
                };
                fill_rect(
                    canvas,
                    rect,
                    if hovered && entry.enabled && matches!(style, Button::Normal | Button::Close) {
                        TRACK
                    } else {
                        fill
                    },
                    8.0,
                    scale,
                );
                if !matches!(style, Button::Close | Button::Primary) {
                    let outline = if matches!(style, Button::Selected) {
                        [0x61, 0xa9, 0x85, 190]
                    } else {
                        [0x35, 0x3a, 0x46, 255]
                    };
                    stroke_outline(canvas, rect, outline, 8.0, scale);
                }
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
                if target == Some(&Target::Language) {
                    let x = rect.right() - 17.0;
                    let y = rect.y + rect.h / 2.0;
                    let sign = if model.list.is_some() { -1.0 } else { 1.0 };
                    draw_mark(
                        canvas,
                        &[
                            [(x - 4.0, y - sign * 2.0), (x, y + sign * 2.0)],
                            [(x, y + sign * 2.0), (x + 4.0, y - sign * 2.0)],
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
                let size = if target == Some(&Target::Language) {
                    14.0
                } else {
                    12.0
                };
                let width = painter
                    .measure_text_width(display, size, Weight::SEMIBOLD, scale)
                    .min(rect.w - 10.0);
                painter.draw_text_clipped(
                    canvas,
                    display,
                    if target == Some(&Target::Language)
                        || matches!(target, Some(Target::Option(_)))
                    {
                        rect.x + 11.0
                    } else {
                        rect.x + (rect.w - width) / 2.0
                    },
                    rect.y + (rect.h - size * 1.25) / 2.0,
                    size,
                    Weight::SEMIBOLD,
                    ink,
                    width + 1.0,
                    scale,
                );
            }
            Visual::Switch(checked) => {
                fill_rect(
                    canvas,
                    rect,
                    if checked && entry.enabled {
                        SAFE
                    } else {
                        TRACK
                    },
                    11.0,
                    scale,
                );
                let x = if checked {
                    rect.right() - 19.0
                } else {
                    rect.x + 3.0
                };
                fill_rect(
                    canvas,
                    R::new(x - 1.0, rect.y + 3.0, 18.0, 18.0),
                    if checked {
                        [255; 4]
                    } else {
                        [0x96, 0x9a, 0xa1, 255]
                    },
                    9.0,
                    scale,
                );
            }
            Visual::Slider(_) if target == Some(&Target::Scroll) => {
                fill_rect(
                    canvas,
                    self.scroll_thumb(rect),
                    if hovered { TEXT_3 } else { TRACK },
                    4.0,
                    scale,
                );
            }
            Visual::Slider(slider) => {
                let ink = if entry.enabled { SAFE } else { TEXT_3 };
                if slider.vertical {
                    let track_width = 30.0;
                    let x = rect.x + (rect.w - track_width) / 2.0;
                    let track = R::new(x, rect.y, track_width, rect.h);
                    fill_rect(canvas, track, TRACK, 15.0, scale);
                    stroke_outline(canvas, track, [0x35, 0x3a, 0x46, 255], 15.0, scale);
                    let filled = slider.fraction() * rect.h;
                    let thumb = rect.bottom() - filled;
                    let filled_ink = if entry.enabled {
                        [0x3c, 0xb8, 0x7b, 255]
                    } else {
                        TEXT_3
                    };
                    if filled >= 29.0 {
                        fill_rect(
                            canvas,
                            R::new(x + 0.5, thumb, track_width - 1.0, filled - 14.0),
                            filled_ink,
                            0.0,
                            scale,
                        );
                        fill_rect(
                            canvas,
                            R::new(x + 0.5, rect.bottom() - 29.0, track_width - 1.0, 29.0),
                            filled_ink,
                            14.5,
                            scale,
                        );
                    } else if filled > 0.0 {
                        fill_rect(
                            canvas,
                            R::new(x + 0.5, thumb, track_width - 1.0, filled),
                            filled_ink,
                            6.0,
                            scale,
                        );
                    }
                    let center = x + track_width / 2.0;
                    let thumb = thumb.clamp(rect.y + 9.0, rect.bottom() - 9.0);
                    fill_rect(
                        canvas,
                        R::new(center - 9.0, thumb - 9.0, 18.0, 18.0),
                        ink,
                        9.0,
                        scale,
                    );
                    fill_rect(
                        canvas,
                        R::new(center - 6.0, thumb - 6.0, 12.0, 12.0),
                        [0xd9, 0xf8, 0xe8, 255],
                        6.0,
                        scale,
                    );
                } else {
                    let y = rect.y + (rect.h - 6.0) / 2.0;
                    let filled = rect.w * slider.fraction();
                    fill_rect(canvas, R::new(rect.x, y, rect.w, 6.0), TRACK, 3.0, scale);
                    fill_rect(canvas, R::new(rect.x, y, filled, 6.0), ink, 3.0, scale);
                    fill_rect(
                        canvas,
                        R::new(rect.x + filled - 7.0, y - 4.0, 14.0, 14.0),
                        ink,
                        7.0,
                        scale,
                    );
                }
            }
        }
        painter_focus(painter, canvas, rect, scale, focused);
    }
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

pub fn preset_labels(language: Language) -> [&'static str; 3] {
    match language {
        Language::Ko => ["균등 배분", "평일 중심", "주말 중심"],
        Language::En => ["Even", "Weekday focused", "Weekend focused"],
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
