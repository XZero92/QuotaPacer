//! CPU 2D renderer powered by `tiny-skia` + `cosmic-text` (with gamma coverage correction).
//!
//! Renders premultiplied RGBA8 `Pixmap` frames matching `src/base.css`, `src/atoms.css`,
//! `src/App.css`, and `src/LaneDrawer.css`, while simultaneously populating `OverlayHitMap`
//! so painted geometry and hit/focus/accessibility bounds can never drift.

#![allow(dead_code)]

use crate::native_overlay::layout::{
    ControlId, CursorKind, InteractiveRegion, LogicalRect, OverlayHitMap,
};
use crate::native_overlay::transitions::{lerp_rgba, TransitionValues};
use crate::overlay_model::{
    ExtraUsageChipModel, LaneDrawerModel, LargeOverlayModel, LargeRowModel, MetaTone,
    MiddleActionKind, MiddleOverlayModel, PaceGaugeModel, PlanColorStage, ProviderMetaModel,
    SmallActionKind, SmallCellTone, SmallOverlayModel, StatTone, UsageTone, Verdict, VerdictGlyph,
    VerdictTone, WeeklyChipModel, WeeklyChipState,
};
use crate::pace::ForecastConfidence;
use crate::usage::{ConnectionState, ExtraUsageStatus, LargeRowKind, ProviderId};
use cosmic_text::{
    Attrs, Buffer, Color as TextColor, Family, FontSystem, Metrics, Shaping, SwashCache, Weight,
};
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use svgtypes::{PathParser, PathSegment};
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint,
    Path as SkiaPath, PathBuilder, Pixmap, PixmapPaint, Point, Rect, SpreadMode, Stroke, Transform,
};

/// U+2060 WORD JOINER: forbids a line break on either side and is never drawn.
const WORD_JOINER: char = '\u{2060}';
const TOOLTIP_TEXT_WIDTH: f32 = 296.0;
const TOOLTIP_FONT_SIZE: f32 = 11.0;
const TOOLTIP_LINE_HEIGHT: f32 = 15.0;
const TOOLTIP_MAX_LINES: usize = 16;

fn is_hangul(c: char) -> bool {
    matches!(
        c as u32,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7AF | 0xD7B0..=0xD7FF
    )
}

/// Unicode line breaking allows a break between any two Hangul syllables, so
/// Korean would wrap mid-word ("보냅|니다"). Gluing each Hangul letter to its
/// non-space neighbours leaves spaces as the only break points inside Korean
/// words, matching the WebView. Text without Hangul is returned unchanged.
fn keep_hangul_words_together(text: &str) -> Cow<'_, str> {
    if !text.chars().any(is_hangul) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + text.len() / 2);
    let mut previous: Option<char> = None;
    for c in text.chars() {
        if let Some(p) = previous {
            if !p.is_whitespace() && !c.is_whitespace() && (is_hangul(p) || is_hangul(c)) {
                out.push(WORD_JOINER);
            }
        }
        out.push(c);
        previous = Some(c);
    }
    Cow::Owned(out)
}

// Design tokens from `src/base.css`
pub const SURFACE: [u8; 4] = [0x12, 0x14, 0x19, 255];
pub const SURFACE_2: [u8; 4] = [0x18, 0x1b, 0x21, 255];
pub const SURFACE_3: [u8; 4] = [0x20, 0x24, 0x2c, 255];
pub const HAIRLINE: [u8; 4] = [255, 255, 255, 18];
pub const HAIRLINE_STRONG: [u8; 4] = [255, 255, 255, 31];
pub const TEXT_1: [u8; 4] = [0xf2, 0xf4, 0xf7, 255];
pub const TEXT_2: [u8; 4] = [0xa9, 0xb0, 0xba, 255];
pub const TEXT_3: [u8; 4] = [0x8a, 0x93, 0xa0, 255];
pub const SAFE: [u8; 4] = [0x5f, 0xe0, 0xa6, 255];
pub const SAFE_TINT: [u8; 4] = [0x5f, 0xe0, 0xa6, 36];
pub const WARN: [u8; 4] = [0xf2, 0xc1, 0x4e, 255];
pub const WARN_SOFT: [u8; 4] = [0xf2, 0xc1, 0x4e, 41];
pub const BORROW_1: [u8; 4] = [0xe7, 0xc3, 0x5a, 255];
pub const BORROW_2: [u8; 4] = [0xf2, 0xa1, 0x4f, 255];
pub const BORROW_3: [u8; 4] = [0xec, 0x7b, 0x45, 255];
pub const DANGER: [u8; 4] = [0xff, 0x6b, 0x6e, 255];
pub const DANGER_SOFT: [u8; 4] = [0xff, 0x6b, 0x6e, 41];
pub const TRACK: [u8; 4] = [0x27, 0x2b, 0x33, 255];
pub const PLAN: [u8; 4] = [0xee, 0xf1, 0xf6, 255];
pub const FOCUS: [u8; 4] = [0x5f, 0xe0, 0xa6, 179];
pub const ACCENT_BLUE: [u8; 4] = [0x8f, 0xba, 0xff, 255];

/// Logical-pixel outer shadow padding painted into the native lane popover layered bitmap.
/// Keeps the inner `344 × height` card at the exact screen position computed by
/// `lane_popover_position` while letting the soft drop shadow extend outside without clipping.
pub const POPOVER_SHADOW_LEFT: f32 = 16.0;
pub const POPOVER_SHADOW_RIGHT: f32 = 16.0;
pub const POPOVER_SHADOW_TOP: f32 = 10.0;
pub const POPOVER_SHADOW_BOTTOM: f32 = 24.0;

/// Physical-pixel `(left, top, right, bottom)` shadow padding for a given DPI scale.
pub fn popover_shadow_insets_px(scale: f64) -> (i32, i32, i32, i32) {
    let s = scale.max(1.0);
    (
        (f64::from(POPOVER_SHADOW_LEFT) * s).round() as i32,
        (f64::from(POPOVER_SHADOW_TOP) * s).round() as i32,
        (f64::from(POPOVER_SHADOW_RIGHT) * s).round() as i32,
        (f64::from(POPOVER_SHADOW_BOTTOM) * s).round() as i32,
    )
}

const CODEX_ICON_PATH: &str = "M13.798 23.976a5.7 5.7 0 0 1-2.26-.456 6.1 6.1 0 0 1-1.903-1.27 5.7 5.7 0 0 1-1.88.311 5.75 5.75 0 0 1-2.95-.79 6.2 6.2 0 0 1-2.188-2.159q-.81-1.366-.809-3.045 0-.695.19-1.51a6.4 6.4 0 0 1-1.475-2.038A5.95 5.95 0 0 1 0 10.573Q0 9.278.547 8.08q.547-1.2 1.523-2.062a5.5 5.5 0 0 1 2.307-1.223A5.7 5.7 0 0 1 5.472 2.35 6.1 6.1 0 0 1 7.565.623 5.8 5.8 0 0 1 10.206 0q1.19 0 2.26.456a6.1 6.1 0 0 1 1.903 1.27 5.7 5.7 0 0 1 1.88-.311q1.594 0 2.95.79a6 6 0 0 1 2.165 2.159q.832 1.366.832 3.045 0 .695-.19 1.51a6.3 6.3 0 0 1 1.475 2.062q.523 1.15.523 2.422a5.9 5.9 0 0 1-.547 2.493q-.547 1.2-1.546 2.086a5.4 5.4 0 0 1-2.284 1.199 5.56 5.56 0 0 1-1.118 2.445 5.9 5.9 0 0 1-2.07 1.727 5.8 5.8 0 0 1-2.64.623m-5.876-2.997q1.19 0 2.07-.504l4.472-2.589a.53.53 0 0 0 .238-.455v-2.062L8.945 18.7a.96.96 0 0 1-1.047 0l-4.496-2.613a.7.7 0 0 1-.024.168v.287q0 1.224.571 2.254a4.24 4.24 0 0 0 1.642 1.583q1.047.6 2.331.599m.238-3.908a.6.6 0 0 0 .262.072q.118 0 .238-.072l1.784-1.031-5.734-3.357q-.522-.312-.523-.935V6.545a4.3 4.3 0 0 0-1.903 1.63 4.25 4.25 0 0 0-.714 2.398q0 1.176.595 2.254.594 1.08 1.546 1.63zm5.638 5.323q1.26 0 2.284-.576a4.3 4.3 0 0 0 1.618-1.582q.595-1.008.595-2.254v-5.179a.47.47 0 0 0-.238-.431l-1.808-1.055v6.689q0 .624-.524.935l-4.496 2.613a4.3 4.3 0 0 0 2.57.84m.904-8.776v-3.26l-2.688-1.535-2.712 1.535v3.26l2.712 1.535zM7.756 5.97q0-.623.523-.935l4.496-2.613a4.3 4.3 0 0 0-2.569-.84q-1.26 0-2.284.576A4.3 4.3 0 0 0 6.304 3.74q-.57 1.008-.57 2.254v5.155q0 .287.237.455l1.785 1.055zM19.84 17.43a4.16 4.16 0 0 0 1.88-1.63 4.33 4.33 0 0 0 .713-2.397q0-1.176-.595-2.254-.594-1.08-1.546-1.63l-4.449-2.59q-.143-.096-.261-.072a.46.46 0 0 0-.238.072L13.56 7.936l5.758 3.38a.9.9 0 0 1 .38.384q.143.216.143.528zM15.059 5.25q.524-.335 1.047 0l4.52 2.662V7.48q0-1.15-.57-2.181A4.14 4.14 0 0 0 18.46 3.62q-1.023-.623-2.379-.623-1.19 0-2.07.503L9.54 6.09a.53.53 0 0 0-.238.455v2.062z";

const CLAUDE_ICON_PATH: &str = "M4.709 15.955l4.72-2.647.08-.23-.08-.128H9.2l-.79-.048-2.698-.073-2.339-.097-2.266-.122-.571-.121L0 11.784l.055-.352.48-.321.686.06 1.52.103 2.278.158 1.652.097 2.449.255h.389l.055-.157-.134-.098-.103-.097-2.358-1.596-2.552-1.688-1.336-.972-.724-.491-.364-.462-.158-1.008.656-.722.881.06.225.061.893.686 1.908 1.476 2.491 1.833.365.304.145-.103.019-.073-.164-.274-1.355-2.446-1.446-2.49-.644-1.032-.17-.619a2.97 2.97 0 01-.104-.729L6.283.134 6.696 0l.996.134.42.364.62 1.414 1.002 2.229 1.555 3.03.456.898.243.832.091.255h.158V9.01l.128-1.706.237-2.095.23-2.695.08-.76.376-.91.747-.492.584.28.48.685-.067.444-.286 1.851-.559 2.903-.364 1.942h.212l.243-.242.985-1.306 1.652-2.064.73-.82.85-.904.547-.431h1.033l.76 1.129-.34 1.166-1.064 1.347-.881 1.142-1.264 1.7-.79 1.36.073.11.188-.02 2.856-.606 1.543-.28 1.841-.315.833.388.091.395-.328.807-1.969.486-2.309.462-3.439.813-.042.03.049.061 1.549.146.662.036h1.622l3.02.225.79.522.474.638-.079.485-1.215.62-1.64-.389-3.829-.91-1.312-.329h-.182v.11l1.093 1.068 2.006 1.81 2.509 2.33.127.578-.322.455-.34-.049-2.205-1.657-.851-.747-1.926-1.62h-.128v.17l.444.649 2.345 3.521.122 1.08-.17.353-.608.213-.668-.122-1.374-1.925-1.415-2.167-1.143-1.943-.14.08-.674 7.254-.316.37-.729.28-.607-.461-.322-.747.322-1.476.389-1.924.315-1.53.286-1.9.17-.632-.012-.042-.14.018-1.434 1.967-2.18 2.945-1.726 1.845-.414.164-.717-.37.067-.662.401-.589 2.388-3.036 1.44-1.882.93-1.086-.006-.158h-.055L4.132 18.56l-1.13.146-.487-.456.061-.746.231-.243 1.908-1.312-.006.006z";

const ANTIGRAVITY_ICON_PATH: &str = "M89.6992 93.695C94.3659 97.195 101.366 94.8617 94.9492 88.445C75.6992 69.7783 79.7825 18.445 55.8659 18.445C31.9492 18.445 36.0325 69.7783 16.7825 88.445C9.78251 95.445 17.3658 97.195 22.0325 93.695C40.1159 81.445 38.9492 59.8617 55.8659 59.8617C72.7825 59.8617 71.6159 81.445 89.6992 93.695Z";

/// Whether a focused control shows its focus ring, mirroring the WebView: CSS
/// `:focus-visible` only matches after keyboard input (a pointer press moves
/// focus without a ring), and `:focus` stops matching while the page's window
/// is inactive. The focused control itself is kept for accessibility and
/// keyboard activation either way.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FocusRing {
    keyboard: bool,
    window_inactive: bool,
}

impl FocusRing {
    pub fn visible(self) -> bool {
        self.keyboard && !self.window_inactive
    }

    /// Records keyboard input. Key events only reach the active window, so this
    /// also marks the window active. Returns whether visibility changed.
    pub fn keyboard_input(&mut self) -> bool {
        let was = self.visible();
        self.keyboard = true;
        self.window_inactive = false;
        was != self.visible()
    }

    /// Records a pointer press. Returns whether visibility changed.
    pub fn pointer_input(&mut self) -> bool {
        let was = self.visible();
        self.keyboard = false;
        was != self.visible()
    }

    /// Records the window gaining or losing OS focus. Returns whether visibility changed.
    pub fn window_focus_changed(&mut self, focused: bool) -> bool {
        let was = self.visible();
        self.window_inactive = !focused;
        was != self.visible()
    }
}

#[derive(Clone, Debug, Default)]
pub struct PopoverInteraction {
    pub hovered_control: Option<ControlId>,
    pub focused_control: Option<ControlId>,
    pub focus_ring: FocusRing,
    pub legend_open: bool,
}

impl PopoverInteraction {
    fn ring_on(&self, id: &ControlId) -> bool {
        self.focus_ring.visible() && self.focused_control.as_ref() == Some(id)
    }
}

#[derive(Clone, Debug, Default)]
pub struct PaintInteraction {
    pub card_hovered: bool,
    pub hovered_control: Option<ControlId>,
    pub pressed_control: Option<ControlId>,
    pub focused_control: Option<ControlId>,
    pub focus_ring: FocusRing,
    pub peek_window_id: Option<String>,
    pub scroll_y: f32,
    pub transitions: TransitionValues,
}

impl PaintInteraction {
    /// Whether `id` is focused and its focus ring should be painted.
    pub fn ring_on(&self, id: &ControlId) -> bool {
        self.focus_ring.visible() && self.focused_control.as_ref() == Some(id)
    }

    /// Records a pointer press: the pressed control takes focus without a ring.
    /// Returns whether the painted ring changed.
    pub fn focus_by_pointer(&mut self, id: Option<ControlId>) -> bool {
        let before = self
            .focused_control
            .clone()
            .filter(|_| self.focus_ring.visible());
        if id.is_some() {
            self.focused_control = id;
        }
        self.focus_ring.pointer_input();
        before.is_some()
    }

    /// Records keyboard input. Returns whether the painted ring changed.
    pub fn keyboard_input(&mut self) -> bool {
        self.focus_ring.keyboard_input() && self.focused_control.is_some()
    }

    /// Records the window gaining or losing OS focus. Returns whether the painted ring changed.
    pub fn window_focus_changed(&mut self, focused: bool) -> bool {
        self.focus_ring.window_focus_changed(focused) && self.focused_control.is_some()
    }

    fn more_menu_hover_t(&self) -> f32 {
        self.transitions.more_menu_hover.unwrap_or_else(|| {
            if self.hovered_control.as_ref() == Some(&ControlId::MoreMenu) {
                1.0
            } else {
                0.0
            }
        })
    }

    fn more_menu_press_t(&self) -> f32 {
        self.transitions.more_menu_press.unwrap_or_else(|| {
            if self.pressed_control.as_ref() == Some(&ControlId::MoreMenu) {
                1.0
            } else {
                0.0
            }
        })
    }

    fn small_menu_opacity_t(&self) -> f32 {
        self.transitions.more_menu_opacity.unwrap_or_else(|| {
            if self.card_hovered
                || self.ring_on(&ControlId::MoreMenu)
                || self.hovered_control.as_ref() == Some(&ControlId::MoreMenu)
            {
                1.0
            } else {
                0.0
            }
        })
    }
}

fn build_gamma_lut(gamma: f32) -> [u8; 256] {
    let mut lut = [0u8; 256];
    let inv = 1.0 / gamma;
    for (i, slot) in lut.iter_mut().enumerate() {
        if i == 0 {
            *slot = 0;
        } else if i == 255 {
            *slot = 255;
        } else {
            let norm = (i as f32) / 255.0;
            *slot = (norm.powf(inv) * 255.0).round().clamp(1.0, 255.0) as u8;
        }
    }
    lut
}

pub fn discover_font_dirs(resource_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(res) = resource_dir {
        dirs.push(res.join("resources").join("fonts"));
        dirs.push(res.join("fonts"));
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors() {
            dirs.push(ancestor.join("resources").join("fonts"));
            dirs.push(ancestor.join("src-tauri").join("resources").join("fonts"));
            dirs.push(
                ancestor
                    .join("node_modules")
                    .join("pretendard")
                    .join("dist")
                    .join("public")
                    .join("static")
                    .join("alternative"),
            );
        }
    }
    dirs
}

pub struct OverlayPainter {
    font_system: FontSystem,
    swash_cache: SwashCache,
    family_name: String,
    codex_path: SkiaPath,
    claude_path: SkiaPath,
    ag_path: SkiaPath,
    gamma_lut_1x: [u8; 256],
    gamma_lut_hi: [u8; 256],
    surface_buf: Option<Pixmap>,
    mask_buf: Option<Mask>,
    stripe_mask_buf: Option<Mask>,
}

impl OverlayPainter {
    pub fn new(resource_dir: Option<&Path>) -> Self {
        let mut db = cosmic_text::fontdb::Database::new();
        let mut loaded = false;
        for dir in discover_font_dirs(resource_dir) {
            let semi = dir.join("Pretendard-SemiBold.ttf");
            let bold = dir.join("Pretendard-Bold.ttf");
            if semi.exists() || bold.exists() {
                if semi.exists() {
                    let _ = db.load_font_file(&semi);
                    loaded = true;
                }
                if bold.exists() {
                    let _ = db.load_font_file(&bold);
                    loaded = true;
                }
                if loaded {
                    break;
                }
            }
        }
        let family_name = if loaded {
            db.faces()
                .next()
                .and_then(|f| f.families.first().map(|(n, _)| n.clone()))
                .unwrap_or_else(|| "Pretendard".to_string())
        } else {
            db.load_system_fonts();
            if cfg!(windows) {
                "Segoe UI".to_string()
            } else if cfg!(target_os = "macos") {
                "Apple SD Gothic Neo".to_string()
            } else {
                "Sans".to_string()
            }
        };
        let font_system = FontSystem::new_with_locale_and_db("ko-KR".to_string(), db);
        Self {
            font_system,
            swash_cache: SwashCache::new(),
            family_name,
            codex_path: parse_svg_path(CODEX_ICON_PATH).expect("codex svg"),
            claude_path: parse_svg_path(CLAUDE_ICON_PATH).expect("claude svg"),
            ag_path: parse_svg_path(ANTIGRAVITY_ICON_PATH).expect("antigravity svg"),
            gamma_lut_1x: build_gamma_lut(1.45),
            gamma_lut_hi: build_gamma_lut(1.20),
            surface_buf: None,
            mask_buf: None,
            stripe_mask_buf: None,
        }
    }

    pub fn clear_glyph_cache(&mut self) {
        self.swash_cache = SwashCache::new();
    }

    pub fn ensure_pixmap(&mut self, w: u32, h: u32) -> Pixmap {
        let w = w.max(1);
        let h = h.max(1);
        let mut pm = match self.surface_buf.take() {
            Some(existing) if existing.width() == w && existing.height() == h => existing,
            _ => Pixmap::new(w, h).expect("pixmap"),
        };
        pm.fill(Color::TRANSPARENT);
        pm
    }

    pub fn store_pixmap(&mut self, pixmap: Pixmap) -> &Pixmap {
        self.surface_buf = Some(pixmap);
        self.surface_buf.as_ref().unwrap()
    }

    /// Renders Small mode (empty guide or N ring cells) and populates `hit_map`.
    pub fn render_small(
        &mut self,
        model: &SmallOverlayModel,
        interaction: &PaintInteraction,
        scale: f32,
        hit_map: &mut OverlayHitMap,
    ) -> &Pixmap {
        hit_map.clear();
        let lw = model.width as f32;
        let lh = model.height as f32;
        let pw = (lw * scale).round().max(1.0) as u32;
        let ph = (lh * scale).round().max(1.0) as u32;
        let mut pixmap = self.ensure_pixmap(pw, ph);
        let ts = Transform::from_scale(scale, scale);

        self.draw_card_shell(&mut pixmap, lw, lh, 15.0, ts);
        self.draw_refresh_pulse(
            &mut pixmap,
            lw,
            15.0,
            interaction.transitions.refresh_pulse.unwrap_or(0.0),
            ts,
        );

        let small_menu_opacity = interaction.small_menu_opacity_t();
        let menu_rect = LogicalRect::new(lw - 3.0 - 14.0, (lh - 30.0) * 0.5, 14.0, 30.0);

        if let Some(ref guide) = model.empty_guide {
            // Padding: 5px 20px 5px 7px; 42px muted ring + gap 8px + copy column
            let ring_x = 7.0f32;
            let ring_y = (lh - 42.0) * 0.5;
            self.draw_ring_gauge(
                &mut pixmap,
                ring_x + 21.0,
                ring_y + 21.0,
                21.0,
                3.5,
                100.0,
                [0x59, 0x61, 0x6c, 255],
                None,
                ts,
            );
            let dash_w = self.measure_text_width("—", 13.0, Weight::BOLD, scale);
            self.draw_text(
                &mut pixmap,
                "—",
                ring_x + (42.0 - dash_w) * 0.5,
                ring_y + 13.0,
                13.0,
                Weight::BOLD,
                [0x8d, 0x94, 0x9e, 255],
                scale,
            );

            let copy_x = ring_x + 42.0 + 8.0;
            let copy_max_w = (lw - 20.0 - copy_x).max(30.0);
            self.draw_text_clipped(
                &mut pixmap,
                &guide.small_heading,
                copy_x,
                13.0,
                13.0,
                Weight::BOLD,
                TEXT_1,
                copy_max_w,
                scale,
            );

            let link_w = self
                .measure_text_width(&guide.small_action, 12.0, Weight::BOLD, scale)
                .min(copy_max_w);
            let link_rect = LogicalRect::new(copy_x, 29.0, link_w.max(24.0), 16.0);
            let link_hovered =
                interaction.hovered_control.as_ref() == Some(&ControlId::OpenSettings);
            let link_focused = interaction.ring_on(&ControlId::OpenSettings);
            let link_col = if link_hovered {
                [0xb8, 0xd0, 0xff, 255]
            } else {
                ACCENT_BLUE
            };
            self.draw_text_clipped(
                &mut pixmap,
                &guide.small_action,
                link_rect.x,
                link_rect.y,
                12.0,
                Weight::BOLD,
                link_col,
                copy_max_w,
                scale,
            );
            if link_hovered {
                self.fill_rect_rgba(
                    &mut pixmap,
                    link_rect.x,
                    link_rect.y + 14.0,
                    link_w,
                    1.0,
                    link_col,
                    ts,
                );
            }
            if link_focused {
                self.draw_focus_ring(&mut pixmap, link_rect, 4.0, ts);
            }
            hit_map.push_control(InteractiveRegion {
                id: ControlId::OpenSettings,
                rect: link_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: Some(guide.title.clone()),
            });

            self.draw_more_button(
                &mut pixmap,
                menu_rect,
                true,
                interaction.more_menu_hover_t(),
                interaction.more_menu_press_t(),
                small_menu_opacity,
                interaction.ring_on(&ControlId::MoreMenu),
                ts,
            );
            hit_map.push_control(InteractiveRegion {
                id: ControlId::MoreMenu,
                rect: menu_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: None,
            });
            return self.store_pixmap(pixmap);
        }

        // N >= 1 ring cells: padding 6px 20px 6px 6px, each cell 72px wide
        let cell_w = ((lw - 26.0) / model.cells.len().max(1) as f32).max(60.0);
        for (idx, cell) in model.cells.iter().enumerate() {
            let cx0 = 6.0 + idx as f32 * cell_w;
            if idx > 0 {
                self.fill_rect_rgba(&mut pixmap, cx0, 6.0, 1.0, lh - 12.0, HAIRLINE, ts);
            }

            // 14px rail on left (padding: 0 6px 0 5px; rail height 42px centered)
            let rail_x = cx0 + 5.0;
            let ring_y = (lh - 42.0) * 0.5;
            let icon_alpha = if cell.stale { 140 } else { 255 };
            self.draw_provider_icon(
                &mut pixmap,
                cell.provider,
                rail_x + 0.5,
                ring_y + if cell.weekly_risk { 0.0 } else { 5.0 },
                13.0,
                [TEXT_1[0], TEXT_1[1], TEXT_1[2], icon_alpha],
                ts,
            );
            if !cell.period.is_empty() {
                let pw_t = self.measure_text_width(&cell.period, 10.0, Weight::BOLD, scale);
                self.draw_text(
                    &mut pixmap,
                    &cell.period,
                    rail_x + (14.0 - pw_t) * 0.5,
                    ring_y + if cell.weekly_risk { 15.0 } else { 27.0 },
                    10.0,
                    Weight::BOLD,
                    TEXT_2,
                    scale,
                );
            }

            if cell.weekly_risk {
                self.draw_text(
                    &mut pixmap,
                    "7d!",
                    rail_x - 1.0,
                    ring_y + 30.0,
                    10.0,
                    Weight::BOLD,
                    DANGER,
                    scale,
                );
            }
            // 42px ring gauge (gap 5px from rail)
            let ring_x = rail_x + 14.0 + 5.0;
            let ring_cx = ring_x + 21.0;
            let ring_cy = ring_y + 21.0;
            let ring_col = match cell.tone {
                SmallCellTone::Normal => SAFE,
                SmallCellTone::Warning => WARN,
                SmallCellTone::Danger => DANGER,
                SmallCellTone::Muted => [0x59, 0x61, 0x6c, 255],
            };
            self.draw_ring_gauge(
                &mut pixmap,
                ring_cx,
                ring_cy,
                21.0,
                3.5,
                cell.remaining as f32,
                ring_col,
                cell.planned.map(|p| p as f32),
                ts,
            );

            // Risk `!` badge (top: -1px, right: -4px, 12x12)
            if cell.risk {
                let bx = ring_x + 42.0 - 8.0;
                let by = ring_y - 1.0;
                if let Some(bg_c) = PathBuilder::from_circle(bx + 6.0, by + 6.0, 6.5) {
                    let mut p = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    p.set_color_rgba8(0x15, 0x17, 0x1c, 255);
                    pixmap.fill_path(&bg_c, &p, FillRule::Winding, ts, None);
                }
                self.draw_alert_badge(&mut pixmap, bx + 0.5, by + 0.5, 11.0, DANGER, scale, ts);
            }

            // Stale dot (right: 0, bottom: 1px, 7x7)
            if cell.stale {
                let sx = ring_x + 42.0 - 3.5;
                let sy = ring_y + 42.0 - 4.5;
                if let Some(outer) = PathBuilder::from_circle(sx, sy, 4.0) {
                    let mut p = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    p.set_color_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 255);
                    pixmap.fill_path(&outer, &p, FillRule::Winding, ts, None);
                }
                if let Some(inner) = PathBuilder::from_circle(sx, sy, 3.0) {
                    let mut p = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    p.set_color_rgba8(WARN[0], WARN[1], WARN[2], 255);
                    pixmap.fill_path(&inner, &p, FillRule::Winding, ts, None);
                }
            }

            // Center content
            if let Some(ref action) = cell.action {
                let ctrl_id = match action.kind {
                    SmallActionKind::ChooseCli => ControlId::CliChoose(cell.provider),
                    SmallActionKind::OpenClaudeSettings => {
                        ControlId::OpenClaudeSettings(cell.provider)
                    }
                };
                let hovered = interaction.hovered_control.as_ref() == Some(&ctrl_id);
                let focused = interaction.ring_on(&ctrl_id);
                let btn_r = 16.5f32;
                let btn_rect =
                    LogicalRect::new(ring_cx - btn_r, ring_cy - btn_r, btn_r * 2.0, btn_r * 2.0);
                if hovered && !action.pending {
                    if let Some(c) = PathBuilder::from_circle(ring_cx, ring_cy, btn_r) {
                        let mut bp = Paint {
                            anti_alias: true,
                            ..Default::default()
                        };
                        bp.set_color_rgba8(ACCENT_BLUE[0], ACCENT_BLUE[1], ACCENT_BLUE[2], 31);
                        pixmap.fill_path(&c, &bp, FillRule::Winding, ts, None);
                    }
                }
                let col = if action.pending {
                    [0x8d, 0x94, 0x9e, 255]
                } else if hovered {
                    [0xb8, 0xd0, 0xff, 255]
                } else {
                    ACCENT_BLUE
                };
                let tw = self.measure_text_width(&action.text, 9.5, Weight::BOLD, scale);
                self.draw_text(
                    &mut pixmap,
                    &action.text,
                    ring_cx - tw * 0.5,
                    ring_cy - 5.5,
                    9.5,
                    Weight::BOLD,
                    col,
                    scale,
                );
                if focused {
                    if let Some(c) = PathBuilder::from_circle(ring_cx, ring_cy, btn_r + 1.0) {
                        let mut fp = Paint {
                            anti_alias: true,
                            ..Default::default()
                        };
                        fp.set_color_rgba8(FOCUS[0], FOCUS[1], FOCUS[2], FOCUS[3]);
                        pixmap.stroke_path(
                            &c,
                            &fp,
                            &Stroke {
                                width: 2.0,
                                ..Default::default()
                            },
                            ts,
                            None,
                        );
                    }
                }
                hit_map.push_control(InteractiveRegion {
                    id: ctrl_id,
                    rect: btn_rect,
                    cursor: if action.pending {
                        CursorKind::Wait
                    } else {
                        CursorKind::Hand
                    },
                    enabled: !action.pending,
                    focusable: true,
                    tooltip: Some(action.tooltip.clone()),
                });
            } else if cell.is_status {
                if let Some(ref word) = cell.status_word {
                    let tw = self.measure_text_width(word, 9.5, Weight::BOLD, scale);
                    self.draw_text(
                        &mut pixmap,
                        word,
                        ring_cx - tw * 0.5,
                        ring_cy - 5.5,
                        9.5,
                        Weight::BOLD,
                        TEXT_3,
                        scale,
                    );
                }
            } else {
                let val_col = match cell.tone {
                    SmallCellTone::Warning => WARN,
                    SmallCellTone::Danger => DANGER,
                    _ => TEXT_1,
                };
                match cell.value {
                    Some(v) => {
                        let num_s = if cell.remaining > 0.0 && cell.remaining < 1.0 {
                            "<1".to_string()
                        } else {
                            v.to_string()
                        };
                        let three = v >= 100;
                        let num_fs = if three { 11.0 } else { 13.0 };
                        let pct_fs = if three { 7.5 } else { 9.0 };
                        let nw = self.measure_text_width(&num_s, num_fs, Weight::BOLD, scale);
                        let pw_pct = self.measure_text_width("%", pct_fs, Weight::BOLD, scale);
                        let total = nw + pw_pct + 0.5;
                        let tx = ring_cx - total * 0.5;
                        self.draw_text(
                            &mut pixmap,
                            &num_s,
                            tx,
                            ring_cy - num_fs * 0.55,
                            num_fs,
                            Weight::BOLD,
                            val_col,
                            scale,
                        );
                        self.draw_text(
                            &mut pixmap,
                            "%",
                            tx + nw + 0.5,
                            ring_cy - num_fs * 0.55 + (num_fs - pct_fs) * 0.8,
                            pct_fs,
                            Weight::BOLD,
                            TEXT_2,
                            scale,
                        );
                    }
                    None => {
                        let tw = self.measure_text_width("—", 13.0, Weight::BOLD, scale);
                        self.draw_text(
                            &mut pixmap,
                            "—",
                            ring_cx - tw * 0.5,
                            ring_cy - 7.0,
                            13.0,
                            Weight::BOLD,
                            TEXT_1,
                            scale,
                        );
                    }
                }
            }

            let tip = if model.single {
                cell.sentence.clone()
            } else {
                cell.label.clone()
            };
            hit_map.push_tooltip(
                format!("small:cell:{}", cell.provider.as_str()),
                LogicalRect::new(cx0, 0.0, cell_w, lh),
                tip,
            );
        }

        self.draw_more_button(
            &mut pixmap,
            menu_rect,
            true,
            interaction.more_menu_hover_t(),
            interaction.more_menu_press_t(),
            small_menu_opacity,
            interaction.ring_on(&ControlId::MoreMenu),
            ts,
        );
        hit_map.push_control(InteractiveRegion {
            id: ControlId::MoreMenu,
            rect: menu_rect,
            cursor: CursorKind::Hand,
            enabled: true,
            focusable: true,
            tooltip: None,
        });

        self.store_pixmap(pixmap)
    }

    /// Renders Large mode (Pace Board with header chips, sections, lanes, status, footnotes, scroll).
    pub fn render_large(
        &mut self,
        model: &LargeOverlayModel,
        viewport_height: f64,
        interaction: &PaintInteraction,
        scale: f32,
        hit_map: &mut OverlayHitMap,
    ) -> &Pixmap {
        hit_map.clear();
        let lw = model.width as f32;
        let lh = viewport_height.max(40.0) as f32;
        let pw = (lw * scale).round().max(1.0) as u32;
        let ph = (lh * scale).round().max(1.0) as u32;
        let mut pixmap = self.ensure_pixmap(pw, ph);
        let ts = Transform::from_scale(scale, scale);

        self.draw_card_shell(&mut pixmap, lw, lh, 14.0, ts);
        self.draw_refresh_pulse(
            &mut pixmap,
            lw,
            14.0,
            interaction.transitions.refresh_pulse.unwrap_or(0.0),
            ts,
        );

        // Board header (40px, bottom 1px hairline)
        self.fill_rect_rgba(&mut pixmap, 1.0, 39.0, lw - 2.0, 1.0, HAIRLINE, ts);
        let mut hx = 13.0f32;
        hx += self.draw_text(
            &mut pixmap,
            "QuotaPacer",
            hx,
            12.0,
            13.0,
            Weight::BOLD,
            TEXT_1,
            scale,
        );

        let menu_rect = LogicalRect::new(lw - 6.0 - 28.0, 6.0, 28.0, 28.0);
        self.draw_more_button(
            &mut pixmap,
            menu_rect,
            false,
            interaction.more_menu_hover_t(),
            interaction.more_menu_press_t(),
            1.0,
            interaction.ring_on(&ControlId::MoreMenu),
            ts,
        );

        if let Some(ref guide) = model.empty_guide {
            hit_map.push_control(InteractiveRegion {
                id: ControlId::MoreMenu,
                rect: menu_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: Some(model.more_menu_label.clone()),
            });

            // Centered empty guide body inside y=40..lh
            let body_cy = 40.0 + (lh - 40.0) * 0.5;
            // Empty guide glyph (64x16 bar with 40px safe fill)
            let gx = (lw - 64.0) * 0.5;
            let gy = body_cy - 62.0;
            let track_p = rounded_rect_path(gx, gy + 4.0, 64.0, 8.0, 4.0);
            let mut tp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            tp.set_color_rgba8(TRACK[0], TRACK[1], TRACK[2], 255);
            pixmap.fill_path(&track_p, &tp, FillRule::Winding, ts, None);
            let fill_p = rounded_rect_path(gx, gy + 4.0, 40.0, 8.0, 4.0);
            let mut fp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            fp.set_color_rgba8(SAFE[0], SAFE[1], SAFE[2], 204);
            pixmap.fill_path(&fill_p, &fp, FillRule::Winding, ts, None);

            let tw = self.measure_text_width(&guide.title, 14.0, Weight::BOLD, scale);
            self.draw_text(
                &mut pixmap,
                &guide.title,
                (lw - tw) * 0.5,
                gy + 24.0,
                14.0,
                Weight::BOLD,
                TEXT_1,
                scale,
            );
            self.draw_text_centered_2lines(
                &mut pixmap,
                &guide.large_description,
                lw * 0.5,
                gy + 48.0,
                12.0,
                18.0,
                Weight::SEMIBOLD,
                TEXT_2,
                lw - 56.0,
                scale,
            );

            let btn_w = (self.measure_text_width(&guide.action_label, 12.5, Weight::BOLD, scale)
                + 32.0)
                .ceil()
                .max(96.0);
            let btn_rect = LogicalRect::new((lw - btn_w) * 0.5, gy + 94.0, btn_w, 30.0);
            self.draw_button(
                &mut pixmap,
                btn_rect,
                &guide.action_label,
                ButtonStyle::Primary,
                12.5,
                interaction.hovered_control.as_ref() == Some(&ControlId::OpenSettings),
                interaction.ring_on(&ControlId::OpenSettings),
                false,
                scale,
                ts,
            );
            hit_map.push_control(InteractiveRegion {
                id: ControlId::OpenSettings,
                rect: btn_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: None,
            });
            return self.store_pixmap(pixmap);
        }

        // Segmented icon-only provider chips (when enabled >= 2)
        if model.show_provider_chips && !model.chips.is_empty() {
            hx += 8.0;
            let count = model.chips.len() as f32;
            let pill_w = 4.0 + count * 26.0 + (count - 1.0) * 2.0 + 2.0;
            let pill_rect = LogicalRect::new(hx, 6.0, pill_w, 28.0);
            let pill_path = rounded_rect_path(
                pill_rect.x + 0.5,
                pill_rect.y + 0.5,
                pill_rect.w - 1.0,
                pill_rect.h - 1.0,
                9.0,
            );
            let mut pbg = Paint {
                anti_alias: true,
                ..Default::default()
            };
            pbg.set_color_rgba8(255, 255, 255, 8);
            pixmap.fill_path(&pill_path, &pbg, FillRule::Winding, ts, None);
            let mut pbd = Paint {
                anti_alias: true,
                ..Default::default()
            };
            pbd.set_color_rgba8(HAIRLINE[0], HAIRLINE[1], HAIRLINE[2], HAIRLINE[3]);
            pixmap.stroke_path(
                &pill_path,
                &pbd,
                &Stroke {
                    width: 1.0,
                    ..Default::default()
                },
                ts,
                None,
            );

            let mut cx = pill_rect.x + 3.0;
            for chip in &model.chips {
                let id = ControlId::ProviderChip(chip.provider);
                let crect = LogicalRect::new(cx, pill_rect.y + 3.0, 26.0, 22.0);
                let hovered = interaction.hovered_control.as_ref() == Some(&id);
                let focused = interaction.ring_on(&id);

                let active_t = interaction
                    .transitions
                    .chip_active
                    .get(&chip.provider)
                    .copied()
                    .unwrap_or(if chip.active { 1.0 } else { 0.0 });
                let hover_t = interaction
                    .transitions
                    .chip_hover
                    .get(&chip.provider)
                    .copied()
                    .unwrap_or(if hovered && !chip.locked { 1.0 } else { 0.0 });

                let bg_a = ((28.0 * active_t) + (36.0 - 28.0 * active_t) * hover_t)
                    .round()
                    .clamp(0.0, 255.0) as u8;
                let bd_a = (20.0 * active_t).round().clamp(0.0, 255.0) as u8;
                if bg_a > 0 || bd_a > 0 {
                    let cpath = rounded_rect_path(crect.x, crect.y, crect.w, crect.h, 7.0);
                    if bg_a > 0 {
                        let mut cbg = Paint {
                            anti_alias: true,
                            ..Default::default()
                        };
                        cbg.set_color_rgba8(255, 255, 255, bg_a);
                        pixmap.fill_path(&cpath, &cbg, FillRule::Winding, ts, None);
                    }
                    if bd_a > 0 {
                        let mut cbd = Paint {
                            anti_alias: true,
                            ..Default::default()
                        };
                        cbd.set_color_rgba8(255, 255, 255, bd_a);
                        pixmap.stroke_path(
                            &cpath,
                            &cbd,
                            &Stroke {
                                width: 1.0,
                                ..Default::default()
                            },
                            ts,
                            None,
                        );
                    }
                }

                let icon_t = 1.0 - (1.0 - active_t) * (1.0 - hover_t);
                let icon_col = lerp_rgba(TEXT_3, TEXT_1, icon_t);
                self.draw_provider_icon(
                    &mut pixmap,
                    chip.provider,
                    crect.x + 6.0,
                    crect.y + 4.0,
                    14.0,
                    icon_col,
                    ts,
                );
                if chip.hidden_risk {
                    self.draw_risk_dot(&mut pixmap, crect.right() - 5.0, crect.y + 5.0, 3.0, ts);
                }
                if focused {
                    self.draw_focus_ring(&mut pixmap, crect, 7.0, ts);
                }

                hit_map.push_control(InteractiveRegion {
                    id,
                    rect: crect,
                    cursor: if chip.locked {
                        CursorKind::NotAllowed
                    } else {
                        CursorKind::Hand
                    },
                    enabled: !chip.locked,
                    focusable: true,
                    tooltip: Some(chip.label.clone()),
                });
                cx += 28.0;
            }
            hx = pill_rect.right();
        }

        // Promoted single-provider header meta (between chips/title and menu button)
        let meta_left = hx + 8.0;
        let meta_right = menu_rect.x - 4.0;
        if let Some(promoted_id) = model.promoted_provider {
            let mut px = meta_left;
            if let Some(ref pname) = model.promoted_provider_name {
                let icon_alpha = if model.promoted_is_stale { 140 } else { 255 };
                self.draw_provider_icon(
                    &mut pixmap,
                    promoted_id,
                    px,
                    13.0,
                    14.0,
                    [TEXT_1[0], TEXT_1[1], TEXT_1[2], icon_alpha],
                    ts,
                );
                px += 20.0;
                px += self.draw_text_clipped(
                    &mut pixmap,
                    pname,
                    px,
                    12.5,
                    12.0,
                    Weight::SEMIBOLD,
                    TEXT_2,
                    (meta_right - px - 24.0).max(20.0),
                    scale,
                );
                px += 6.0;
            }
            if let Some(ref pmeta) = model.promoted_meta {
                self.draw_provider_meta_right_aligned(
                    &mut pixmap,
                    pmeta,
                    px,
                    meta_right,
                    20.0,
                    "header",
                    scale,
                    ts,
                    hit_map,
                );
            }
        }

        // Push MoreMenu into focus order right after header chips
        hit_map.push_control(InteractiveRegion {
            id: ControlId::MoreMenu,
            rect: menu_rect,
            cursor: CursorKind::Hand,
            enabled: true,
            focusable: true,
            tooltip: Some(model.more_menu_label.clone()),
        });

        // Scrollable body viewport (y = 40 .. lh - 1)
        let body_top = 40.0f32;
        let body_bottom = lh - 1.0;
        let body_h = (body_bottom - body_top).max(1.0);
        let max_scroll = (model.content_height as f32 - lh).max(0.0);
        let scroll_y = interaction.scroll_y.clamp(0.0, max_scroll);
        hit_map.scroll_viewport = Some(LogicalRect::new(0.0, body_top, lw, body_h));
        hit_map.max_scroll_y = max_scroll;

        // Render body into an intermediate pixmap clipped to body viewport (clean rounded bottom corners!)
        let body_pw = pw;
        let body_ph = (body_h * scale).round().max(1.0) as u32;
        let mut body_pm = Pixmap::new(body_pw, body_ph).expect("body pixmap");

        let mut y = -scroll_y;
        for (s_idx, section) in model.sections.iter().enumerate() {
            if s_idx > 0 {
                // 5px gap + 1px hairline = LARGE_BLOCK_GAP (6px)
                y += 5.0;
                if y >= -2.0 && y <= body_h + 2.0 {
                    self.fill_rect_rgba(&mut body_pm, 1.0, y, lw - 2.0, 1.0, HAIRLINE, ts);
                }
                y += 1.0;
            }

            if section.show_header {
                if y + 22.0 > 0.0 && y < body_h {
                    let icon_alpha = if section.is_stale { 140 } else { 255 };
                    self.draw_provider_icon(
                        &mut body_pm,
                        section.provider,
                        13.0,
                        y + 4.5,
                        13.0,
                        [TEXT_1[0], TEXT_1[1], TEXT_1[2], icon_alpha],
                        ts,
                    );
                    let name_w = self.draw_text(
                        &mut body_pm,
                        &section.provider_name,
                        32.0,
                        y + 4.5,
                        11.0,
                        Weight::BOLD,
                        TEXT_2,
                        scale,
                    );
                    self.draw_provider_meta_right_aligned_shifted(
                        &mut body_pm,
                        &section.meta,
                        32.0 + name_w + 8.0,
                        lw - 13.0,
                        y + 11.0,
                        body_top,
                        section.provider.as_str(),
                        scale,
                        ts,
                        hit_map,
                    );
                }
                y += 22.0;
            }

            for row in &section.rows {
                match row {
                    LargeRowModel::Window(lane) => {
                        let lane_h = 44.0f32;
                        let client_top = body_top + y;
                        let client_bottom = client_top + lane_h;
                        hit_map.lane_anchors.insert(
                            lane.window_id.clone(),
                            (f64::from(client_top), f64::from(client_bottom)),
                        );

                        if y + lane_h > 0.0 && y < body_h {
                            let is_open =
                                interaction.peek_window_id.as_deref() == Some(&lane.window_id);
                            if is_open {
                                self.fill_rect_rgba(
                                    &mut body_pm,
                                    1.0,
                                    y,
                                    lw - 2.0,
                                    lane_h,
                                    [255, 255, 255, 11],
                                    ts,
                                );
                                self.fill_rect_rgba(&mut body_pm, 1.0, y, 2.0, lane_h, SAFE, ts);
                            }

                            // Line 1 (y + 5..22): label [+ Reserve pill] + verdict ... value + [peek chevron]
                            let mut lx = 13.0f32;
                            let right_edge = lw - 13.0;
                            let peek_w = if lane.peekable { 21.0 } else { 0.0 };
                            let val_w =
                                self.measure_text_width(&lane.value, 14.5, Weight::BOLD, scale);
                            let val_x = right_edge - peek_w - val_w;
                            let line1_max_x = val_x - 8.0;

                            lx += self.draw_text_clipped(
                                &mut body_pm,
                                &lane.label,
                                lx,
                                y + 6.0,
                                12.0,
                                Weight::BOLD,
                                TEXT_1,
                                (line1_max_x - lx).max(20.0),
                                scale,
                            );

                            if lane.is_reserve_available {
                                lx += 6.0;
                                let pill_w =
                                    self.measure_text_width("Reserve", 9.5, Weight::BOLD, scale)
                                        + 10.0;
                                let pp = rounded_rect_path(lx, y + 6.0, pill_w, 15.0, 4.0);
                                let mut pbg = Paint {
                                    anti_alias: true,
                                    ..Default::default()
                                };
                                pbg.set_color_rgba8(0x9e, 0xa9, 0xff, 36);
                                body_pm.fill_path(&pp, &pbg, FillRule::Winding, ts, None);
                                self.draw_text(
                                    &mut body_pm,
                                    "Reserve",
                                    lx + 5.0,
                                    y + 7.5,
                                    9.5,
                                    Weight::BOLD,
                                    [0xc9, 0xd3, 0xff, 255],
                                    scale,
                                );
                                lx += pill_w;
                            }

                            if let Some(ref verdict) = lane.verdict {
                                lx += 8.0;
                                if line1_max_x - lx > 16.0 {
                                    self.draw_verdict(
                                        &mut body_pm,
                                        verdict,
                                        false,
                                        lx,
                                        y + 6.5,
                                        11.5,
                                        12.0,
                                        line1_max_x - lx,
                                        scale,
                                        ts,
                                    );
                                }
                            }

                            let val_col = usage_tone_color(lane.value_tone);
                            self.draw_text(
                                &mut body_pm,
                                &lane.value,
                                val_x,
                                y + 4.5,
                                14.5,
                                Weight::BOLD,
                                val_col,
                                scale,
                            );

                            if lane.peekable {
                                let peek_id = ControlId::PeekToggle(lane.window_id.clone());
                                let local_rect =
                                    LogicalRect::new(right_edge - 21.0, y + 1.5, 24.0, 24.0);
                                let client_rect = LogicalRect::new(
                                    local_rect.x,
                                    body_top + local_rect.y,
                                    local_rect.w,
                                    local_rect.h,
                                );
                                let hovered =
                                    interaction.hovered_control.as_ref() == Some(&peek_id);
                                let focused = interaction.ring_on(&peek_id);
                                let highlight_t = interaction
                                    .transitions
                                    .peek_highlight
                                    .get(&lane.window_id)
                                    .copied()
                                    .unwrap_or(if hovered || is_open { 1.0 } else { 0.0 });
                                let rotation_t = interaction
                                    .transitions
                                    .peek_rotation
                                    .get(&lane.window_id)
                                    .copied()
                                    .unwrap_or(if is_open { 1.0 } else { 0.0 });
                                self.draw_peek_toggle(
                                    &mut body_pm,
                                    local_rect,
                                    highlight_t,
                                    rotation_t,
                                    focused,
                                    interaction.card_hovered,
                                    ts,
                                );
                                if client_rect.bottom() > body_top + 2.0
                                    && client_rect.y < body_bottom - 2.0
                                {
                                    hit_map.push_control(InteractiveRegion {
                                        id: peek_id,
                                        rect: client_rect,
                                        cursor: CursorKind::Hand,
                                        enabled: true,
                                        focusable: true,
                                        tooltip: lane.peek_aria_label.clone(),
                                    });
                                }
                            }

                            // Line 2 (y + 27..39): PaceGauge (6px) + 9px gap + lane-aside (min 66px)
                            let aside_w = lane
                                .meta
                                .as_deref()
                                .map(|m| {
                                    self.measure_text_width(m, 10.5, Weight::SEMIBOLD, scale)
                                        .max(66.0)
                                })
                                .unwrap_or(0.0);
                            let gauge_w = if aside_w > 0.0 {
                                (right_edge - 13.0 - aside_w - 9.0).max(40.0)
                            } else {
                                right_edge - 13.0
                            };
                            self.draw_pace_gauge(
                                &mut body_pm,
                                13.0,
                                y + 30.0,
                                gauge_w,
                                6.0,
                                &lane.gauge,
                                ts,
                            );

                            if let Some(ref meta) = lane.meta {
                                let mcol = match lane.meta_tone {
                                    MetaTone::Muted => TEXT_3,
                                    MetaTone::Warn => WARN,
                                    MetaTone::Danger => DANGER,
                                };
                                let mw =
                                    self.measure_text_width(meta, 10.5, Weight::SEMIBOLD, scale);
                                self.draw_text(
                                    &mut body_pm,
                                    meta,
                                    (right_edge - mw).max(13.0 + gauge_w + 6.0),
                                    y + 26.5,
                                    10.5,
                                    Weight::SEMIBOLD,
                                    mcol,
                                    scale,
                                );
                            }

                            if client_bottom > body_top + 2.0 && client_top < body_bottom - 2.0 {
                                hit_map.push_tooltip(
                                    format!("large:lane:{}", lane.window_id),
                                    LogicalRect::new(
                                        13.0,
                                        client_top.max(body_top),
                                        lw - 26.0 - peek_w,
                                        (client_bottom.min(body_bottom) - client_top.max(body_top))
                                            .max(0.0),
                                    ),
                                    lane.aria_label.clone(),
                                );
                            }
                        }
                        y += lane_h;
                    }
                    LargeRowModel::Status(status) => {
                        let lane_h = 44.0f32;
                        if y + lane_h > 0.0 && y < body_h {
                            let dot_col = match status.connection {
                                ConnectionState::ConsentRequired | ConnectionState::Starting => {
                                    ACCENT_BLUE
                                }
                                ConnectionState::Error
                                | ConnectionState::LoginRequired
                                | ConnectionState::CliMissing
                                | ConnectionState::CliUnsupported
                                | ConnectionState::UnsupportedAuth => WARN,
                                _ => TEXT_3,
                            };
                            if let Some(c) = PathBuilder::from_circle(17.0, y + 22.0, 4.0) {
                                let mut dp = Paint {
                                    anti_alias: true,
                                    ..Default::default()
                                };
                                dp.set_color_rgba8(dot_col[0], dot_col[1], dot_col[2], dot_col[3]);
                                body_pm.fill_path(&c, &dp, FillRule::Winding, ts, None);
                            }

                            // Action buttons on right
                            let mut actions_left = lw - 13.0;
                            if let Some(ref auto_lbl) = status.cli_auto_button {
                                let w = (self.measure_text_width(
                                    auto_lbl,
                                    11.5,
                                    Weight::SEMIBOLD,
                                    scale,
                                ) + 20.0)
                                    .ceil()
                                    .max(60.0);
                                actions_left -= w;
                                let local_rect = LogicalRect::new(actions_left, y + 9.0, w, 26.0);
                                let client_rect = LogicalRect::new(
                                    local_rect.x,
                                    body_top + local_rect.y,
                                    local_rect.w,
                                    local_rect.h,
                                );
                                let id = ControlId::CliAuto(status.provider);
                                let disabled =
                                    status.cli_choose_button.as_ref().is_some_and(|b| b.pending);
                                self.draw_button(
                                    &mut body_pm,
                                    local_rect,
                                    auto_lbl,
                                    ButtonStyle::Ghost,
                                    11.5,
                                    interaction.hovered_control.as_ref() == Some(&id),
                                    interaction.ring_on(&id),
                                    disabled,
                                    scale,
                                    ts,
                                );
                                if client_rect.bottom() > body_top + 2.0
                                    && client_rect.y < body_bottom - 2.0
                                {
                                    hit_map.push_control(InteractiveRegion {
                                        id,
                                        rect: client_rect,
                                        cursor: if disabled {
                                            CursorKind::Wait
                                        } else {
                                            CursorKind::Hand
                                        },
                                        enabled: !disabled,
                                        focusable: true,
                                        tooltip: None,
                                    });
                                }
                                actions_left -= 5.0;
                            }
                            if let Some(ref choose) = status.cli_choose_button {
                                let w = (self.measure_text_width(
                                    &choose.label,
                                    11.5,
                                    Weight::SEMIBOLD,
                                    scale,
                                ) + 20.0)
                                    .ceil()
                                    .max(68.0);
                                actions_left -= w;
                                let local_rect = LogicalRect::new(actions_left, y + 9.0, w, 26.0);
                                let client_rect = LogicalRect::new(
                                    local_rect.x,
                                    body_top + local_rect.y,
                                    local_rect.w,
                                    local_rect.h,
                                );
                                let id = ControlId::CliChoose(status.provider);
                                self.draw_button(
                                    &mut body_pm,
                                    local_rect,
                                    &choose.label,
                                    ButtonStyle::Soft,
                                    11.5,
                                    interaction.hovered_control.as_ref() == Some(&id),
                                    interaction.ring_on(&id),
                                    choose.pending,
                                    scale,
                                    ts,
                                );
                                if client_rect.bottom() > body_top + 2.0
                                    && client_rect.y < body_bottom - 2.0
                                {
                                    hit_map.push_control(InteractiveRegion {
                                        id,
                                        rect: client_rect,
                                        cursor: if choose.pending {
                                            CursorKind::Wait
                                        } else {
                                            CursorKind::Hand
                                        },
                                        enabled: !choose.pending,
                                        focusable: true,
                                        tooltip: None,
                                    });
                                }
                                actions_left -= 8.0;
                            }
                            if let Some(ref consent) = status.consent_button {
                                let w = (self.measure_text_width(
                                    &consent.label,
                                    11.5,
                                    Weight::BOLD,
                                    scale,
                                ) + 20.0)
                                    .ceil()
                                    .max(46.0);
                                actions_left -= w;
                                let local_rect = LogicalRect::new(actions_left, y + 9.0, w, 26.0);
                                let client_rect = LogicalRect::new(
                                    local_rect.x,
                                    body_top + local_rect.y,
                                    local_rect.w,
                                    local_rect.h,
                                );
                                let id = ControlId::OpenClaudeSettings(status.provider);
                                self.draw_button(
                                    &mut body_pm,
                                    local_rect,
                                    &consent.label,
                                    ButtonStyle::Primary,
                                    11.5,
                                    interaction.hovered_control.as_ref() == Some(&id),
                                    interaction.ring_on(&id),
                                    consent.pending,
                                    scale,
                                    ts,
                                );
                                if client_rect.bottom() > body_top + 2.0
                                    && client_rect.y < body_bottom - 2.0
                                {
                                    hit_map.push_control(InteractiveRegion {
                                        id,
                                        rect: client_rect,
                                        cursor: if consent.pending {
                                            CursorKind::Wait
                                        } else {
                                            CursorKind::Hand
                                        },
                                        enabled: !consent.pending,
                                        focusable: true,
                                        tooltip: None,
                                    });
                                }
                                actions_left -= 8.0;
                            }

                            let copy_x = 31.0f32;
                            let copy_w = (actions_left - copy_x).max(40.0);
                            self.draw_text_clipped(
                                &mut body_pm,
                                &status.title,
                                copy_x,
                                y + 3.0,
                                12.0,
                                Weight::BOLD,
                                TEXT_1,
                                copy_w,
                                scale,
                            );
                            self.draw_text_wrapped_2lines(
                                &mut body_pm,
                                &status.detail,
                                copy_x,
                                y + 18.0,
                                10.5,
                                12.5,
                                Weight::SEMIBOLD,
                                TEXT_3,
                                copy_w,
                                scale,
                            );

                            let client_top = body_top + y;
                            let client_bottom = client_top + lane_h;
                            if client_bottom > body_top + 2.0 && client_top < body_bottom - 2.0 {
                                hit_map.push_tooltip(
                                    format!("large:status:{}", status.provider.as_str()),
                                    LogicalRect::new(
                                        13.0,
                                        client_top.max(body_top),
                                        (actions_left - 13.0).max(20.0),
                                        (client_bottom.min(body_bottom) - client_top.max(body_top))
                                            .max(0.0),
                                    ),
                                    status.detail.clone(),
                                );
                            }
                        }
                        y += lane_h;
                    }
                    LargeRowModel::Footnote(note) => {
                        let row_h = 20.0f32;
                        if y + row_h > 0.0 && y < body_h {
                            let col = match note.tone {
                                MetaTone::Warn => [0xcf, 0xa6, 0x4a, 255],
                                _ => TEXT_3,
                            };
                            if note.kind == LargeRowKind::ReserveWaiting {
                                if let Some(c) = PathBuilder::from_circle(16.0, y + 10.0, 2.5) {
                                    let mut p = Paint {
                                        anti_alias: true,
                                        ..Default::default()
                                    };
                                    p.set_color_rgba8(col[0], col[1], col[2], 170);
                                    body_pm.stroke_path(
                                        &c,
                                        &p,
                                        &Stroke {
                                            width: 1.0,
                                            ..Default::default()
                                        },
                                        ts,
                                        None,
                                    );
                                }
                                self.draw_text_clipped(
                                    &mut body_pm,
                                    &note.text,
                                    26.0,
                                    y + 3.5,
                                    11.0,
                                    Weight::SEMIBOLD,
                                    col,
                                    lw - 39.0,
                                    scale,
                                );
                            } else {
                                self.fill_rect_rgba(
                                    &mut body_pm,
                                    13.0,
                                    y + 9.5,
                                    10.0,
                                    1.0,
                                    [col[0], col[1], col[2], 153],
                                    ts,
                                );
                                self.draw_text_clipped(
                                    &mut body_pm,
                                    &note.text,
                                    30.0,
                                    y + 3.5,
                                    11.0,
                                    Weight::SEMIBOLD,
                                    col,
                                    lw - 43.0,
                                    scale,
                                );
                            }

                            let client_top = body_top + y;
                            let client_bottom = client_top + row_h;
                            if client_bottom > body_top + 2.0 && client_top < body_bottom - 2.0 {
                                hit_map.push_tooltip(
                                    format!("large:note:{s_idx}:{y:.0}"),
                                    LogicalRect::new(
                                        13.0,
                                        client_top.max(body_top),
                                        lw - 26.0,
                                        (client_bottom.min(body_bottom) - client_top.max(body_top))
                                            .max(0.0),
                                    ),
                                    note.text.clone(),
                                );
                            }
                        }
                        y += row_h;
                    }
                }
            }
        }

        // Scroll fade gradients (matches `has-more-above` 18px / `has-more-below` 36px)
        if scroll_y > 2.0 {
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(0.0, 0.0),
                Point::from_xy(0.0, 18.0),
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 235),
                    ),
                    GradientStop::new(
                        1.0,
                        Color::from_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 0),
                    ),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                if let Some(r) = Rect::from_xywh(1.0, 0.0, lw - 2.0, 18.0) {
                    let p = Paint {
                        shader,
                        anti_alias: false,
                        ..Default::default()
                    };
                    body_pm.fill_rect(r, &p, ts, None);
                }
            }
        }
        if max_scroll - scroll_y > 2.0 {
            let fade_h = 36.0f32.min(body_h);
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(0.0, body_h - fade_h),
                Point::from_xy(0.0, body_h),
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 0),
                    ),
                    GradientStop::new(
                        1.0,
                        Color::from_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 240),
                    ),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                if let Some(r) = Rect::from_xywh(1.0, body_h - fade_h, lw - 2.0, fade_h) {
                    let p = Paint {
                        shader,
                        anti_alias: false,
                        ..Default::default()
                    };
                    body_pm.fill_rect(r, &p, ts, None);
                }
            }
        }

        // Composite body_pm onto main pixmap clipped to inner rounded card rect!
        let inner_card = rounded_rect_path(1.0, 1.0, lw - 2.0, lh - 2.0, 13.0);
        let mut body_mask = Mask::new(pw, ph).expect("body clip mask");
        body_mask.fill_path(&inner_card, FillRule::Winding, true, ts);
        let body_y_px = (body_top * scale).round() as i32;
        pixmap.draw_pixmap(
            0,
            body_y_px,
            body_pm.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            Transform::identity(),
            Some(&body_mask),
        );

        self.store_pixmap(pixmap)
    }

    /// Renders a compact dark tooltip card and returns `(pixmap, logical_w, logical_h)`.
    pub fn render_tooltip(&mut self, text: &str, scale: f32) -> (Pixmap, f32, f32) {
        let pad_x = 9.0f32;
        let pad_y = 6.0f32;
        let lines = self.tooltip_lines(text, scale);
        let content_w = lines
            .iter()
            .map(|line| self.measure_text_width(line, TOOLTIP_FONT_SIZE, Weight::SEMIBOLD, scale))
            .fold(0.0f32, f32::max)
            .clamp(32.0, TOOLTIP_TEXT_WIDTH);
        let lw = (content_w + pad_x * 2.0).ceil();
        let lh = (lines.len().max(1) as f32 * TOOLTIP_LINE_HEIGHT + pad_y * 2.0).ceil();
        let pw = (lw * scale).round().max(1.0) as u32;
        let ph = (lh * scale).round().max(1.0) as u32;
        let mut pixmap = Pixmap::new(pw, ph).expect("tooltip pixmap");
        let ts = Transform::from_scale(scale, scale);

        let bg_path = rounded_rect_path(0.5, 0.5, lw - 1.0, lh - 1.0, 7.0);
        let mut bg = Paint {
            anti_alias: true,
            ..Default::default()
        };
        bg.set_color_rgba8(SURFACE_3[0], SURFACE_3[1], SURFACE_3[2], 248);
        pixmap.fill_path(&bg_path, &bg, FillRule::Winding, ts, None);

        let mut border = Paint {
            anti_alias: true,
            ..Default::default()
        };
        border.set_color_rgba8(255, 255, 255, 38);
        pixmap.stroke_path(
            &bg_path,
            &border,
            &Stroke {
                width: 1.0,
                ..Default::default()
            },
            ts,
            None,
        );

        for (i, line) in lines.iter().enumerate() {
            self.draw_text_clipped(
                &mut pixmap,
                line,
                pad_x,
                pad_y + i as f32 * TOOLTIP_LINE_HEIGHT,
                TOOLTIP_FONT_SIZE,
                Weight::SEMIBOLD,
                TEXT_1,
                lw - pad_x * 2.0,
                scale,
            );
        }
        (pixmap, lw, lh)
    }

    fn tooltip_lines(&mut self, text: &str, scale: f32) -> Vec<String> {
        // Shape one extra line to detect overflow without laying out an unbounded tooltip.
        let buffer = self.layout_wrapped(
            text,
            TOOLTIP_FONT_SIZE,
            TOOLTIP_LINE_HEIGHT,
            Weight::SEMIBOLD,
            TOOLTIP_TEXT_WIDTH,
            (TOOLTIP_MAX_LINES + 1) as f32 * TOOLTIP_LINE_HEIGHT,
            scale,
        );
        let mut runs = buffer.layout_runs();
        let mut lines: Vec<String> = runs
            .by_ref()
            .take(TOOLTIP_MAX_LINES)
            .map(|run| {
                let start = run
                    .glyphs
                    .iter()
                    .map(|glyph| glyph.start)
                    .min()
                    .unwrap_or(0);
                let end = run.glyphs.iter().map(|glyph| glyph.end).max().unwrap_or(0);
                run.text[start..end]
                    .chars()
                    .filter(|&c| c != WORD_JOINER)
                    .collect()
            })
            .collect();
        if runs.next().is_some() {
            lines.last_mut().unwrap().push('…');
        }
        lines
    }

    /// Renders the native lane popover (`LaneDrawer`) at exact card width `344px` and one of the
    /// four fixed heights (`174 / 226 / 270 / 322`), wrapped in a soft feathered outer drop shadow
    /// padded by `popover_shadow_insets_px(scale)`, while populating `hit_map` in card-local
    /// logical coordinates (`0..344, 0..height`).
    pub fn render_lane_drawer(
        &mut self,
        model: &LaneDrawerModel,
        interaction: &PopoverInteraction,
        scale: f32,
        hit_map: &mut OverlayHitMap,
    ) -> Pixmap {
        hit_map.clear();
        let lw = 344.0f32;
        let lh = model.height as f32;
        let pw = (344.0 * f64::from(scale)).round().max(1.0) as u32;
        let ph = (model.height * f64::from(scale)).round().max(1.0) as u32;
        let mut pixmap = Pixmap::new(pw, ph).expect("popover pixmap");
        let ts = Transform::from_scale(scale, scale);

        // Outer shell: --surface-2 + top 48px 3% sheen + 1px --hairline-strong border + radius 8px
        let outer = rounded_rect_path(0.5, 0.5, lw - 1.0, lh - 1.0, 8.0);
        let mut bg = Paint {
            anti_alias: true,
            ..Default::default()
        };
        bg.set_color_rgba8(SURFACE_2[0], SURFACE_2[1], SURFACE_2[2], SURFACE_2[3]);
        pixmap.fill_path(&outer, &bg, FillRule::Winding, ts, None);

        if let Some(sheen_grad) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, 48.0),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 8)),
                GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let mut sp = Paint {
                shader: sheen_grad,
                anti_alias: true,
                ..Default::default()
            };
            pixmap.fill_path(&outer, &sp, FillRule::Winding, ts, None);
            let _ = &mut sp;
        }

        // Inset top 1px highlight (box-shadow: inset 0 1px rgb(255 255 255 / 5%))
        self.fill_rect_rgba(
            &mut pixmap,
            8.0,
            1.0,
            lw - 16.0,
            1.0,
            [255, 255, 255, 13],
            ts,
        );

        let mut border = Paint {
            anti_alias: true,
            ..Default::default()
        };
        border.set_color_rgba8(
            HAIRLINE_STRONG[0],
            HAIRLINE_STRONG[1],
            HAIRLINE_STRONG[2],
            HAIRLINE_STRONG[3],
        );
        pixmap.stroke_path(
            &outer,
            &border,
            &Stroke {
                width: 1.0,
                ..Default::default()
            },
            ts,
            None,
        );

        let x0 = 11.0f32; // 1px border + 10px padding
        let cw = lw - 22.0; // 322px inner width
        let mut y = 10.0f32; // 1px border + 9px padding

        // ------------------------------------------------------------------
        // S · Three evidence tiles (66px)
        // ------------------------------------------------------------------
        let stats_path = rounded_rect_path(x0, y, cw, 66.0, 8.0);
        let mut stats_bg = Paint {
            anti_alias: true,
            ..Default::default()
        };
        stats_bg.set_color_rgba8(255, 255, 255, 8);
        pixmap.fill_path(&stats_path, &stats_bg, FillRule::Winding, ts, None);

        let col_x0 = x0 + 2.0;
        let col_w = (cw - 4.0) / 3.0;
        for (i, stat) in model.stats.iter().enumerate() {
            let cx = col_x0 + i as f32 * col_w;
            if i > 0 {
                self.fill_rect_rgba(&mut pixmap, cx, y + 4.0, 1.0, 58.0, HAIRLINE, ts);
            }
            let text_x = cx + 7.0;
            let text_w = (col_w - 14.0).max(16.0);
            let has_detail = stat.detail.as_deref().is_some_and(|d| !d.is_empty());
            let block_h = if has_detail { 49.0 } else { 34.0 };
            let sy = y + (66.0 - block_h) * 0.5;

            self.draw_text_clipped(
                &mut pixmap,
                &stat.label,
                text_x,
                sy,
                10.5,
                Weight::SEMIBOLD,
                TEXT_3,
                text_w,
                scale,
            );

            let val_col = match stat.tone {
                StatTone::Ok => SAFE,
                StatTone::Warn => WARN,
                StatTone::Danger => DANGER,
                StatTone::Muted => TEXT_3,
                StatTone::Neutral => TEXT_1,
            };
            self.draw_text_clipped(
                &mut pixmap,
                &stat.value,
                text_x,
                sy + 15.5,
                14.0,
                Weight::BOLD,
                val_col,
                text_w,
                scale,
            );

            if let Some(ref detail) = stat.detail {
                if !detail.is_empty() {
                    self.draw_text_clipped(
                        &mut pixmap,
                        detail,
                        text_x,
                        sy + 35.5,
                        10.5,
                        Weight::SEMIBOLD,
                        TEXT_2,
                        text_w,
                        scale,
                    );
                }
            }
        }
        y += 66.0 + 8.0;

        // ------------------------------------------------------------------
        // A · Weekly allocation (66px, long windows only)
        // ------------------------------------------------------------------
        if let Some(ref alloc) = model.allocation {
            let verdict_col = match alloc.stage {
                PlanColorStage::Reserve => SAFE,
                PlanColorStage::Near | PlanColorStage::Borrow1 => BORROW_1,
                PlanColorStage::Borrow2 => BORROW_2,
                PlanColorStage::Borrow3 => BORROW_3,
            };
            let range_w = alloc
                .current_range
                .as_deref()
                .map(|r| self.measure_text_width(r, 11.0, Weight::SEMIBOLD, scale))
                .unwrap_or(0.0);
            let sum_max = if range_w > 0.0 {
                (cw - range_w - 8.0).max(40.0)
            } else {
                cw
            };
            self.draw_text_clipped(
                &mut pixmap,
                &alloc.summary,
                x0,
                y + 0.5,
                11.0,
                Weight::BOLD,
                verdict_col,
                sum_max,
                scale,
            );
            if let Some(ref range) = alloc.current_range {
                self.draw_text(
                    &mut pixmap,
                    range,
                    x0 + cw - range_w,
                    y + 0.5,
                    11.0,
                    Weight::SEMIBOLD,
                    TEXT_3,
                    scale,
                );
            }

            // Days row (y + 20, height 24px)
            let days_y = y + 20.0;
            let mut dx = x0;
            for day in &alloc.days {
                let sw = (day.allocation_percent as f32 / 100.0) * cw;
                let col = if day.is_current { TEXT_1 } else { TEXT_3 };
                let pct_col = [col[0], col[1], col[2], ((col[3] as f32) * 0.85) as u8];
                if sw >= 18.0 {
                    let wd_w = self.measure_text_width(&day.weekday, 10.5, Weight::SEMIBOLD, scale);
                    self.draw_text(
                        &mut pixmap,
                        &day.weekday,
                        dx + (sw - wd_w) * 0.5,
                        days_y,
                        10.5,
                        Weight::SEMIBOLD,
                        col,
                        scale,
                    );
                    let pct_str = format!("{}%", day.rounded_percent);
                    let pw_txt = self.measure_text_width(&pct_str, 9.5, Weight::SEMIBOLD, scale);
                    self.draw_text(
                        &mut pixmap,
                        &pct_str,
                        dx + (sw - pw_txt) * 0.5,
                        days_y + 12.5,
                        9.5,
                        Weight::SEMIBOLD,
                        pct_col,
                        scale,
                    );
                }
                dx += sw;
            }

            // Allocation track (y + 49, height 14px, radius 5px)
            let ty = y + 49.0;
            let th = 14.0f32;
            let track_path = rounded_rect_path(x0, ty, cw, th, 5.0);
            let mut tp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            tp.set_color_rgba8(TRACK[0], TRACK[1], TRACK[2], 255);
            pixmap.fill_path(&track_path, &tp, FillRule::Winding, ts, None);

            // Clip inner fills to rounded track
            let mut seg_x = x0;
            for day in &alloc.days {
                let sw = (day.allocation_percent as f32 / 100.0) * cw;
                if day.is_current {
                    self.fill_rect_rgba(&mut pixmap, seg_x, ty, sw, th, [255, 255, 255, 20], ts);
                } else if day.is_past {
                    self.fill_rect_rgba(&mut pixmap, seg_x, ty, sw, th, [255, 255, 255, 8], ts);
                }
                seg_x += sw;
            }

            // Used bar up to min(used, planned)
            let base_pct = (alloc.used_percent.min(alloc.planned_percent)).clamp(0.0, 100.0) as f32;
            if base_pct > 0.0 {
                let bw = (base_pct / 100.0) * cw;
                let bp = rounded_rect_path(x0, ty + 3.0, bw.max(2.0), th - 6.0, 3.0);
                let mut up = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                up.set_color_rgba8(TEXT_2[0], TEXT_2[1], TEXT_2[2], 191);
                pixmap.fill_path(&bp, &up, FillRule::Winding, ts, None);
            }

            // Overrun borrow pieces
            for piece in &alloc.overrun_pieces {
                let ox = x0 + (piece.left.clamp(0.0, 100.0) as f32 / 100.0) * cw;
                let ow = (piece.width.max(0.0) as f32 / 100.0) * cw;
                if ow > 0.3 {
                    let col = borrow_stage_color(piece.stage);
                    self.fill_rect_rgba(&mut pixmap, ox, ty + 3.0, ow, th - 6.0, col, ts);
                }
            }

            // Day segment boundaries
            let mut bx = x0;
            for (idx, day) in alloc.days.iter().enumerate() {
                bx += (day.allocation_percent as f32 / 100.0) * cw;
                if idx + 1 < alloc.days.len() {
                    self.fill_rect_rgba(&mut pixmap, bx, ty, 1.0, th, [18, 20, 25, 230], ts);
                }
            }

            // Plan tick (extends 3px above and below track)
            let px = x0 + (alloc.planned_percent.clamp(0.0, 100.0) as f32 / 100.0) * cw;
            let halo = rounded_rect_path(px - 2.0, ty - 4.0, 4.0, th + 8.0, 2.0);
            let mut hp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            hp.set_color_rgba8(18, 20, 25, 217);
            pixmap.fill_path(&halo, &hp, FillRule::Winding, ts, None);

            let tick = rounded_rect_path(px - 1.0, ty - 3.0, 2.0, th + 6.0, 1.0);
            let mut kp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            kp.set_color_rgba8(PLAN[0], PLAN[1], PLAN[2], 255);
            pixmap.fill_path(&tick, &kp, FillRule::Winding, ts, None);

            y += 66.0 + 8.0;
        } else if let Some(ref pend) = model.allocation_pending {
            self.draw_text_clipped(
                &mut pixmap,
                &pend.heading,
                x0,
                y + 0.5,
                11.0,
                Weight::BOLD,
                TEXT_2,
                cw,
                scale,
            );
            let box_p = rounded_rect_path(x0, y + 21.0, cw, 45.0, 6.0);
            let mut bp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bp.set_color_rgba8(255, 255, 255, 6);
            pixmap.fill_path(&box_p, &bp, FillRule::Winding, ts, None);
            let mw = self.measure_text_width(&pend.message, 11.0, Weight::SEMIBOLD, scale);
            self.draw_text(
                &mut pixmap,
                &pend.message,
                x0 + (cw - mw) * 0.5,
                y + 37.5,
                11.0,
                Weight::SEMIBOLD,
                TEXT_3,
                scale,
            );
            y += 66.0 + 8.0;
        }

        // ------------------------------------------------------------------
        // R · Pace line (18px) / B · Basis + Pace (40px)
        // ------------------------------------------------------------------
        if let (Some(ref bkey), Some(ref bval)) = (&model.basis.basis_key, &model.basis.basis_value)
        {
            let mut bx = x0;
            let pill_w = model
                .basis
                .confidence_label
                .as_deref()
                .map(|lbl| (self.measure_text_width(lbl, 10.0, Weight::BOLD, scale) + 14.0).ceil())
                .unwrap_or(0.0);
            let max_left = if pill_w > 0.0 { cw - pill_w - 6.0 } else { cw };
            let kw = self.draw_text_clipped(
                &mut pixmap,
                bkey,
                bx,
                y + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_3,
                max_left,
                scale,
            );
            bx += kw + 4.0;
            let rem = (x0 + max_left - bx).max(16.0);
            self.draw_text_clipped(
                &mut pixmap,
                bval,
                bx,
                y + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_1,
                rem,
                scale,
            );

            if let Some(ref clbl) = model.basis.confidence_label {
                let (fg, bg_col) = match model.basis.confidence {
                    ForecastConfidence::Confirmed => (SAFE, [95, 224, 166, 31]),
                    ForecastConfidence::Provisional => (WARN, WARN_SOFT),
                    ForecastConfidence::Collecting | ForecastConfidence::Unavailable => {
                        (TEXT_2, [255, 255, 255, 15])
                    }
                };
                let pill_x = x0 + cw - pill_w;
                let pill_p = rounded_rect_path(pill_x, y + 1.0, pill_w, 16.0, 8.0);
                let mut pp = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                pp.set_color_rgba8(bg_col[0], bg_col[1], bg_col[2], bg_col[3]);
                pixmap.fill_path(&pill_p, &pp, FillRule::Winding, ts, None);
                self.draw_text(
                    &mut pixmap,
                    clbl,
                    pill_x + 7.0,
                    y + 2.5,
                    10.0,
                    Weight::BOLD,
                    fg,
                    scale,
                );
            }
            y += 22.0;
        }

        // Rates line (18px)
        {
            let mut rx = x0;
            let max_r = x0 + cw;
            let w1 = self.draw_text_clipped(
                &mut pixmap,
                &model.basis.forecast_key,
                rx,
                y + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_3,
                (max_r - rx).max(10.0),
                scale,
            );
            rx += w1 + 4.0;
            let w2 = self.draw_text_clipped(
                &mut pixmap,
                &model.basis.forecast_rate,
                rx,
                y + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_1,
                (max_r - rx).max(10.0),
                scale,
            );
            rx += w2 + 8.0;
            let w3 = self.draw_text_clipped(
                &mut pixmap,
                "·",
                rx,
                y + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_3,
                (max_r - rx).max(8.0),
                scale,
            );
            rx += w3 + 8.0;
            let w4 = self.draw_text_clipped(
                &mut pixmap,
                &model.basis.average_key,
                rx,
                y + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_3,
                (max_r - rx).max(10.0),
                scale,
            );
            rx += w4 + 4.0;
            self.draw_text_clipped(
                &mut pixmap,
                &model.basis.average_rate,
                rx,
                y + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_1,
                (max_r - rx).max(10.0),
                scale,
            );
        }
        y += 18.0 + 8.0;

        // ------------------------------------------------------------------
        // T · Reset timeline (28px) OR K · Risk box (80px)
        // ------------------------------------------------------------------
        if let Some(ref tl) = model.timeline {
            if let Some(ref pend) = tl.pending_message {
                let pw_t = self.measure_text_width(pend, 10.5, Weight::SEMIBOLD, scale);
                self.draw_text(
                    &mut pixmap,
                    pend,
                    x0 + (cw - pw_t) * 0.5,
                    y + 8.0,
                    10.5,
                    Weight::SEMIBOLD,
                    TEXT_3,
                    scale,
                );
            } else {
                let ty = y + 4.0;
                let tr = rounded_rect_path(x0, ty, cw, 6.0, 3.0);
                let mut tp = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                tp.set_color_rgba8(TRACK[0], TRACK[1], TRACK[2], 255);
                pixmap.fill_path(&tr, &tp, FillRule::Winding, ts, None);

                let ew = (tl.now_at.clamp(0.0, 100.0) as f32 / 100.0) * cw;
                if ew > 0.5 {
                    let ep = rounded_rect_path(x0, ty, ew.max(3.0), 6.0, 3.0);
                    let mut ept = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    ept.set_color_rgba8(255, 255, 255, 46);
                    pixmap.fill_path(&ep, &ept, FillRule::Winding, ts, None);
                }

                // Now dot (10px diameter + 2px surface halo)
                let nx = x0 + ew;
                self.draw_timeline_dot(&mut pixmap, nx, ty + 3.0, PLAN, ts);

                // Labels at y + 12
                let ly = y + 12.5;
                self.draw_text(
                    &mut pixmap,
                    &tl.start_label,
                    x0,
                    ly,
                    10.5,
                    Weight::SEMIBOLD,
                    TEXT_3,
                    scale,
                );
                let nw = self.measure_text_width(&tl.now_label, 10.5, Weight::SEMIBOLD, scale);
                self.draw_text(
                    &mut pixmap,
                    &tl.now_label,
                    x0 + (cw - nw) * 0.5,
                    ly,
                    10.5,
                    Weight::SEMIBOLD,
                    TEXT_1,
                    scale,
                );
                let rw = self.measure_text_width(&tl.reset_label, 10.5, Weight::SEMIBOLD, scale);
                self.draw_text(
                    &mut pixmap,
                    &tl.reset_label,
                    x0 + cw - rw,
                    ly,
                    10.5,
                    Weight::SEMIBOLD,
                    TEXT_3,
                    scale,
                );
            }
            y += 28.0 + 8.0;
        } else if let Some(ref rk) = model.risk_block {
            let is_warn = rk.tone == MetaTone::Warn;
            let runway = if is_warn { WARN } else { DANGER };
            let box_bg = if is_warn { WARN_SOFT } else { DANGER_SOFT };
            let box_bd = if is_warn {
                [242, 193, 78, 71]
            } else {
                [255, 107, 110, 77]
            };

            let box_p = rounded_rect_path(x0 + 0.5, y + 0.5, cw - 1.0, 79.0, 9.0);
            let mut bp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bp.set_color_rgba8(box_bg[0], box_bg[1], box_bg[2], box_bg[3]);
            pixmap.fill_path(&box_p, &bp, FillRule::Winding, ts, None);
            let mut bdp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bdp.set_color_rgba8(box_bd[0], box_bd[1], box_bd[2], box_bd[3]);
            pixmap.stroke_path(
                &box_p,
                &bdp,
                &Stroke {
                    width: 1.0,
                    ..Default::default()
                },
                ts,
                None,
            );

            // 3 milestones (y + 8 .. y + 41)
            let ix = x0 + 10.0;
            let iw = cw - 20.0;
            let mcol_w = iw / 3.0;
            let milestones = [
                (&rk.now_key, &rk.now_clock, false),
                (&rk.exhaustion_key, &rk.exhaustion_clock, true),
                (&rk.reset_key, &rk.reset_clock, false),
            ];
            for (i, (mk, mv, is_ex)) in milestones.iter().enumerate() {
                let mx = ix + i as f32 * mcol_w;
                let tx = if i > 0 {
                    self.fill_rect_rgba(
                        &mut pixmap,
                        mx,
                        y + 8.0,
                        1.0,
                        33.0,
                        [255, 255, 255, 26],
                        ts,
                    );
                    mx + 10.0
                } else {
                    mx
                };
                let tw = (mcol_w - if i > 0 { 12.0 } else { 4.0 }).max(16.0);
                let key_col = if *is_ex { runway } else { TEXT_2 };
                let val_col = if *is_ex { runway } else { TEXT_1 };
                self.draw_text_clipped(
                    &mut pixmap,
                    mk,
                    tx,
                    y + 8.0,
                    10.5,
                    Weight::SEMIBOLD,
                    key_col,
                    tw,
                    scale,
                );
                self.draw_text_clipped(
                    &mut pixmap,
                    mv,
                    tx,
                    y + 23.0,
                    14.0,
                    Weight::BOLD,
                    val_col,
                    tw,
                    scale,
                );
            }

            // Lead text (y + 47)
            self.draw_text_clipped(
                &mut pixmap,
                &rk.lead_text,
                ix,
                y + 47.0,
                11.0,
                Weight::SEMIBOLD,
                runway,
                iw,
                scale,
            );

            // Risk track (y + 66, h = 6px)
            let ty = y + 66.0;
            let tr = rounded_rect_path(ix, ty, iw, 6.0, 3.0);
            let mut tp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            tp.set_color_rgba8(TRACK[0], TRACK[1], TRACK[2], 255);
            pixmap.fill_path(&tr, &tp, FillRule::Winding, ts, None);

            let now_x = ix + (rk.now_at.clamp(0.0, 100.0) as f32 / 100.0) * iw;
            let ex_x = ix + (rk.exhaustion_at_pct.clamp(0.0, 100.0) as f32 / 100.0) * iw;
            if now_x > ix + 0.5 {
                let ep = rounded_rect_path(ix, ty, (now_x - ix).max(3.0), 6.0, 3.0);
                let mut ept = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                ept.set_color_rgba8(255, 255, 255, 46);
                pixmap.fill_path(&ep, &ept, FillRule::Winding, ts, None);
            }
            if ex_x > now_x + 1.0 {
                // Hatched runway stripe (-45deg) clipped cleanly with a Mask.
                if let (Some(rw_rect), Some(mut rw_mask)) = (
                    Rect::from_xywh(now_x, ty, ex_x - now_x, 6.0),
                    Mask::new(pw, ph),
                ) {
                    rw_mask.fill_path(
                        &PathBuilder::from_rect(rw_rect),
                        FillRule::Winding,
                        true,
                        ts,
                    );
                    rw_mask.intersect_path(&tr, FillRule::Winding, true, ts);
                    let mut pb = PathBuilder::new();
                    let mut sx = now_x - 8.0;
                    while sx < ex_x + 8.0 {
                        pb.move_to(sx, ty + 7.0);
                        pb.line_to(sx + 8.0, ty - 1.0);
                        sx += 5.0;
                    }
                    if let Some(stripe_path) = pb.finish() {
                        let mut hp = Paint {
                            anti_alias: true,
                            ..Default::default()
                        };
                        hp.set_color_rgba8(runway[0], runway[1], runway[2], 217);
                        pixmap.stroke_path(
                            &stripe_path,
                            &hp,
                            &Stroke {
                                width: 1.8,
                                ..Default::default()
                            },
                            ts,
                            Some(&rw_mask),
                        );
                    }
                }
            }

            self.draw_timeline_dot(&mut pixmap, now_x, ty + 3.0, PLAN, ts);
            self.draw_timeline_dot(&mut pixmap, ex_x, ty + 3.0, runway, ts);

            y += 80.0 + 8.0;
        }

        // ------------------------------------------------------------------
        // F · Footer (18px)
        // ------------------------------------------------------------------
        let mut fx = x0;
        let as_of_w = self.draw_text_clipped(
            &mut pixmap,
            &model.footer.as_of,
            fx,
            y + 2.5,
            10.5,
            Weight::SEMIBOLD,
            TEXT_3,
            140.0,
            scale,
        );
        fx += as_of_w + 8.0;

        if let Some(ref badge) = model.footer.session_badge {
            let bw = (self.measure_text_width(badge, 10.0, Weight::SEMIBOLD, scale) + 12.0).ceil();
            let brect = LogicalRect::new(fx, y + 1.0, bw, 16.0);
            let bp = rounded_rect_path(
                brect.x + 0.5,
                brect.y + 0.5,
                brect.w - 1.0,
                brect.h - 1.0,
                8.0,
            );
            let mut bdp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bdp.set_color_rgba8(
                HAIRLINE_STRONG[0],
                HAIRLINE_STRONG[1],
                HAIRLINE_STRONG[2],
                HAIRLINE_STRONG[3],
            );
            pixmap.stroke_path(
                &bp,
                &bdp,
                &Stroke {
                    width: 1.0,
                    ..Default::default()
                },
                ts,
                None,
            );
            self.draw_text(
                &mut pixmap,
                badge,
                fx + 6.0,
                y + 2.5,
                10.0,
                Weight::SEMIBOLD,
                TEXT_2,
                scale,
            );
            if let Some(ref tip) = model.footer.session_badge_tooltip {
                hit_map.push_tooltip("popover:session-badge", brect, tip.clone());
            }
            fx += bw + 8.0;
        }

        // Vector ⓘ legend button (18x18)
        let legend_rect = LogicalRect::new(fx, y, 18.0, 18.0);
        let legend_hov = interaction.hovered_control == Some(ControlId::PopoverLegend);
        let legend_foc = interaction.ring_on(&ControlId::PopoverLegend);
        let info_col = if legend_hov || interaction.legend_open {
            TEXT_1
        } else {
            TEXT_3
        };
        self.draw_info_icon(
            &mut pixmap,
            legend_rect.x + 9.0,
            legend_rect.y + 9.0,
            info_col,
            ts,
        );
        if legend_foc {
            self.draw_focus_ring(&mut pixmap, legend_rect, 5.0, ts);
        }
        hit_map.push_control(InteractiveRegion {
            id: ControlId::PopoverLegend,
            rect: legend_rect,
            cursor: CursorKind::Hand,
            enabled: true,
            focusable: true,
            tooltip: None,
        });

        // Optional weekly plan link on the right
        if let Some(ref link_label) = model.footer.weekly_plan_link {
            let lw_btn =
                (self.measure_text_width(link_label, 11.0, Weight::BOLD, scale) + 12.0).ceil();
            let link_rect = LogicalRect::new(x0 + cw - lw_btn, y, lw_btn, 18.0);
            let link_hov = interaction.hovered_control == Some(ControlId::PopoverWeeklyPlan);
            let link_foc = interaction.ring_on(&ControlId::PopoverWeeklyPlan);
            if link_hov {
                let lp = rounded_rect_path(link_rect.x, link_rect.y, link_rect.w, link_rect.h, 5.0);
                let mut lbg = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                lbg.set_color_rgba8(SAFE_TINT[0], SAFE_TINT[1], SAFE_TINT[2], SAFE_TINT[3]);
                pixmap.fill_path(&lp, &lbg, FillRule::Winding, ts, None);
            }
            self.draw_text(
                &mut pixmap,
                link_label,
                link_rect.x + 6.0,
                link_rect.y + 2.5,
                11.0,
                Weight::BOLD,
                SAFE,
                scale,
            );
            if link_foc {
                self.draw_focus_ring(&mut pixmap, link_rect, 5.0, ts);
            }
            hit_map.push_control(InteractiveRegion {
                id: ControlId::PopoverWeeklyPlan,
                rect: link_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: None,
            });
        }

        // ------------------------------------------------------------------
        // Inline Legend Bubble (drawn on top, never changes popover height)
        // ------------------------------------------------------------------
        if interaction.legend_open && !model.footer.legend_lines.is_empty() {
            let line_h = 15.0f32;
            let line_gap = 2.0f32;
            let n = model.footer.legend_lines.len() as f32;
            let bh = 14.0 + n * line_h + (n - 1.0).max(0.0) * line_gap;
            let by = (lh - 31.0 - bh).max(8.0);
            let bx = 10.0f32;
            let bw = lw - 20.0;

            // Subtle drop shadow
            let sh = rounded_rect_path(bx, by + 3.0, bw, bh, 8.0);
            let mut sp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            sp.set_color_rgba8(0, 0, 0, 115);
            pixmap.fill_path(&sh, &sp, FillRule::Winding, ts, None);

            let bp = rounded_rect_path(bx + 0.5, by + 0.5, bw - 1.0, bh - 1.0, 8.0);
            let mut bgp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bgp.set_color_rgba8(SURFACE_3[0], SURFACE_3[1], SURFACE_3[2], 255);
            pixmap.fill_path(&bp, &bgp, FillRule::Winding, ts, None);

            let mut bdp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bdp.set_color_rgba8(
                HAIRLINE_STRONG[0],
                HAIRLINE_STRONG[1],
                HAIRLINE_STRONG[2],
                HAIRLINE_STRONG[3],
            );
            pixmap.stroke_path(
                &bp,
                &bdp,
                &Stroke {
                    width: 1.0,
                    ..Default::default()
                },
                ts,
                None,
            );

            for (i, line) in model.footer.legend_lines.iter().enumerate() {
                let ly = by + 7.0 + i as f32 * (line_h + line_gap);
                self.draw_text_clipped(
                    &mut pixmap,
                    line,
                    bx + 10.0,
                    ly,
                    11.0,
                    Weight::SEMIBOLD,
                    TEXT_2,
                    bw - 20.0,
                    scale,
                );
            }
        }

        composite_popover_outer_shadow(&pixmap, lw, lh, scale)
    }

    fn draw_timeline_dot(
        &self,
        pixmap: &mut Pixmap,
        cx: f32,
        cy: f32,
        col: [u8; 4],
        ts: Transform,
    ) {
        if let Some(halo) = PathBuilder::from_circle(cx, cy, 7.0) {
            let mut hp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            hp.set_color_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 255);
            pixmap.fill_path(&halo, &hp, FillRule::Winding, ts, None);
        }
        if let Some(dot) = PathBuilder::from_circle(cx, cy, 5.0) {
            let mut dp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            dp.set_color_rgba8(col[0], col[1], col[2], col[3]);
            pixmap.fill_path(&dot, &dp, FillRule::Winding, ts, None);
        }
    }

    fn draw_info_icon(&self, pixmap: &mut Pixmap, cx: f32, cy: f32, col: [u8; 4], ts: Transform) {
        if let Some(ring) = PathBuilder::from_circle(cx, cy, 5.5) {
            let mut rp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            rp.set_color_rgba8(col[0], col[1], col[2], col[3]);
            pixmap.stroke_path(
                &ring,
                &rp,
                &Stroke {
                    width: 1.15,
                    ..Default::default()
                },
                ts,
                None,
            );
        }
        if let Some(dot) = PathBuilder::from_circle(cx, cy - 2.3, 0.85) {
            let mut dp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            dp.set_color_rgba8(col[0], col[1], col[2], col[3]);
            pixmap.fill_path(&dot, &dp, FillRule::Winding, ts, None);
        }
        self.fill_rect_rgba(pixmap, cx - 0.65, cy - 0.4, 1.3, 3.6, col, ts);
    }

    fn wrap_text_lines(
        &mut self,
        text: &str,
        font_size: f32,
        weight: Weight,
        max_w: f32,
        max_lines: usize,
        scale: f32,
    ) -> Vec<String> {
        if self.measure_text_width(text, font_size, weight, scale) <= max_w {
            return vec![text.to_string()];
        }
        let mut lines = Vec::new();
        let mut current = String::new();
        for word in text.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if self.measure_text_width(&candidate, font_size, weight, scale) <= max_w
                || current.is_empty()
            {
                current = candidate;
            } else {
                lines.push(current);
                current = word.to_string();
            }
            if lines.len() >= max_lines {
                break;
            }
        }
        if !current.is_empty() && lines.len() < max_lines {
            lines.push(current);
        }
        if lines.is_empty() {
            lines.push(text.to_string());
        }
        lines
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_ring_gauge(
        &self,
        pixmap: &mut Pixmap,
        cx: f32,
        cy: f32,
        outer_r: f32,
        stroke_w: f32,
        remaining_pct: f32,
        fill_col: [u8; 4],
        planned_pct: Option<f32>,
        ts: Transform,
    ) {
        let mid_r = outer_r - stroke_w * 0.5;
        // Full track ring
        if let Some(track) = PathBuilder::from_circle(cx, cy, mid_r) {
            let mut tp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            tp.set_color_rgba8(TRACK[0], TRACK[1], TRACK[2], 255);
            pixmap.stroke_path(
                &track,
                &tp,
                &Stroke {
                    width: stroke_w,
                    ..Default::default()
                },
                ts,
                None,
            );
        }

        // Conic fill arc starting from 12 o'clock (-PI/2) clockwise
        let frac = (remaining_pct / 100.0).clamp(0.0, 1.0);
        if frac > 0.001 {
            let mut fp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            fp.set_color_rgba8(fill_col[0], fill_col[1], fill_col[2], fill_col[3]);
            if frac >= 0.999 {
                if let Some(full) = PathBuilder::from_circle(cx, cy, mid_r) {
                    pixmap.stroke_path(
                        &full,
                        &fp,
                        &Stroke {
                            width: stroke_w,
                            ..Default::default()
                        },
                        ts,
                        None,
                    );
                }
            } else {
                let start = -std::f32::consts::FRAC_PI_2;
                let sweep = frac * std::f32::consts::TAU;
                let steps = ((sweep / 0.12).ceil() as usize).max(8);
                let mut pb = PathBuilder::new();
                for i in 0..=steps {
                    let a = start + sweep * (i as f32 / steps as f32);
                    let px = cx + mid_r * a.cos();
                    let py = cy + mid_r * a.sin();
                    if i == 0 {
                        pb.move_to(px, py);
                    } else {
                        pb.line_to(px, py);
                    }
                }
                if let Some(arc_path) = pb.finish() {
                    pixmap.stroke_path(
                        &arc_path,
                        &fp,
                        &Stroke {
                            width: stroke_w,
                            line_cap: LineCap::Butt,
                            ..Default::default()
                        },
                        ts,
                        None,
                    );
                }
            }
        }

        // Inner disc (#15171c + 1px rgba(255,255,255,7%) border)
        let inner_r = outer_r - stroke_w;
        if let Some(disc) = PathBuilder::from_circle(cx, cy, inner_r) {
            let mut dp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            dp.set_color_rgba8(0x15, 0x17, 0x1c, 255);
            pixmap.fill_path(&disc, &dp, FillRule::Winding, ts, None);

            let mut bp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bp.set_color_rgba8(255, 255, 255, 18);
            pixmap.stroke_path(
                &disc,
                &bp,
                &Stroke {
                    width: 1.0,
                    ..Default::default()
                },
                ts,
                None,
            );
        }

        // Optional radial I-shaped plan tick
        if let Some(planned) = planned_pct {
            let angle = -std::f32::consts::FRAC_PI_2
                + (planned.clamp(0.0, 100.0) / 100.0) * std::f32::consts::TAU;
            let (s, c) = angle.sin_cos();
            let r_in = outer_r - stroke_w - 1.5;
            let r_out = outer_r + 1.5;
            let mut pb = PathBuilder::new();
            pb.move_to(cx + r_in * c, cy + r_in * s);
            pb.line_to(cx + r_out * c, cy + r_out * s);
            if let Some(tick) = pb.finish() {
                let mut halo = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                halo.set_color_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 204);
                pixmap.stroke_path(
                    &tick,
                    &halo,
                    &Stroke {
                        width: 4.0,
                        line_cap: LineCap::Round,
                        ..Default::default()
                    },
                    ts,
                    None,
                );
                let mut tp = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                tp.set_color_rgba8(PLAN[0], PLAN[1], PLAN[2], 255);
                pixmap.stroke_path(
                    &tick,
                    &tp,
                    &Stroke {
                        width: 2.0,
                        line_cap: LineCap::Round,
                        ..Default::default()
                    },
                    ts,
                    None,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_peek_toggle(
        &self,
        pixmap: &mut Pixmap,
        rect: LogicalRect,
        highlight_t: f32,
        rotation_t: f32,
        focused: bool,
        card_hovered: bool,
        ts: Transform,
    ) {
        let hi = highlight_t.clamp(0.0, 1.0);
        let bg_a = (20.0 * hi).round().clamp(0.0, 255.0) as u8;
        if bg_a > 0 {
            let bg_path = rounded_rect_path(rect.x, rect.y, rect.w, rect.h, 6.0);
            let mut bp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bp.set_color_rgba8(255, 255, 255, bg_a);
            pixmap.fill_path(&bg_path, &bp, FillRule::Winding, ts, None);
        }
        let base_col = if card_hovered { TEXT_2 } else { TEXT_3 };
        let col = lerp_rgba(base_col, TEXT_1, hi);
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let angle = rotation_t.clamp(0.0, 1.0) * std::f32::consts::PI;
        let (sin_a, cos_a) = angle.sin_cos();
        let rot = |dx: f32, dy: f32| (cx + dx * cos_a - dy * sin_a, cy + dx * sin_a + dy * cos_a);
        let (x0, y0) = rot(-3.0, -1.5);
        let (x1, y1) = rot(0.0, 1.5);
        let (x2, y2) = rot(3.0, -1.5);
        let mut pb = PathBuilder::new();
        pb.move_to(x0, y0);
        pb.line_to(x1, y1);
        pb.line_to(x2, y2);
        if let Some(chev) = pb.finish() {
            let mut cp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            cp.set_color_rgba8(col[0], col[1], col[2], col[3]);
            pixmap.stroke_path(
                &chev,
                &cp,
                &Stroke {
                    width: 1.6,
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                },
                ts,
                None,
            );
        }
        if focused {
            self.draw_focus_ring(pixmap, rect, 5.0, ts);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_provider_meta_right_aligned(
        &mut self,
        pixmap: &mut Pixmap,
        meta: &ProviderMetaModel,
        min_x: f32,
        right_x: f32,
        cy: f32,
        key_prefix: &str,
        scale: f32,
        ts: Transform,
        hit_map: &mut OverlayHitMap,
    ) {
        self.draw_provider_meta_right_aligned_shifted(
            pixmap, meta, min_x, right_x, cy, 0.0, key_prefix, scale, ts, hit_map,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_provider_meta_right_aligned_shifted(
        &mut self,
        pixmap: &mut Pixmap,
        meta: &ProviderMetaModel,
        min_x: f32,
        right_x: f32,
        cy: f32,
        client_y_offset: f32,
        key_prefix: &str,
        scale: f32,
        ts: Transform,
        hit_map: &mut OverlayHitMap,
    ) {
        let mut rx = right_x;

        // 1. FreshnessIndicator (right-most)
        if let Some(ref fresh) = meta.freshness {
            let text_w = fresh
                .compact_text
                .as_deref()
                .map(|t| self.measure_text_width(t, 10.5, Weight::SEMIBOLD, scale) + 5.0)
                .unwrap_or(0.0);
            let total_w = 6.0 + text_w;
            let fx = rx - total_w;
            if fx >= min_x {
                let dot_col = if fresh.is_stale { WARN } else { SAFE };
                if let Some(halo) = PathBuilder::from_circle(fx + 3.0, cy, 6.0) {
                    let mut hp = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    hp.set_color_rgba8(dot_col[0], dot_col[1], dot_col[2], 31);
                    pixmap.fill_path(&halo, &hp, FillRule::Winding, ts, None);
                }
                if let Some(dot) = PathBuilder::from_circle(fx + 3.0, cy, 3.0) {
                    let mut dp = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    dp.set_color_rgba8(dot_col[0], dot_col[1], dot_col[2], 255);
                    pixmap.fill_path(&dot, &dp, FillRule::Winding, ts, None);
                }
                if let Some(ref ct) = fresh.compact_text {
                    self.draw_text(
                        pixmap,
                        ct,
                        fx + 11.0,
                        cy - 6.0,
                        10.5,
                        Weight::SEMIBOLD,
                        WARN,
                        scale,
                    );
                }
                hit_map.push_tooltip(
                    format!("meta:fresh:{key_prefix}"),
                    LogicalRect::new(fx - 2.0, client_y_offset + cy - 9.0, total_w + 4.0, 18.0),
                    fresh.label.clone(),
                );
                rx = fx - 7.0;
            }
        }

        // 2. SessionConsentHint
        if let (Some(ref lbl), Some(ref hint)) =
            (&meta.session_consent_label, &meta.session_consent_hint)
        {
            let avail = rx - min_x;
            if avail > 28.0 {
                let tw = self
                    .measure_text_width(lbl, 10.5, Weight::SEMIBOLD, scale)
                    .min(avail)
                    .min(150.0);
                let sx = rx - tw;
                self.draw_text_clipped(
                    pixmap,
                    lbl,
                    sx,
                    cy - 6.0,
                    10.5,
                    Weight::SEMIBOLD,
                    TEXT_3,
                    tw,
                    scale,
                );
                hit_map.push_tooltip(
                    format!("meta:consent:{key_prefix}"),
                    LogicalRect::new(sx, client_y_offset + cy - 9.0, tw, 18.0),
                    hint.clone(),
                );
                rx = sx - 7.0;
            }
        }

        // 3. ExtraUsageChip
        if let Some(ref chip) = meta.extra_usage {
            let avail = rx - min_x;
            if avail > 32.0 {
                self.draw_extra_usage_chip(
                    pixmap,
                    chip,
                    rx,
                    cy,
                    avail.min(112.0),
                    client_y_offset,
                    key_prefix,
                    scale,
                    ts,
                    hit_map,
                );
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_extra_usage_chip(
        &mut self,
        pixmap: &mut Pixmap,
        chip: &ExtraUsageChipModel,
        right_x: f32,
        cy: f32,
        max_w: f32,
        client_y_offset: f32,
        key_prefix: &str,
        scale: f32,
        ts: Transform,
        hit_map: &mut OverlayHitMap,
    ) {
        let tw = self
            .measure_text_width(&chip.text, 10.5, Weight::SEMIBOLD, scale)
            .min((max_w - 14.0).max(16.0));
        let cw = tw + 14.0;
        let ch = 18.0f32;
        let cx = right_x - cw;
        let cy0 = cy - ch * 0.5;
        let (fg, bg, border) = match chip.status {
            ExtraUsageStatus::Active => (
                [0xc9, 0xd3, 0xff, 255],
                [0x9e, 0xa9, 0xff, 33],
                [0x9e, 0xa9, 0xff, 56],
            ),
            ExtraUsageStatus::LimitReached => (
                [0xff, 0xc2, 0xc3, 255],
                DANGER_SOFT,
                [DANGER[0], DANGER[1], DANGER[2], 77],
            ),
            ExtraUsageStatus::SpendManaged => (TEXT_2, [255, 255, 255, 13], HAIRLINE_STRONG),
        };
        let path = rounded_rect_path(cx + 0.5, cy0 + 0.5, cw - 1.0, ch - 1.0, 9.0);
        let mut bp = Paint {
            anti_alias: true,
            ..Default::default()
        };
        bp.set_color_rgba8(bg[0], bg[1], bg[2], bg[3]);
        pixmap.fill_path(&path, &bp, FillRule::Winding, ts, None);
        let mut bdp = Paint {
            anti_alias: true,
            ..Default::default()
        };
        bdp.set_color_rgba8(border[0], border[1], border[2], border[3]);
        pixmap.stroke_path(
            &path,
            &bdp,
            &Stroke {
                width: 1.0,
                ..Default::default()
            },
            ts,
            None,
        );
        self.draw_text_clipped(
            pixmap,
            &chip.text,
            cx + 7.0,
            cy0 + 2.5,
            10.5,
            Weight::SEMIBOLD,
            fg,
            tw,
            scale,
        );
        hit_map.push_tooltip(
            format!("meta:extra:{key_prefix}"),
            LogicalRect::new(cx, client_y_offset + cy0, cw, ch),
            chip.full_label.clone(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_centered_2lines(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        center_x: f32,
        y: f32,
        font_size: f32,
        line_h: f32,
        weight: Weight,
        rgba: [u8; 4],
        max_w: f32,
        scale: f32,
    ) {
        let lines = self.wrap_text_lines(text, font_size, weight, max_w, 2, scale);
        for (i, line) in lines.iter().enumerate() {
            let tw = self.measure_text_width(line, font_size, weight, scale);
            self.draw_text_clipped(
                pixmap,
                line,
                center_x - tw.min(max_w) * 0.5,
                y + i as f32 * line_h,
                font_size,
                weight,
                rgba,
                max_w,
                scale,
            );
        }
    }

    /// Renders Middle mode (empty guide, single lane, or multi-provider strips) and populates `hit_map`.
    pub fn render_middle(
        &mut self,
        model: &MiddleOverlayModel,
        interaction: &PaintInteraction,
        scale: f32,
        hit_map: &mut OverlayHitMap,
    ) -> &Pixmap {
        hit_map.clear();
        let lw = model.width as f32;
        let lh = model.height as f32;
        let pw = (lw * scale).round().max(1.0) as u32;
        let ph = (lh * scale).round().max(1.0) as u32;
        let mut pixmap = self.ensure_pixmap(pw, ph);
        let ts = Transform::from_scale(scale, scale);

        self.draw_card_shell(&mut pixmap, lw, lh, 14.0, ts);
        self.draw_refresh_pulse(
            &mut pixmap,
            lw,
            14.0,
            interaction.transitions.refresh_pulse.unwrap_or(0.0),
            ts,
        );

        if let Some(ref guide) = model.empty_guide {
            // Empty guide: padding 9px 30px 9px 13px, flex row center gap 10px
            let text_x = 13.0f32;
            let btn_w =
                (self.measure_text_width(&guide.action_label, 11.5, Weight::SEMIBOLD, scale)
                    + 20.0)
                    .ceil()
                    .max(66.0);
            let btn_x = lw - 30.0 - btn_w;
            let btn_y = (lh - 26.0) * 0.5;
            let copy_max_w = (btn_x - 10.0 - text_x).max(40.0);

            self.draw_text_clipped(
                &mut pixmap,
                "QuotaPacer",
                text_x,
                lh * 0.5 - 15.0,
                13.0,
                Weight::BOLD,
                TEXT_1,
                copy_max_w,
                scale,
            );
            self.draw_text_clipped(
                &mut pixmap,
                &guide.title,
                text_x,
                lh * 0.5 + 2.0,
                11.5,
                Weight::SEMIBOLD,
                TEXT_2,
                copy_max_w,
                scale,
            );

            let btn_rect = LogicalRect::new(btn_x, btn_y, btn_w, 26.0);
            self.draw_button(
                &mut pixmap,
                btn_rect,
                &guide.action_label,
                ButtonStyle::Soft,
                11.5,
                interaction.hovered_control.as_ref() == Some(&ControlId::OpenSettings),
                interaction.ring_on(&ControlId::OpenSettings),
                false,
                scale,
                ts,
            );
            hit_map.push_control(InteractiveRegion {
                id: ControlId::OpenSettings,
                rect: btn_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: None,
            });

            let menu_rect = LogicalRect::new(lw - 2.0 - 28.0, 4.0, 28.0, 28.0);
            self.draw_more_button(
                &mut pixmap,
                menu_rect,
                false,
                interaction.more_menu_hover_t(),
                interaction.more_menu_press_t(),
                1.0,
                interaction.ring_on(&ControlId::MoreMenu),
                ts,
            );
            hit_map.push_control(InteractiveRegion {
                id: ControlId::MoreMenu,
                rect: menu_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: Some(model.more_menu_label.clone()),
            });
            return self.store_pixmap(pixmap);
        }

        // Right middle-gutter (28px wide) holding 24x24 ⋯ button and optional hidden risk dot
        let gutter_x = lw - 28.0;
        let menu_top = if model.single.is_some() { 8.0 } else { 7.0 };
        let menu_rect = LogicalRect::new(gutter_x + 2.0, menu_top, 24.0, 24.0);
        self.draw_more_button(
            &mut pixmap,
            menu_rect,
            false,
            interaction.more_menu_hover_t(),
            interaction.more_menu_press_t(),
            1.0,
            interaction.ring_on(&ControlId::MoreMenu),
            ts,
        );
        hit_map.push_control(InteractiveRegion {
            id: ControlId::MoreMenu,
            rect: menu_rect,
            cursor: CursorKind::Hand,
            enabled: true,
            focusable: true,
            tooltip: Some(model.more_menu_label.clone()),
        });

        if let Some(ref risk_label) = model.hidden_risk_label {
            let dot_cx = gutter_x + 14.0;
            let dot_cy = menu_top + 24.0 + 14.0;
            let hit_rect = LogicalRect::new(dot_cx - 12.0, dot_cy - 12.0, 24.0, 24.0);
            let hovered = interaction.hovered_control.as_ref() == Some(&ControlId::HiddenRisk);
            let focused = interaction.ring_on(&ControlId::HiddenRisk);
            if hovered {
                if let Some(halo) = PathBuilder::from_circle(dot_cx, dot_cy, 9.0) {
                    let mut hp = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    hp.set_color_rgba8(DANGER[0], DANGER[1], DANGER[2], 46);
                    pixmap.fill_path(&halo, &hp, FillRule::Winding, ts, None);
                }
            }
            self.draw_risk_dot(&mut pixmap, dot_cx, dot_cy, 4.0, ts);
            if focused {
                self.draw_focus_ring(&mut pixmap, hit_rect, 10.0, ts);
            }
            hit_map.push_control(InteractiveRegion {
                id: ControlId::HiddenRisk,
                rect: hit_rect,
                cursor: CursorKind::Hand,
                enabled: true,
                focusable: true,
                tooltip: Some(risk_label.clone()),
            });
        }

        if let Some(ref single) = model.single {
            // Padding: 9px 30px 9px 13px
            let content_x = 13.0f32;
            let content_right = lw - 30.0;
            let content_w = content_right - content_x;
            let icon_alpha = if single.is_stale { 140 } else { 255 };

            if single.is_status {
                let mut cx = content_x;
                self.draw_provider_icon(
                    &mut pixmap,
                    single.provider,
                    cx,
                    11.0,
                    14.0,
                    [TEXT_1[0], TEXT_1[1], TEXT_1[2], icon_alpha],
                    ts,
                );
                cx += 20.0;
                let action_w = single.action.as_ref().map_or(0.0, |a| {
                    (self.measure_text_width(&a.label, 10.5, Weight::SEMIBOLD, scale) + 14.0)
                        .ceil()
                        .max(54.0)
                });
                let title_right = if action_w > 0.0 {
                    content_right - action_w - 8.0
                } else {
                    content_right
                };
                cx += self.draw_text_clipped(
                    &mut pixmap,
                    &single.provider_name,
                    cx,
                    10.5,
                    12.5,
                    Weight::BOLD,
                    TEXT_1,
                    (title_right - cx).max(20.0),
                    scale,
                );
                cx += 6.0;
                cx += self.draw_text(
                    &mut pixmap,
                    "·",
                    cx,
                    10.5,
                    12.5,
                    Weight::SEMIBOLD,
                    TEXT_3,
                    scale,
                );
                cx += 6.0;
                if let Some(ref st) = single.status_title {
                    self.draw_text_clipped(
                        &mut pixmap,
                        st,
                        cx,
                        11.5,
                        11.0,
                        Weight::SEMIBOLD,
                        TEXT_1,
                        (title_right - cx).max(20.0),
                        scale,
                    );
                }

                if let Some(ref action) = single.action {
                    let btn_rect = LogicalRect::new(content_right - action_w, 9.0, action_w, 22.0);
                    let (id, style) = match single.action_kind {
                        Some(MiddleActionKind::OpenClaudeSettings) => (
                            ControlId::OpenClaudeSettings(single.provider),
                            ButtonStyle::Primary,
                        ),
                        _ => (ControlId::CliChoose(single.provider), ButtonStyle::Soft),
                    };
                    self.draw_button(
                        &mut pixmap,
                        btn_rect,
                        &action.label,
                        style,
                        10.5,
                        interaction.hovered_control.as_ref() == Some(&id),
                        interaction.ring_on(&id),
                        action.pending,
                        scale,
                        ts,
                    );
                    hit_map.push_control(InteractiveRegion {
                        id,
                        rect: btn_rect,
                        cursor: if action.pending {
                            CursorKind::Wait
                        } else {
                            CursorKind::Hand
                        },
                        enabled: !action.pending,
                        focusable: true,
                        tooltip: single.status_detail.clone(),
                    });
                }

                if let Some(ref detail) = single.status_detail {
                    self.draw_text_wrapped_2lines(
                        &mut pixmap,
                        detail,
                        content_x,
                        33.0,
                        11.0,
                        14.0,
                        Weight::SEMIBOLD,
                        TEXT_2,
                        content_w,
                        scale,
                    );
                    hit_map.push_tooltip(
                        format!("middle:status:{}", single.provider.as_str()),
                        LogicalRect::new(content_x, 30.0, content_w, 34.0),
                        detail.clone(),
                    );
                }
            } else {
                // Row 1 (y=9..27): [icon 14] [name] · [windowLabel] ... [weeklyChip 54px]
                let chip_w = if single
                    .weekly_chip
                    .as_ref()
                    .is_some_and(|c| c.out_at.is_some())
                {
                    116.0
                } else {
                    54.0
                };
                let chip_x = content_right - chip_w;
                let title_max_x = if single.weekly_chip.is_some() {
                    chip_x - 8.0
                } else {
                    content_right
                };
                let mut cx = content_x;
                self.draw_provider_icon(
                    &mut pixmap,
                    single.provider,
                    cx,
                    11.0,
                    14.0,
                    [TEXT_1[0], TEXT_1[1], TEXT_1[2], icon_alpha],
                    ts,
                );
                cx += 20.0;
                cx += self.draw_text_clipped(
                    &mut pixmap,
                    &single.provider_name,
                    cx,
                    10.5,
                    12.5,
                    Weight::BOLD,
                    TEXT_1,
                    (title_max_x - cx).max(20.0),
                    scale,
                );
                if let Some(ref wlbl) = single.window_label {
                    cx += 6.0;
                    cx += self.draw_text(
                        &mut pixmap,
                        "·",
                        cx,
                        10.5,
                        12.5,
                        Weight::SEMIBOLD,
                        TEXT_3,
                        scale,
                    );
                    cx += 6.0;
                    self.draw_text_clipped(
                        &mut pixmap,
                        wlbl,
                        cx,
                        10.5,
                        12.5,
                        Weight::SEMIBOLD,
                        TEXT_2,
                        (title_max_x - cx).max(20.0),
                        scale,
                    );
                }

                if let Some(ref chip) = single.weekly_chip {
                    let chip_rect = LogicalRect::new(chip_x, 7.0, chip_w, 22.0);
                    self.draw_weekly_chip(&mut pixmap, chip_rect, chip, scale, ts);
                    hit_map.push_tooltip(
                        format!("middle:weekly:{}", single.provider.as_str()),
                        chip_rect,
                        chip.label.clone(),
                    );
                }

                // Row 2: gauge + right-aligned 16px value (44px col, 9px gap)
                let gauge_w = content_w - 44.0 - 9.0;
                if let Some(ref gauge) = single.gauge {
                    self.draw_pace_gauge(&mut pixmap, content_x, 38.5, gauge_w, 5.0, gauge, ts);
                    if let Some(ref val) = single.value {
                        let vw = self.measure_text_width(val, 16.0, Weight::BOLD, scale);
                        let col = usage_tone_color(gauge.tone);
                        self.draw_text(
                            &mut pixmap,
                            val,
                            (content_right - vw).max(content_x + gauge_w + 4.0),
                            31.5,
                            16.0,
                            Weight::BOLD,
                            col,
                            scale,
                        );
                    }
                }

                // Meta line (y=51): verdict (withDetail) · timing
                let mut mx = content_x;
                if let Some(ref verdict) = single.verdict {
                    mx += self.draw_verdict(
                        &mut pixmap,
                        verdict,
                        true,
                        mx,
                        51.0,
                        11.0,
                        11.0,
                        (content_right - mx).max(20.0),
                        scale,
                        ts,
                    );
                }
                // The full reset time remains in the tooltip and accessible name.
                if let Some(timing) = single.timing.as_ref().filter(|_| {
                    !single
                        .verdict
                        .as_ref()
                        .is_some_and(|v| v.tone == VerdictTone::Warn && v.detail.is_some())
                }) {
                    mx += 5.0;
                    mx += self.draw_text(
                        &mut pixmap,
                        "·",
                        mx,
                        51.0,
                        11.0,
                        Weight::SEMIBOLD,
                        TEXT_3,
                        scale,
                    );
                    mx += 5.0;
                    let col = if single.is_stale { WARN } else { TEXT_3 };
                    self.draw_text_clipped(
                        &mut pixmap,
                        timing,
                        mx,
                        51.0,
                        11.0,
                        Weight::SEMIBOLD,
                        col,
                        (content_right - mx).max(20.0),
                        scale,
                    );
                }

                hit_map.push_tooltip(
                    format!("middle:single:{}", single.provider.as_str()),
                    LogicalRect::new(content_x, 31.0, content_w, 32.0),
                    single.aria_label.clone(),
                );
            }

            return self.store_pixmap(pixmap);
        }

        // Multi-provider Middle strips (padding 6px 28px 6px 11px, 36px per strip)
        let left_x = 11.0f32;
        let right_x = lw - 28.0;
        let strip_w = right_x - left_x;
        let lane_h = model.lane_height as f32;

        for (idx, strip) in model.strips.iter().enumerate() {
            let y = 6.0 + idx as f32 * lane_h;
            if idx > 0 {
                self.fill_rect_rgba(&mut pixmap, left_x, y, strip_w, 1.0, HAIRLINE, ts);
            }

            let cy = y + lane_h * 0.5;
            let icon_alpha = if strip.is_stale { 140 } else { 255 };
            self.draw_provider_icon(
                &mut pixmap,
                strip.provider,
                left_x,
                cy - 7.0,
                14.0,
                [TEXT_1[0], TEXT_1[1], TEXT_1[2], icon_alpha],
                ts,
            );

            if strip.is_status {
                let action_w = strip.action.as_ref().map_or(0.0, |a| {
                    (self.measure_text_width(&a.label, 10.5, Weight::SEMIBOLD, scale) + 14.0)
                        .ceil()
                        .max(54.0)
                });
                let title_x = left_x + 20.0;
                let title_w =
                    (right_x - action_w - if action_w > 0.0 { 6.0 } else { 0.0 } - title_x)
                        .max(20.0);
                if let Some(ref st) = strip.status_title {
                    self.draw_text_clipped(
                        &mut pixmap,
                        st,
                        title_x,
                        cy - 6.5,
                        11.5,
                        Weight::SEMIBOLD,
                        TEXT_2,
                        title_w,
                        scale,
                    );
                }
                if let Some(ref action) = strip.action {
                    let btn_rect = LogicalRect::new(right_x - action_w, cy - 11.0, action_w, 22.0);
                    let (id, style) = match strip.action_kind {
                        Some(MiddleActionKind::OpenClaudeSettings) => (
                            ControlId::OpenClaudeSettings(strip.provider),
                            ButtonStyle::Primary,
                        ),
                        _ => (ControlId::CliChoose(strip.provider), ButtonStyle::Soft),
                    };
                    self.draw_button(
                        &mut pixmap,
                        btn_rect,
                        &action.label,
                        style,
                        10.5,
                        interaction.hovered_control.as_ref() == Some(&id),
                        interaction.ring_on(&id),
                        action.pending,
                        scale,
                        ts,
                    );
                    hit_map.push_control(InteractiveRegion {
                        id,
                        rect: btn_rect,
                        cursor: if action.pending {
                            CursorKind::Wait
                        } else {
                            CursorKind::Hand
                        },
                        enabled: !action.pending,
                        focusable: true,
                        tooltip: Some(strip.aria_label.clone()),
                    });
                }
                hit_map.push_tooltip(
                    format!("middle:strip:{}", strip.provider.as_str()),
                    LogicalRect::new(left_x, y, strip_w, lane_h),
                    strip.aria_label.clone(),
                );
                continue;
            }

            // Reserve the whole timestamp and chip before sizing the gauge.
            let period_x = left_x + 20.0;
            let gauge_x = period_x + 22.0;
            let stacked = strip
                .weekly_chip
                .as_ref()
                .is_some_and(|c| c.out_at.is_some());
            let chip_w = if stacked { 62.0 } else { 54.0 };
            let chip_x = right_x - chip_w;
            let cd_right = chip_x - 6.0;
            let cw = strip.countdown_text.as_ref().map_or(0.0, |cd| {
                self.measure_text_width(cd, 10.5, Weight::SEMIBOLD, scale)
            });
            let val_right = cd_right - cw.max(50.0) - 6.0;
            let val_w = strip.value.as_ref().map_or(0.0, |v| {
                self.measure_text_width(v, 13.0, Weight::BOLD, scale)
            }) + if strip.alert { 14.0 } else { 0.0 };
            let gauge_w = (val_right - val_w.max(40.0) - 6.0 - gauge_x).max(0.0);

            if let Some(ref period) = strip.period {
                self.draw_text_clipped(
                    &mut pixmap,
                    period,
                    period_x,
                    cy - 5.5,
                    10.0,
                    Weight::BOLD,
                    TEXT_2,
                    18.0,
                    scale,
                );
            }

            if let Some(ref gauge) = strip.gauge {
                self.draw_pace_gauge(&mut pixmap, gauge_x, cy - 2.5, gauge_w, 5.0, gauge, ts);
                if let Some(ref val) = strip.value {
                    let vw = self.measure_text_width(val, 13.0, Weight::BOLD, scale);
                    let col = usage_tone_color(gauge.tone);
                    let vx = val_right - vw;
                    if strip.alert {
                        self.draw_alert_badge(
                            &mut pixmap,
                            vx - 14.0,
                            cy - 5.5,
                            11.0,
                            DANGER,
                            scale,
                            ts,
                        );
                    }
                    self.draw_text(
                        &mut pixmap,
                        val,
                        vx,
                        cy - 7.5,
                        13.0,
                        Weight::BOLD,
                        col,
                        scale,
                    );
                }
            }

            if let Some(ref cd) = strip.countdown_text {
                let col = if strip.is_stale { WARN } else { TEXT_3 };
                self.draw_text(
                    &mut pixmap,
                    cd,
                    cd_right - cw,
                    cy - 6.0,
                    10.5,
                    Weight::SEMIBOLD,
                    col,
                    scale,
                );
            }

            if let Some(ref chip) = strip.weekly_chip {
                let h = if stacked { 32.0 } else { 22.0 };
                let chip_rect = LogicalRect::new(chip_x, cy - h / 2.0, chip_w, h);
                self.draw_weekly_chip(&mut pixmap, chip_rect, chip, scale, ts);
                hit_map.push_tooltip(
                    format!("middle:weekly:{}", strip.provider.as_str()),
                    chip_rect,
                    chip.label.clone(),
                );
            }

            hit_map.push_tooltip(
                format!("middle:strip:{}", strip.provider.as_str()),
                LogicalRect::new(left_x, y, cd_right - left_x, lane_h),
                strip.aria_label.clone(),
            );
        }

        self.store_pixmap(pixmap)
    }

    /* ------------------------------------------------------------------ */
    /* Shared drawing primitives                                           */
    /* ------------------------------------------------------------------ */

    pub fn draw_card_shell(
        &self,
        pixmap: &mut Pixmap,
        w_f: f32,
        h_f: f32,
        radius: f32,
        ts: Transform,
    ) {
        let card_path = rounded_rect_path(0.5, 0.5, w_f - 1.0, h_f - 1.0, radius);
        let mut bg = Paint {
            anti_alias: true,
            ..Default::default()
        };
        bg.set_color_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 255);
        pixmap.fill_path(&card_path, &bg, FillRule::Winding, ts, None);

        // Top sheen: linear-gradient(180deg, rgb(255 255 255 / 2.5%), transparent 40%)
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(0.0, h_f * 0.40),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 7)),
                GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let sheen = Paint {
                shader,
                anti_alias: true,
                ..Default::default()
            };
            pixmap.fill_path(&card_path, &sheen, FillRule::Winding, ts, None);
        }

        // Subtle inset top highlight (box-shadow: inset 0 1px rgb(255 255 255 / 5%))
        if let Some(top_line) = Rect::from_xywh(radius, 1.0, (w_f - radius * 2.0).max(0.0), 1.0) {
            let mut hp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            hp.set_color_rgba8(255, 255, 255, 13);
            pixmap.fill_path(
                &PathBuilder::from_rect(top_line),
                &hp,
                FillRule::Winding,
                ts,
                None,
            );
        }

        // 1px --hairline-strong border
        let mut border = Paint {
            anti_alias: true,
            ..Default::default()
        };
        border.set_color_rgba8(
            HAIRLINE_STRONG[0],
            HAIRLINE_STRONG[1],
            HAIRLINE_STRONG[2],
            HAIRLINE_STRONG[3],
        );
        pixmap.stroke_path(
            &card_path,
            &border,
            &Stroke {
                width: 1.0,
                ..Default::default()
            },
            ts,
            None,
        );
    }

    pub fn draw_focus_ring(
        &self,
        pixmap: &mut Pixmap,
        rect: LogicalRect,
        radius: f32,
        ts: Transform,
    ) {
        let path = rounded_rect_path(
            rect.x - 1.5,
            rect.y - 1.5,
            rect.w + 3.0,
            rect.h + 3.0,
            radius + 1.5,
        );
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color_rgba8(FOCUS[0], FOCUS[1], FOCUS[2], FOCUS[3]);
        pixmap.stroke_path(
            &path,
            &paint,
            &Stroke {
                width: 2.0,
                ..Default::default()
            },
            ts,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_button(
        &mut self,
        pixmap: &mut Pixmap,
        rect: LogicalRect,
        label: &str,
        style: ButtonStyle,
        font_size: f32,
        hovered: bool,
        focused: bool,
        disabled: bool,
        scale: f32,
        ts: Transform,
    ) {
        let (bg_col, border_col, text_col) = match style {
            ButtonStyle::Primary => {
                let bg = if hovered && !disabled {
                    [0x7a, 0xe9, 0xb8, if disabled { 153 } else { 255 }]
                } else {
                    [SAFE[0], SAFE[1], SAFE[2], if disabled { 153 } else { 255 }]
                };
                (
                    bg,
                    [0, 0, 0, 0],
                    [0x0d, 0x1f, 0x17, if disabled { 153 } else { 255 }],
                )
            }
            ButtonStyle::Soft => {
                let a = if hovered && !disabled { 28 } else { 18 };
                let ta = if disabled { 153 } else { 255 };
                (
                    [255, 255, 255, a],
                    HAIRLINE_STRONG,
                    [TEXT_1[0], TEXT_1[1], TEXT_1[2], ta],
                )
            }
            ButtonStyle::Ghost => {
                let a = if hovered && !disabled { 28 } else { 0 };
                let ta = if disabled { 153 } else { 255 };
                (
                    [255, 255, 255, a],
                    HAIRLINE_STRONG,
                    [TEXT_2[0], TEXT_2[1], TEXT_2[2], ta],
                )
            }
        };

        let path = rounded_rect_path(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0, 8.0);
        if bg_col[3] > 0 {
            let mut bp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bp.set_color_rgba8(bg_col[0], bg_col[1], bg_col[2], bg_col[3]);
            pixmap.fill_path(&path, &bp, FillRule::Winding, ts, None);
        }
        if border_col[3] > 0 {
            let mut bd = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bd.set_color_rgba8(border_col[0], border_col[1], border_col[2], border_col[3]);
            pixmap.stroke_path(
                &path,
                &bd,
                &Stroke {
                    width: 1.0,
                    ..Default::default()
                },
                ts,
                None,
            );
        }

        let tw = self.measure_text_width(label, font_size, Weight::SEMIBOLD, scale);
        let tx = rect.x + ((rect.w - tw) * 0.5).max(4.0);
        let ty = rect.y + (rect.h - font_size * 1.15) * 0.5;
        self.draw_text_clipped(
            pixmap,
            label,
            tx,
            ty,
            font_size,
            Weight::SEMIBOLD,
            text_col,
            (rect.w - 8.0).max(10.0),
            scale,
        );
        if focused {
            self.draw_focus_ring(pixmap, rect, 8.0, ts);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_more_button(
        &self,
        pixmap: &mut Pixmap,
        rect: LogicalRect,
        vertical: bool,
        hover_t: f32,
        press_t: f32,
        opacity_t: f32,
        focused: bool,
        ts: Transform,
    ) {
        let opacity = opacity_t.clamp(0.0, 1.0);
        if opacity <= 0.005 {
            if focused {
                self.draw_focus_ring(pixmap, rect, if vertical { 6.0 } else { 8.0 }, ts);
            }
            return;
        }
        let h = hover_t.clamp(0.0, 1.0);
        let p = press_t.clamp(0.0, 1.0);
        let bg_a = ((20.0 * h + (31.0 - 20.0 * h) * p) * opacity)
            .round()
            .clamp(0.0, 255.0) as u8;
        if bg_a > 0 {
            let path = rounded_rect_path(
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                if vertical { 6.0 } else { 8.0 },
            );
            let mut bg = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bg.set_color_rgba8(255, 255, 255, bg_a);
            pixmap.fill_path(&path, &bg, FillRule::Winding, ts, None);
        }
        let base_col = lerp_rgba([0x85, 0x8d, 0x98, 255], [0xd0, 0xd5, 0xdc, 255], h);
        let mut dot_col = lerp_rgba(base_col, [0xee, 0xf1, 0xf4, 255], p);
        dot_col[3] = (f32::from(dot_col[3]) * opacity).round().clamp(0.0, 255.0) as u8;
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color_rgba8(dot_col[0], dot_col[1], dot_col[2], dot_col[3]);
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let step = if vertical { 4.5f32 } else { 6.0f32 };
        let r = if vertical { 1.15f32 } else { 1.5f32 };
        for d in [-step, 0.0, step] {
            let (px, py) = if vertical { (cx, cy + d) } else { (cx + d, cy) };
            if let Some(c) = PathBuilder::from_circle(px, py, r) {
                pixmap.fill_path(&c, &paint, FillRule::Winding, ts, None);
            }
        }
        if focused {
            self.draw_focus_ring(pixmap, rect, if vertical { 6.0 } else { 8.0 }, ts);
        }
    }

    fn draw_refresh_pulse(
        &self,
        pixmap: &mut Pixmap,
        lw: f32,
        radius: f32,
        pulse: f32,
        ts: Transform,
    ) {
        let p = pulse.clamp(0.0, 1.0);
        if p <= 0.01 {
            return;
        }
        let inset = radius.max(10.0);
        let w = (lw - inset * 2.0).max(12.0);
        let alpha = (p * 190.0).round().clamp(0.0, 255.0) as u8;
        let path = rounded_rect_path(inset, 1.0, w, 2.0, 1.0);
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color_rgba8(SAFE[0], SAFE[1], SAFE[2], alpha);
        pixmap.fill_path(&path, &paint, FillRule::Winding, ts, None);
    }

    pub fn draw_risk_dot(&self, pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, ts: Transform) {
        if let Some(outer) = PathBuilder::from_circle(cx, cy, r + 1.0) {
            let mut op = Paint {
                anti_alias: true,
                ..Default::default()
            };
            op.set_color_rgba8(DANGER[0], DANGER[1], DANGER[2], 102);
            pixmap.fill_path(&outer, &op, FillRule::Winding, ts, None);
        }
        if let Some(border) = PathBuilder::from_circle(cx, cy, r) {
            let mut bp = Paint {
                anti_alias: true,
                ..Default::default()
            };
            bp.set_color_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 255);
            pixmap.fill_path(&border, &bp, FillRule::Winding, ts, None);
        }
        if let Some(inner) = PathBuilder::from_circle(cx, cy, (r - 1.5).max(1.5)) {
            let mut ip = Paint {
                anti_alias: true,
                ..Default::default()
            };
            ip.set_color_rgba8(DANGER[0], DANGER[1], DANGER[2], 255);
            pixmap.fill_path(&inner, &ip, FillRule::Winding, ts, None);
        }
    }

    pub fn draw_weekly_chip(
        &mut self,
        pixmap: &mut Pixmap,
        rect: LogicalRect,
        chip: &WeeklyChipModel,
        scale: f32,
        ts: Transform,
    ) {
        let (bg, border, val_col) = match chip.state {
            WeeklyChipState::Ok => ([255, 255, 255, 10], HAIRLINE, TEXT_1),
            WeeklyChipState::Over => (WARN_SOFT, [WARN[0], WARN[1], WARN[2], 77], WARN),
            WeeklyChipState::Risk => (DANGER_SOFT, [DANGER[0], DANGER[1], DANGER[2], 92], DANGER),
        };
        let path = rounded_rect_path(rect.x + 0.5, rect.y + 0.5, rect.w - 1.0, rect.h - 1.0, 7.0);
        let mut bp = Paint {
            anti_alias: true,
            ..Default::default()
        };
        bp.set_color_rgba8(bg[0], bg[1], bg[2], bg[3]);
        pixmap.fill_path(&path, &bp, FillRule::Winding, ts, None);
        let mut bdp = Paint {
            anti_alias: true,
            ..Default::default()
        };
        bdp.set_color_rgba8(border[0], border[1], border[2], border[3]);
        pixmap.stroke_path(
            &path,
            &bdp,
            &Stroke {
                width: 1.0,
                ..Default::default()
            },
            ts,
            None,
        );

        let mut rect = rect;
        if let Some(at) = &chip.out_at {
            let w = self.measure_text_width(at, 10.0, Weight::SEMIBOLD, scale);
            let stacked = rect.h > 22.0;
            let (x, y) = if stacked {
                (rect.x + (rect.w - w) / 2.0, rect.y + 16.0)
            } else {
                (rect.x + rect.w - w - 6.0, rect.y + 5.5)
            };
            self.draw_text(pixmap, at, x, y, 10.0, Weight::SEMIBOLD, val_col, scale);
            if stacked {
                rect.y -= 2.5;
            } else {
                rect.w = 54.0;
            }
        }
        let key_w = self.measure_text_width("7d", 10.0, Weight::BOLD, scale);
        let val_w = self.measure_text_width(&chip.value, 11.0, Weight::SEMIBOLD, scale);
        let alert_w = if chip.state == WeeklyChipState::Risk {
            self.measure_text_width("!", 11.0, Weight::BOLD, scale) + 2.0
        } else {
            0.0
        };
        let total_w = key_w + 4.0 + val_w + alert_w;
        let mut cx = rect.x + ((rect.w - total_w) * 0.5).max(3.0);
        cx += self.draw_text(
            pixmap,
            "7d",
            cx,
            rect.y + 5.5,
            10.0,
            Weight::BOLD,
            TEXT_3,
            scale,
        );
        cx += 4.0;
        cx += self.draw_text(
            pixmap,
            &chip.value,
            cx,
            rect.y + 4.5,
            11.0,
            Weight::SEMIBOLD,
            val_col,
            scale,
        );
        if chip.state == WeeklyChipState::Risk {
            self.draw_text(
                pixmap,
                "!",
                cx + 1.5,
                rect.y + 4.5,
                11.0,
                Weight::BOLD,
                val_col,
                scale,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_provider_icon(
        &self,
        pixmap: &mut Pixmap,
        provider: ProviderId,
        x: f32,
        y: f32,
        size: f32,
        rgba: [u8; 4],
        ts: Transform,
    ) {
        let mut paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
        match provider {
            ProviderId::Codex => {
                let icon_ts = Transform::from_scale(size / 24.0, size / 24.0)
                    .post_translate(x, y)
                    .post_concat(ts);
                pixmap.fill_path(&self.codex_path, &paint, FillRule::Winding, icon_ts, None);
            }
            ProviderId::ClaudeCode => {
                let icon_ts = Transform::from_scale(size / 24.0, size / 24.0)
                    .post_translate(x, y)
                    .post_concat(ts);
                pixmap.fill_path(&self.claude_path, &paint, FillRule::EvenOdd, icon_ts, None);
            }
            ProviderId::Antigravity => {
                let s = size / 84.0;
                let icon_ts = Transform::from_translate(-13.74, -14.95)
                    .post_scale(s, s)
                    .post_translate(x, y)
                    .post_concat(ts);
                pixmap.fill_path(&self.ag_path, &paint, FillRule::Winding, icon_ts, None);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_verdict(
        &mut self,
        pixmap: &mut Pixmap,
        verdict: &Verdict,
        with_detail: bool,
        x: f32,
        y: f32,
        font_size: f32,
        alert_size: f32,
        max_w: f32,
        scale: f32,
        ts: Transform,
    ) -> f32 {
        let col = match verdict.tone {
            VerdictTone::Ok => SAFE,
            VerdictTone::Muted => TEXT_2,
            VerdictTone::Warn => WARN,
            VerdictTone::Danger => DANGER,
        };
        let mut cx = x;
        match verdict.glyph {
            VerdictGlyph::Alert => {
                self.draw_alert_badge(
                    pixmap,
                    cx,
                    y + (font_size - alert_size) * 0.5 + 1.0,
                    alert_size,
                    col,
                    scale,
                    ts,
                );
                cx += alert_size + 4.0;
            }
            VerdictGlyph::Check => {
                let mut pb = PathBuilder::new();
                let gy = y + font_size * 0.55;
                pb.move_to(cx + 1.0, gy);
                pb.line_to(cx + 3.5, gy + 2.6);
                pb.line_to(cx + 8.0, gy - 2.8);
                if let Some(p) = pb.finish() {
                    let mut paint = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    paint.set_color_rgba8(col[0], col[1], col[2], col[3]);
                    pixmap.stroke_path(
                        &p,
                        &paint,
                        &Stroke {
                            width: 1.5,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Default::default()
                        },
                        ts,
                        None,
                    );
                }
                cx += 13.0;
            }
            VerdictGlyph::Observe => {
                let mut paint = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                paint.set_color_rgba8(col[0], col[1], col[2], col[3]);
                let gy = y + font_size * 0.65;
                for dx in [1.5f32, 4.5, 7.5] {
                    if let Some(c) = PathBuilder::from_circle(cx + dx, gy, 1.0) {
                        pixmap.fill_path(&c, &paint, FillRule::Winding, ts, None);
                    }
                }
                cx += 13.0;
            }
            VerdictGlyph::Borrow => {
                let mut pb = PathBuilder::new();
                let gy = y + font_size * 0.55;
                pb.move_to(cx + 1.5, gy + 2.5);
                pb.line_to(cx + 7.5, gy - 3.0);
                pb.move_to(cx + 3.5, gy - 3.0);
                pb.line_to(cx + 7.5, gy - 3.0);
                pb.line_to(cx + 7.5, gy + 1.0);
                if let Some(p) = pb.finish() {
                    let mut paint = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    paint.set_color_rgba8(col[0], col[1], col[2], col[3]);
                    pixmap.stroke_path(
                        &p,
                        &paint,
                        &Stroke {
                            width: 1.4,
                            line_cap: LineCap::Round,
                            line_join: LineJoin::Round,
                            ..Default::default()
                        },
                        ts,
                        None,
                    );
                }
                cx += 13.0;
            }
            VerdictGlyph::None => {}
        }
        let body = if with_detail {
            verdict.phrase()
        } else {
            verdict.text.clone()
        };
        let avail = (max_w - (cx - x)).max(12.0);
        let tw = self.draw_text_clipped(
            pixmap,
            &body,
            cx,
            y,
            font_size,
            Weight::SEMIBOLD,
            col,
            avail,
            scale,
        );
        (cx - x) + tw
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_alert_badge(
        &mut self,
        pixmap: &mut Pixmap,
        x: f32,
        y: f32,
        size: f32,
        bg_col: [u8; 4],
        scale: f32,
        ts: Transform,
    ) {
        let r = size * 0.5;
        if let Some(c) = PathBuilder::from_circle(x + r, y + r, r) {
            let mut p = Paint {
                anti_alias: true,
                ..Default::default()
            };
            p.set_color_rgba8(bg_col[0], bg_col[1], bg_col[2], bg_col[3]);
            pixmap.fill_path(&c, &p, FillRule::Winding, ts, None);
        }
        let fs = (size * 0.72).max(7.5);
        let tw = self.measure_text_width("!", fs, Weight::BOLD, scale);
        self.draw_text(
            pixmap,
            "!",
            x + (size - tw) * 0.5,
            y + (size - fs) * 0.25,
            fs,
            Weight::BOLD,
            SURFACE,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_pace_gauge(
        &mut self,
        pixmap: &mut Pixmap,
        x: f32,
        y: f32,
        w_f: f32,
        h_f: f32,
        model: &PaceGaugeModel,
        ts: Transform,
    ) {
        let pw = pixmap.width();
        let ph = pixmap.height();
        let r = h_f * 0.5;
        let track_path = rounded_rect_path(x, y, w_f, h_f, r);

        let mut track_paint = Paint {
            anti_alias: true,
            ..Default::default()
        };
        if model.hollow {
            track_paint.set_color_rgba8(255, 255, 255, 10);
        } else {
            track_paint.set_color_rgba8(TRACK[0], TRACK[1], TRACK[2], 255);
        }
        pixmap.fill_path(&track_path, &track_paint, FillRule::Winding, ts, None);

        let need_mask = self
            .mask_buf
            .as_ref()
            .is_none_or(|m| m.width() != pw || m.height() != ph);
        if need_mask {
            self.mask_buf = Some(Mask::new(pw, ph).expect("mask"));
            self.stripe_mask_buf = Some(Mask::new(pw, ph).expect("stripe mask"));
        }
        let clip_mask = self.mask_buf.as_mut().unwrap();
        clip_mask.clear();
        clip_mask.fill_path(&track_path, FillRule::Winding, true, ts);

        let fill_rgb = match model.tone {
            UsageTone::Muted => TEXT_3,
            UsageTone::Normal => SAFE,
            UsageTone::Warning => WARN,
            UsageTone::Danger => DANGER,
        };

        // Borrow span [from..to]
        if let Some(borrow) = model.borrow {
            let bx = x + w_f * (borrow.from as f32 / 100.0);
            let bw = w_f * ((borrow.to - borrow.from).max(0.0) as f32 / 100.0);
            if bw > 0.4 {
                if let Some(rect) = Rect::from_xywh(bx, y, bw, h_f) {
                    let bcol = borrow_stage_color(borrow.stage);
                    let mut bp = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    bp.set_color_rgba8(bcol[0], bcol[1], bcol[2], 87);
                    pixmap.fill_path(
                        &PathBuilder::from_rect(rect),
                        &bp,
                        FillRule::Winding,
                        ts,
                        Some(clip_mask),
                    );
                }
            }
        }

        let remaining = model.remaining.unwrap_or(0.0) as f32;
        if model.hollow {
            let hw = w_f * (remaining.clamp(0.0, 100.0) / 100.0);
            if hw > 0.5 {
                let hp = rounded_rect_path(
                    x + 0.5,
                    y + 0.5,
                    (hw - 1.0).max(0.5),
                    (h_f - 1.0).max(0.5),
                    r,
                );
                let mut fill_p = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                fill_p.set_color_rgba8(fill_rgb[0], fill_rgb[1], fill_rgb[2], 26);
                pixmap.fill_path(&hp, &fill_p, FillRule::Winding, ts, Some(clip_mask));
                let mut stroke_p = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                stroke_p.set_color_rgba8(fill_rgb[0], fill_rgb[1], fill_rgb[2], 255);
                pixmap.stroke_path(
                    &hp,
                    &stroke_p,
                    &Stroke {
                        width: 1.0,
                        ..Default::default()
                    },
                    ts,
                    Some(clip_mask),
                );
            }
        } else {
            let safe_w = w_f * (model.safe.clamp(0.0, 100.0) as f32 / 100.0);
            if safe_w > 0.0 {
                if let Some(rect) = Rect::from_xywh(x, y, safe_w, h_f) {
                    let mut sp = Paint {
                        anti_alias: true,
                        ..Default::default()
                    };
                    sp.set_color_rgba8(fill_rgb[0], fill_rgb[1], fill_rgb[2], 255);
                    pixmap.fill_path(
                        &PathBuilder::from_rect(rect),
                        &sp,
                        FillRule::Winding,
                        ts,
                        Some(clip_mask),
                    );
                }
            }

            if let Some(hatch) = model.hatch {
                let hx = x + w_f * (hatch.from as f32 / 100.0);
                let hw = w_f * ((hatch.to - hatch.from).max(0.0) as f32 / 100.0);
                if hw > 0.4 {
                    if let Some(rect) = Rect::from_xywh(hx, y, hw, h_f) {
                        let (hcol, tint_a, stripe_a, stroke_w, step) = match hatch.tone {
                            crate::overlay_model::HatchTone::Risk => {
                                (DANGER, 77u8, 255u8, 1.8f32, 4.5f32)
                            }
                            crate::overlay_model::HatchTone::Provisional => {
                                (fill_rgb, 32u8, 140u8, 1.5f32, 5.2f32)
                            }
                            crate::overlay_model::HatchTone::Confirmed => {
                                (fill_rgb, 56u8, 235u8, 1.5f32, 5.2f32)
                            }
                        };
                        let mut tint = Paint {
                            anti_alias: true,
                            ..Default::default()
                        };
                        tint.set_color_rgba8(hcol[0], hcol[1], hcol[2], tint_a);
                        pixmap.fill_path(
                            &PathBuilder::from_rect(rect),
                            &tint,
                            FillRule::Winding,
                            ts,
                            Some(clip_mask),
                        );

                        let stripe_mask = self.stripe_mask_buf.as_mut().unwrap();
                        stripe_mask.clear();
                        stripe_mask.fill_path(
                            &PathBuilder::from_rect(rect),
                            FillRule::Winding,
                            true,
                            ts,
                        );
                        stripe_mask.intersect_path(&track_path, FillRule::Winding, true, ts);

                        let mut pb = PathBuilder::new();
                        let mut sx = hx - h_f - 4.0;
                        while sx < hx + hw + h_f + 4.0 {
                            pb.move_to(sx, y + h_f + 1.0);
                            pb.line_to(sx + h_f + 2.0, y - 1.0);
                            sx += step;
                        }
                        if let Some(stripe_path) = pb.finish() {
                            let mut sp = Paint {
                                anti_alias: true,
                                ..Default::default()
                            };
                            sp.set_color_rgba8(hcol[0], hcol[1], hcol[2], stripe_a);
                            pixmap.stroke_path(
                                &stripe_path,
                                &sp,
                                &Stroke {
                                    width: stroke_w,
                                    ..Default::default()
                                },
                                ts,
                                Some(stripe_mask),
                            );
                        }
                    }
                }
            }
        }

        if model.risk {
            if let Some(rect) = Rect::from_xywh(x, y, 3.0, h_f) {
                let mut rp = Paint {
                    anti_alias: true,
                    ..Default::default()
                };
                rp.set_color_rgba8(DANGER[0], DANGER[1], DANGER[2], 255);
                pixmap.fill_path(
                    &PathBuilder::from_rect(rect),
                    &rp,
                    FillRule::Winding,
                    ts,
                    Some(clip_mask),
                );
            }
        }

        if let Some(planned) = model.planned_remaining {
            let plan_x = x + w_f * (planned.clamp(0.0, 100.0) as f32 / 100.0);
            let halo_path = rounded_rect_path(plan_x - 2.0, y - 4.0, 4.0, h_f + 8.0, 1.5);
            let mut halo_paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            halo_paint.set_color_rgba8(SURFACE[0], SURFACE[1], SURFACE[2], 217);
            pixmap.fill_path(&halo_path, &halo_paint, FillRule::Winding, ts, None);

            let tick_path = rounded_rect_path(plan_x - 1.0, y - 3.0, 2.0, h_f + 6.0, 1.0);
            let mut tick_paint = Paint {
                anti_alias: true,
                ..Default::default()
            };
            tick_paint.set_color_rgba8(PLAN[0], PLAN[1], PLAN[2], 255);
            pixmap.fill_path(&tick_path, &tick_paint, FillRule::Winding, ts, None);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_rect_rgba(
        &self,
        pixmap: &mut Pixmap,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        rgba: [u8; 4],
        ts: Transform,
    ) {
        if let Some(rect) = Rect::from_xywh(x, y, w, h) {
            let mut p = Paint {
                anti_alias: true,
                ..Default::default()
            };
            p.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
            pixmap.fill_path(
                &PathBuilder::from_rect(rect),
                &p,
                FillRule::Winding,
                ts,
                None,
            );
        }
    }

    pub fn measure_text_width(
        &mut self,
        text: &str,
        font_size: f32,
        weight: Weight,
        scale: f32,
    ) -> f32 {
        let mut buffer = Buffer::new(
            &mut self.font_system,
            Metrics::new(font_size * scale, (font_size * 1.25) * scale),
        );
        let attrs = Attrs::new()
            .family(Family::Name(&self.family_name))
            .weight(weight);
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);
        let mut max_w = 0.0f32;
        for run in buffer.layout_runs() {
            if run.line_w > max_w {
                max_w = run.line_w;
            }
        }
        max_w / scale
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_clipped(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x_logical: f32,
        y_logical: f32,
        font_size: f32,
        weight: Weight,
        rgba: [u8; 4],
        max_width: f32,
        scale: f32,
    ) -> f32 {
        if max_width <= 0.0 || text.is_empty() {
            return 0.0;
        }
        let full_w = self.measure_text_width(text, font_size, weight, scale);
        if full_w <= max_width + 0.5 {
            return self.draw_text(
                pixmap, text, x_logical, y_logical, font_size, weight, rgba, scale,
            );
        }
        let ellipsis = "…";
        let chars: Vec<char> = text.chars().collect();
        let mut lo = 0usize;
        let mut hi = chars.len();
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let mut candidate: String = chars[..mid].iter().collect();
            candidate.push_str(ellipsis);
            if self.measure_text_width(&candidate, font_size, weight, scale) <= max_width {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut truncated: String = chars[..lo].iter().collect();
        truncated.push_str(ellipsis);
        self.draw_text(
            pixmap, &truncated, x_logical, y_logical, font_size, weight, rgba, scale,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_wrapped_2lines(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x_logical: f32,
        y_logical: f32,
        font_size: f32,
        line_height: f32,
        weight: Weight,
        rgba: [u8; 4],
        max_width: f32,
        scale: f32,
    ) {
        if self.measure_text_width(text, font_size, weight, scale) <= max_width {
            self.draw_text(
                pixmap, text, x_logical, y_logical, font_size, weight, rgba, scale,
            );
            return;
        }
        let words: Vec<&str> = text.split_whitespace().collect();
        let mut line1 = String::new();
        let mut split_idx = 0usize;
        for (i, word) in words.iter().enumerate() {
            let candidate = if line1.is_empty() {
                (*word).to_string()
            } else {
                format!("{line1} {word}")
            };
            if self.measure_text_width(&candidate, font_size, weight, scale) <= max_width
                || line1.is_empty()
            {
                line1 = candidate;
                split_idx = i + 1;
            } else {
                break;
            }
        }
        self.draw_text_clipped(
            pixmap, &line1, x_logical, y_logical, font_size, weight, rgba, max_width, scale,
        );
        if split_idx < words.len() {
            let rest = words[split_idx..].join(" ");
            self.draw_text_clipped(
                pixmap,
                &rest,
                x_logical,
                y_logical + line_height,
                font_size,
                weight,
                rgba,
                max_width,
                scale,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x_logical: f32,
        y_logical: f32,
        font_size: f32,
        weight: Weight,
        rgba: [u8; 4],
        scale: f32,
    ) -> f32 {
        let mut buffer = Buffer::new(
            &mut self.font_system,
            Metrics::new(font_size * scale, (font_size * 1.25) * scale),
        );
        let attrs = Attrs::new()
            .family(Family::Name(&self.family_name))
            .weight(weight);
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);

        self.paint_glyphs(pixmap, &buffer, x_logical, y_logical, rgba, scale)
    }

    /// Draws a block of shaped text in a logical rectangle. Lines break at
    /// spaces, Korean words stay whole (CSS `word-break: keep-all`, as in the
    /// WebView), and a single word wider than the box — such as a long path —
    /// still breaks at glyph boundaries.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text_wrapped(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        line_height: f32,
        weight: Weight,
        rgba: [u8; 4],
        max_width: f32,
        max_height: f32,
        scale: f32,
    ) {
        let buffer = self.layout_wrapped(
            text,
            size,
            line_height,
            weight,
            max_width,
            max_height,
            scale,
        );
        self.paint_glyphs(pixmap, &buffer, x, y, rgba, scale);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn measure_wrapped_height(
        &mut self,
        text: &str,
        size: f32,
        line_height: f32,
        weight: Weight,
        max_width: f32,
        max_height: f32,
        scale: f32,
    ) -> f32 {
        let buffer = self.layout_wrapped(
            text,
            size,
            line_height,
            weight,
            max_width,
            max_height,
            scale,
        );
        (buffer.layout_runs().count() as f32 * line_height).clamp(line_height, max_height)
    }

    #[allow(clippy::too_many_arguments)]
    fn layout_wrapped(
        &mut self,
        text: &str,
        size: f32,
        line_height: f32,
        weight: Weight,
        max_width: f32,
        max_height: f32,
        scale: f32,
    ) -> Buffer {
        let mut buffer = Buffer::new(
            &mut self.font_system,
            Metrics::new(size * scale, line_height * scale),
        );
        buffer.set_size(
            &mut self.font_system,
            Some(max_width * scale),
            Some(max_height * scale),
        );
        buffer.set_wrap(&mut self.font_system, cosmic_text::Wrap::WordOrGlyph);
        let attrs = Attrs::new()
            .family(Family::Name(&self.family_name))
            .weight(weight);
        let text = keep_hangul_words_together(text);
        buffer.set_text(&mut self.font_system, &text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);
        buffer
    }

    fn paint_glyphs(
        &mut self,
        pixmap: &mut Pixmap,
        buffer: &Buffer,
        x_logical: f32,
        y_logical: f32,
        rgba: [u8; 4],
        scale: f32,
    ) -> f32 {
        let ox = (x_logical * scale).round() as i32;
        let oy = (y_logical * scale).round() as i32;
        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;
        let data = pixmap.data_mut();
        let lut = if scale >= 1.5 {
            &self.gamma_lut_hi
        } else {
            &self.gamma_lut_1x
        };
        let mut max_w = 0.0f32;
        let col = TextColor::rgba(rgba[0], rgba[1], rgba[2], rgba[3]);

        for run in buffer.layout_runs() {
            if run.line_w > max_w {
                max_w = run.line_w;
            }
            for glyph in run.glyphs.iter() {
                let physical = glyph.physical((0.0, 0.0), 1.0);
                let Some(img) = self
                    .swash_cache
                    .get_image(&mut self.font_system, physical.cache_key)
                else {
                    continue;
                };
                let gx = ox + physical.x + img.placement.left;
                let gy = oy + run.line_y.round() as i32 + physical.y - img.placement.top;
                let gw = img.placement.width as i32;
                let gh = img.placement.height as i32;

                for iy in 0..gh {
                    let dy = gy + iy;
                    if dy < 0 || dy >= ph {
                        continue;
                    }
                    for ix in 0..gw {
                        let dx = gx + ix;
                        if dx < 0 || dx >= pw {
                            continue;
                        }
                        let raw_cov = img.data[(iy * gw + ix) as usize];
                        if raw_cov == 0 {
                            continue;
                        }
                        let cov = lut[raw_cov as usize];
                        let sa = (u32::from(cov) * u32::from(col.a()) + 127) / 255;
                        if sa == 0 {
                            continue;
                        }
                        let sr = (u32::from(col.r()) * sa + 127) / 255;
                        let sg = (u32::from(col.g()) * sa + 127) / 255;
                        let sb = (u32::from(col.b()) * sa + 127) / 255;

                        let idx = ((dy * pw + dx) * 4) as usize;
                        let inv_sa = 255 - sa;
                        data[idx] =
                            (sr + (u32::from(data[idx]) * inv_sa + 127) / 255).min(255) as u8;
                        data[idx + 1] =
                            (sg + (u32::from(data[idx + 1]) * inv_sa + 127) / 255).min(255) as u8;
                        data[idx + 2] =
                            (sb + (u32::from(data[idx + 2]) * inv_sa + 127) / 255).min(255) as u8;
                        data[idx + 3] =
                            (sa + (u32::from(data[idx + 3]) * inv_sa + 127) / 255).min(255) as u8;
                    }
                }
            }
        }
        max_w / scale
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ButtonStyle {
    Primary,
    Soft,
    Ghost,
}

pub fn usage_tone_color(tone: UsageTone) -> [u8; 4] {
    match tone {
        UsageTone::Muted | UsageTone::Normal => TEXT_1,
        UsageTone::Warning => WARN,
        UsageTone::Danger => DANGER,
    }
}

pub fn borrow_stage_color(stage: PlanColorStage) -> [u8; 4] {
    match stage {
        PlanColorStage::Reserve => SAFE,
        PlanColorStage::Near | PlanColorStage::Borrow1 => BORROW_1,
        PlanColorStage::Borrow2 => BORROW_2,
        PlanColorStage::Borrow3 => BORROW_3,
    }
}

pub fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> SkiaPath {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish().expect("rounded rect")
}

fn parse_svg_path(d: &str) -> Option<SkiaPath> {
    let mut pb = PathBuilder::new();
    let (mut cx, mut cy) = (0.0f64, 0.0f64);
    let (mut sx, mut sy) = (0.0f64, 0.0f64);
    let mut last_ctrl: Option<(f64, f64)> = None;

    for seg in PathParser::from(d) {
        let seg = seg.ok()?;
        match seg {
            PathSegment::MoveTo { abs, x, y } => {
                let (nx, ny) = if abs { (x, y) } else { (cx + x, cy + y) };
                pb.move_to(nx as f32, ny as f32);
                cx = nx;
                cy = ny;
                sx = nx;
                sy = ny;
                last_ctrl = None;
            }
            PathSegment::LineTo { abs, x, y } => {
                let (nx, ny) = if abs { (x, y) } else { (cx + x, cy + y) };
                pb.line_to(nx as f32, ny as f32);
                cx = nx;
                cy = ny;
                last_ctrl = None;
            }
            PathSegment::HorizontalLineTo { abs, x } => {
                let nx = if abs { x } else { cx + x };
                pb.line_to(nx as f32, cy as f32);
                cx = nx;
                last_ctrl = None;
            }
            PathSegment::VerticalLineTo { abs, y } => {
                let ny = if abs { y } else { cy + y };
                pb.line_to(cx as f32, ny as f32);
                cy = ny;
                last_ctrl = None;
            }
            PathSegment::Quadratic { abs, x1, y1, x, y } => {
                let (q1x, q1y) = if abs { (x1, y1) } else { (cx + x1, cy + y1) };
                let (nx, ny) = if abs { (x, y) } else { (cx + x, cy + y) };
                pb.quad_to(q1x as f32, q1y as f32, nx as f32, ny as f32);
                last_ctrl = Some((q1x, q1y));
                cx = nx;
                cy = ny;
            }
            PathSegment::SmoothQuadratic { abs, x, y } => {
                let (q1x, q1y) = match last_ctrl {
                    Some((px, py)) => (2.0 * cx - px, 2.0 * cy - py),
                    None => (cx, cy),
                };
                let (nx, ny) = if abs { (x, y) } else { (cx + x, cy + y) };
                pb.quad_to(q1x as f32, q1y as f32, nx as f32, ny as f32);
                last_ctrl = Some((q1x, q1y));
                cx = nx;
                cy = ny;
            }
            PathSegment::CurveTo {
                abs,
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let (c1x, c1y) = if abs { (x1, y1) } else { (cx + x1, cy + y1) };
                let (c2x, c2y) = if abs { (x2, y2) } else { (cx + x2, cy + y2) };
                let (nx, ny) = if abs { (x, y) } else { (cx + x, cy + y) };
                pb.cubic_to(
                    c1x as f32, c1y as f32, c2x as f32, c2y as f32, nx as f32, ny as f32,
                );
                last_ctrl = Some((c2x, c2y));
                cx = nx;
                cy = ny;
            }
            PathSegment::EllipticalArc {
                abs,
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
            } => {
                let (nx, ny) = if abs { (x, y) } else { (cx + x, cy + y) };
                arc_to_beziers(
                    &mut pb,
                    cx,
                    cy,
                    rx,
                    ry,
                    x_axis_rotation,
                    large_arc,
                    sweep,
                    nx,
                    ny,
                );
                cx = nx;
                cy = ny;
                last_ctrl = None;
            }
            PathSegment::ClosePath { .. } => {
                pb.close();
                cx = sx;
                cy = sy;
                last_ctrl = None;
            }
            _ => {}
        }
    }
    pb.finish()
}

#[allow(clippy::too_many_arguments)]
fn arc_to_beziers(
    pb: &mut PathBuilder,
    x1: f64,
    y1: f64,
    mut rx: f64,
    mut ry: f64,
    phi_deg: f64,
    large_arc: bool,
    sweep: bool,
    x2: f64,
    y2: f64,
) {
    if (x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6 {
        return;
    }
    rx = rx.abs();
    ry = ry.abs();
    if rx < 1e-6 || ry < 1e-6 {
        pb.line_to(x2 as f32, y2 as f32);
        return;
    }
    let phi = phi_deg.to_radians();
    let (sin_p, cos_p) = phi.sin_cos();
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_p * dx2 + sin_p * dy2;
    let y1p = -sin_p * dx2 + cos_p * dy2;

    let lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
    if lambda > 1.0 {
        let s = lambda.sqrt();
        rx *= s;
        ry *= s;
    }
    let rx2 = rx * rx;
    let ry2 = ry * ry;
    let num = (rx2 * ry2 - rx2 * y1p * y1p - ry2 * x1p * x1p).max(0.0);
    let den = (rx2 * y1p * y1p + ry2 * x1p * x1p).max(1e-12);
    let coef = (num / den).sqrt() * if large_arc == sweep { -1.0 } else { 1.0 };
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * (-ry * x1p / rx);

    let cx = cos_p * cxp - sin_p * cyp + (x1 + x2) * 0.5;
    let cy = sin_p * cxp + cos_p * cyp + (y1 + y2) * 0.5;

    let angle = |ux: f64, uy: f64, vx: f64, vy: f64| -> f64 {
        let dot = ux * vx + uy * vy;
        let len = ((ux * ux + uy * uy) * (vx * vx + vy * vy))
            .sqrt()
            .max(1e-12);
        let a = (dot / len).clamp(-1.0, 1.0).acos();
        if ux * vy - uy * vx < 0.0 {
            -a
        } else {
            a
        }
    };

    let theta1 = angle(1.0, 0.0, (x1p - cxp) / rx, (y1p - cyp) / ry);
    let mut dtheta = angle(
        (x1p - cxp) / rx,
        (y1p - cyp) / ry,
        (-x1p - cxp) / rx,
        (-y1p - cyp) / ry,
    );
    if !sweep && dtheta > 0.0 {
        dtheta -= std::f64::consts::TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += std::f64::consts::TAU;
    }

    let segs = (dtheta.abs() / std::f64::consts::FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = dtheta / segs as f64;
    let t = (4.0 / 3.0) * (delta * 0.25).tan();

    let mut th = theta1;
    for _ in 0..segs {
        let th2 = th + delta;
        let (s1, c1) = th.sin_cos();
        let (s2, c2) = th2.sin_cos();
        let map = |px: f64, py: f64| -> (f32, f32) {
            let ex = rx * px;
            let ey = ry * py;
            (
                (cos_p * ex - sin_p * ey + cx) as f32,
                (sin_p * ex + cos_p * ey + cy) as f32,
            )
        };
        let (p1x, p1y) = map(c1 - t * s1, s1 + t * c1);
        let (p2x, p2y) = map(c2 + t * s2, s2 - t * c2);
        let (ex, ey) = map(c2, s2);
        pb.cubic_to(p1x, p1y, p2x, p2y, ex, ey);
        th = th2;
    }
}

fn box_blur_h(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let d = (2 * radius + 1) as u32;
    let half = d / 2;
    for y in 0..h {
        let row = &src[y * w..(y + 1) * w];
        let out = &mut dst[y * w..(y + 1) * w];
        let mut acc: u32 = 0;
        let init_end = radius.min(w - 1);
        for &v in &row[..=init_end] {
            acc += u32::from(v);
        }
        for (x, slot) in out.iter_mut().enumerate() {
            *slot = ((acc + half) / d) as u8;
            if x + radius + 1 < w {
                acc += u32::from(row[x + radius + 1]);
            }
            if x >= radius {
                acc -= u32::from(row[x - radius]);
            }
        }
    }
}

fn box_blur_v(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let d = (2 * radius + 1) as u32;
    let half = d / 2;
    let init_end = radius.min(h - 1);
    for x in 0..w {
        let mut acc: u32 = 0;
        for y in 0..=init_end {
            acc += u32::from(src[y * w + x]);
        }
        for y in 0..h {
            dst[y * w + x] = ((acc + half) / d) as u8;
            if y + radius + 1 < h {
                acc += u32::from(src[(y + radius + 1) * w + x]);
            }
            if y >= radius {
                acc -= u32::from(src[(y - radius) * w + x]);
            }
        }
    }
}

/// Three-pass separable box blur approximating a true 2D Gaussian blur on an alpha mask.
/// Zero-padded outside bounds so shadows fade cleanly to alpha 0 without edge clamping artifacts.
fn blur_alpha_3pass(buf: &mut [u8], tmp: &mut [u8], w: usize, h: usize, radius: usize) {
    if radius == 0 || w == 0 || h == 0 {
        return;
    }
    for _ in 0..3 {
        box_blur_h(buf, tmp, w, h, radius);
        box_blur_v(tmp, buf, w, h, radius);
    }
}

/// Wraps the rendered `card_pm` (`344 × lh` logical px) in a soft Windows-11-style feathered
/// outer drop shadow (`key` directional shadow + tight `ambient` halo) padded by
/// `popover_shadow_insets_px(scale)`. Outer border pixels are guaranteed `alpha == 0`.
fn composite_popover_outer_shadow(card_pm: &Pixmap, lw: f32, lh: f32, scale: f32) -> Pixmap {
    let (pad_l, pad_t, pad_r, pad_b) = popover_shadow_insets_px(f64::from(scale));
    let out_w = card_pm.width() + pad_l as u32 + pad_r as u32;
    let out_h = card_pm.height() + pad_t as u32 + pad_b as u32;
    let mut out = Pixmap::new(out_w, out_h).expect("popover shadowed pixmap");
    let ts = Transform::from_scale(scale, scale);

    let ox = POPOVER_SHADOW_LEFT;
    let oy = POPOVER_SHADOW_TOP;

    // Key directional drop shadow (offset_y = +6px, 3-pass radius = 4px => max reach 12px)
    let mut key_mask = Mask::new(out_w, out_h).expect("key shadow mask");
    let key_path = rounded_rect_path(ox + 0.5, oy + 6.5, lw - 1.0, lh - 1.0, 8.0);
    key_mask.fill_path(&key_path, FillRule::Winding, true, ts);
    let r_key = (4.0 * scale).round().max(1.0) as usize;

    // Tight ambient halo (offset_y = +1px, 3-pass radius = 1.5px => max reach 4.5px)
    let mut amb_mask = Mask::new(out_w, out_h).expect("ambient shadow mask");
    let amb_path = rounded_rect_path(ox + 0.5, oy + 1.5, lw - 1.0, lh - 1.0, 8.0);
    amb_mask.fill_path(&amb_path, FillRule::Winding, true, ts);
    let r_amb = (1.5 * scale).round().max(1.0) as usize;

    let w_usize = out_w as usize;
    let h_usize = out_h as usize;
    let mut tmp = vec![0u8; w_usize * h_usize];
    blur_alpha_3pass(key_mask.data_mut(), &mut tmp, w_usize, h_usize, r_key);
    blur_alpha_3pass(amb_mask.data_mut(), &mut tmp, w_usize, h_usize, r_amb);

    // Composite both black shadow layers into premultiplied RGBA (`[0, 0, 0, alpha]`).
    let key_data = key_mask.data();
    let amb_data = amb_mask.data();
    let (dst_chunks, _) = out.data_mut().as_chunks_mut::<4>();
    for (i, px) in dst_chunks.iter_mut().enumerate() {
        let ak = (f32::from(key_data[i]) / 255.0) * 0.44;
        let aa = (f32::from(amb_data[i]) / 255.0) * 0.24;
        let combined = ak + aa * (1.0 - ak);
        px[0] = 0;
        px[1] = 0;
        px[2] = 0;
        px[3] = (combined * 255.0).round().clamp(0.0, 255.0) as u8;
    }

    // Blit crisp rounded card over shadow at exact `(pad_l, pad_t)` physical offset.
    out.draw_pixmap(
        pad_l,
        pad_t,
        card_pm.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay_model::{
        build_large_overlay, build_middle_overlay, build_small_overlay, ClockContext,
        ProviderUiContext,
    };
    use crate::pace::PaceViewState;
    use crate::settings::Language;
    use crate::usage::{project_overlay_layout, ProviderUsageState, UsageViewState};
    use serde::Deserialize;
    use std::collections::HashMap;
    use std::path::PathBuf;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixtureFile {
        now_ms: i64,
        scenarios: Vec<FixtureScenario>,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixtureScenario {
        providers: Vec<ProviderUsageState>,
        pace: PaceViewState,
        saved_display_providers: Vec<ProviderId>,
        #[serde(default)]
        configured_cli_providers: Vec<ProviderId>,
    }

    fn wrapped_lines(painter: &mut OverlayPainter, text: &str, max_width: f32) -> Vec<String> {
        let buffer =
            painter.layout_wrapped(text, 12.0, 16.0, Weight::SEMIBOLD, max_width, 400.0, 1.0);
        buffer
            .layout_runs()
            .map(|run| {
                let start = run.glyphs.first().map_or(0, |glyph| glyph.start);
                let end = run.glyphs.last().map_or(0, |glyph| glyph.end);
                run.text[start..end]
                    .chars()
                    .filter(|c| *c != WORD_JOINER)
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .filter(|line| !line.is_empty())
            .collect()
    }

    #[test]
    fn korean_wraps_between_words_like_keep_all() {
        let mut painter = OverlayPainter::new(None);
        for (text, width) in [
            (
                "로컬 Claude 로그인 토큰을 조회할 때마다 읽어 Anthropic 사용량 API에만 보냅니다. 토큰을 저장하거나 갱신하지 않습니다.",
                380.0,
            ),
            (
                "최근 사용률 이력과 알림 중복 방지 상태를 최대 25시간 보존합니다. 계정 정보는 저장하지 않습니다.",
                290.0,
            ),
        ] {
            let lines = wrapped_lines(&mut painter, text, width);
            assert!(lines.len() > 1, "expected wrapping for {text:?}");
            let words: Vec<&str> = text.split_whitespace().collect();
            let rejoined = lines.join(" ");
            assert_eq!(
                rejoined.split_whitespace().collect::<Vec<_>>(),
                words,
                "a line broke inside a word: {lines:?}"
            );
        }
    }

    #[test]
    fn word_joiners_do_not_change_single_line_width_or_long_path_breaking() {
        let mut painter = OverlayPainter::new(None);
        assert_eq!(
            keep_hangul_words_together("Codex CLI path"),
            "Codex CLI path"
        );
        let korean = "API에만 보냅니다.";
        let joined = keep_hangul_words_together(korean);
        assert!(joined.contains(WORD_JOINER));
        let plain = painter.measure_text_width(korean, 12.0, Weight::SEMIBOLD, 1.0);
        let glued = painter.measure_text_width(&joined, 12.0, Weight::SEMIBOLD, 1.0);
        assert!((plain - glued).abs() < 0.01, "{plain} vs {glued}");
        let path = "자동 탐지 (/home/user/.local/share/very/long/directory/name/bin/claude)";
        let lines = wrapped_lines(&mut painter, path, 160.0);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|line| !line.is_empty()));
    }

    #[test]
    fn overlay_tooltip_wraps_words_and_long_paths_and_marks_truncation() {
        let resources = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources");
        let mut painter = OverlayPainter::new(Some(&resources));
        let paragraph =
            "This tooltip explains how usage and pace affect the weekly plan. ".repeat(5);
        let path = format!("C:/fixture/{}/claude.exe", "unbroken".repeat(31));
        let oversized = format!("C:/fixture/{}", "unbroken".repeat(200));
        for scale in [1.0, 2.0] {
            assert_eq!(
                painter.tooltip_lines("Show details", scale),
                ["Show details"]
            );
            let lines = painter.tooltip_lines(paragraph.trim_end(), scale);
            assert!(lines.len() > 3);
            assert_eq!(
                lines.join(" ").split_whitespace().collect::<Vec<_>>(),
                paragraph.split_whitespace().collect::<Vec<_>>()
            );
            let path_lines = painter.tooltip_lines(&path, scale);
            assert!(path_lines.len() > 3);
            assert_eq!(path_lines.concat(), path);
            for line in lines.iter().chain(&path_lines) {
                assert!(
                    painter.measure_text_width(line, TOOLTIP_FONT_SIZE, Weight::SEMIBOLD, scale)
                        <= TOOLTIP_TEXT_WIDTH + 0.5,
                    "overwide tooltip line: {line:?}"
                );
            }
            let truncated = painter.tooltip_lines(&oversized, scale);
            assert_eq!(truncated.len(), TOOLTIP_MAX_LINES);
            assert!(truncated.last().unwrap().ends_with('…'));
            let (pixmap, width, height) = painter.render_tooltip(&oversized, scale);
            assert!(width <= TOOLTIP_TEXT_WIDTH + 18.0);
            assert_eq!(
                height,
                TOOLTIP_MAX_LINES as f32 * TOOLTIP_LINE_HEIGHT + 12.0
            );
            assert_eq!(pixmap.width(), (width * scale).round() as u32);
            assert_eq!(pixmap.height(), (height * scale).round() as u32);
        }
    }

    #[test]
    fn pointer_focus_paints_no_ring_until_keyboard_input_in_an_active_window() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("test-fixtures");
        let fixture_str = std::fs::read_to_string(dir.join("overlay-contract-fixture.json"))
            .expect("read contract fixture");
        let fixture: FixtureFile = serde_json::from_str(&fixture_str).expect("parse fixture");
        let scenario = &fixture.scenarios[0];
        let usage = UsageViewState {
            revision: 1,
            providers: scenario.providers.clone(),
            layout: project_overlay_layout(&scenario.providers, &scenario.saved_display_providers),
        };
        let middle = build_middle_overlay(
            &usage,
            &scenario.pace,
            &HashMap::new(),
            ClockContext::fixed(fixture.now_ms, 9 * 3600),
            Language::En,
        );
        let mut painter = OverlayPainter::new(None);
        let mut render = |interaction: &PaintInteraction| {
            let mut hit_map = OverlayHitMap::default();
            painter
                .render_middle(&middle, interaction, 1.0, &mut hit_map)
                .data()
                .to_vec()
        };
        let plain = render(&PaintInteraction::default());
        let menu = ControlId::MoreMenu;

        let mut interaction = PaintInteraction::default();
        assert!(!interaction.focus_by_pointer(Some(menu.clone())));
        assert_eq!(interaction.focused_control, Some(menu.clone()));
        assert!(!interaction.ring_on(&menu));
        assert!(
            render(&interaction) == plain,
            "a click must not paint a ring"
        );

        assert!(interaction.keyboard_input());
        assert!(interaction.ring_on(&menu));
        assert!(
            render(&interaction) != plain,
            "keyboard focus paints a ring"
        );

        assert!(interaction.window_focus_changed(false));
        assert!(
            render(&interaction) == plain,
            "an inactive window hides the ring"
        );
        assert!(interaction.window_focus_changed(true));
        assert!(interaction.ring_on(&menu));

        assert!(interaction.window_focus_changed(false));
        assert!(
            interaction.keyboard_input(),
            "key input implies an active window"
        );

        assert!(interaction.focus_by_pointer(None));
        assert_eq!(interaction.focused_control, Some(menu));
        assert!(render(&interaction) == plain);
    }

    #[test]
    fn renders_all_contract_scenarios_for_small_middle_large_and_tooltip() {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("test-fixtures");
        let fixture_str = std::fs::read_to_string(dir.join("overlay-contract-fixture.json"))
            .expect("read contract fixture");
        let fixture: FixtureFile = serde_json::from_str(&fixture_str).expect("parse fixture");
        let clock = ClockContext::fixed(fixture.now_ms, 9 * 3600);
        let mut painter = OverlayPainter::new(None);

        let mut saw_scroll = false;
        let mut saw_chip = false;
        let mut saw_peek = false;

        for scenario in &fixture.scenarios {
            let layout =
                project_overlay_layout(&scenario.providers, &scenario.saved_display_providers);
            let usage = UsageViewState {
                revision: 1,
                providers: scenario.providers.clone(),
                layout,
            };
            let mut ui_ctx = HashMap::new();
            for &p in &scenario.configured_cli_providers {
                ui_ctx.insert(
                    p,
                    ProviderUiContext {
                        configured_cli_path: Some("C:\\tools\\cli.exe".to_string()),
                        ..Default::default()
                    },
                );
            }

            for (lang, scale) in [(Language::Ko, 1.0f32), (Language::En, 2.0f32)] {
                let mut hit_map = OverlayHitMap::default();
                let small = build_small_overlay(&usage, &scenario.pace, &ui_ctx, clock, lang);
                let pm =
                    painter.render_small(&small, &PaintInteraction::default(), scale, &mut hit_map);
                assert_eq!(pm.width(), (small.width as f32 * scale).round() as u32);
                assert_eq!(pm.height(), (small.height as f32 * scale).round() as u32);
                assert!(hit_map.control_rect(&ControlId::MoreMenu).is_some());

                let middle = build_middle_overlay(&usage, &scenario.pace, &ui_ctx, clock, lang);
                let pm = painter.render_middle(
                    &middle,
                    &PaintInteraction::default(),
                    scale,
                    &mut hit_map,
                );
                assert_eq!(pm.width(), (middle.width as f32 * scale).round() as u32);
                assert_eq!(pm.height(), (middle.height as f32 * scale).round() as u32);
                assert!(hit_map.control_rect(&ControlId::MoreMenu).is_some());

                let large = build_large_overlay(
                    &usage,
                    &scenario.pace,
                    &scenario.saved_display_providers,
                    &ui_ctx,
                    clock,
                    lang,
                );
                let viewport_h = if large.content_height > 200.0 {
                    large.content_height - 40.0
                } else {
                    large.height
                };
                let pm = painter.render_large(
                    &large,
                    viewport_h,
                    &PaintInteraction::default(),
                    scale,
                    &mut hit_map,
                );
                assert_eq!(pm.width(), (large.width as f32 * scale).round() as u32);
                assert_eq!(pm.height(), (viewport_h as f32 * scale).round() as u32);
                if hit_map.max_scroll_y > 0.0 {
                    saw_scroll = true;
                }
                if hit_map
                    .controls
                    .iter()
                    .any(|c| matches!(c.id, ControlId::ProviderChip(_)))
                {
                    saw_chip = true;
                }
                if !hit_map.lane_anchors.is_empty() {
                    saw_peek = true;
                }
            }
        }

        assert!(saw_scroll);
        assert!(saw_chip);
        assert!(saw_peek);

        for scale in [1.0f32, 2.0f32] {
            let (tip_pm, lw, lh) = painter.render_tooltip("Codex · 5h remaining 58%", scale);
            assert!(lw > 20.0 && lh >= 20.0);
            assert_eq!(tip_pm.width(), (lw * scale).round() as u32);
            assert_eq!(tip_pm.height(), (lh * scale).round() as u32);
        }
    }

    #[test]
    fn popover_outer_shadow_pads_card_without_edge_clipping() {
        use crate::overlay_model::build_lane_drawer;

        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("test-fixtures");
        let raw = std::fs::read_to_string(dir.join("overlay-contract-fixture.json")).unwrap();
        let fixture: FixtureFile = serde_json::from_str(&raw).unwrap();
        let clock = ClockContext::fixed(fixture.now_ms, 9 * 3600);
        let mut painter = OverlayPainter::new(None);

        let scenario = fixture
            .scenarios
            .iter()
            .find(|s| s.providers.iter().any(|p| !p.windows.is_empty()))
            .expect("scenario with windows");
        let layout = project_overlay_layout(&scenario.providers, &scenario.saved_display_providers);
        let usage = UsageViewState {
            revision: 1,
            providers: scenario.providers.clone(),
            layout,
        };
        let wid = scenario
            .providers
            .iter()
            .flat_map(|p| p.windows.iter())
            .find_map(|w| {
                build_lane_drawer(&usage, &scenario.pace, &w.id, clock, Language::En)
                    .map(|_| w.id.clone())
            })
            .expect("peekable window");
        let drawer = build_lane_drawer(&usage, &scenario.pace, &wid, clock, Language::En).unwrap();

        for scale in [1.0f32, 1.5f32, 2.0f32] {
            let mut hit_map = OverlayHitMap::default();
            let pm = painter.render_lane_drawer(
                &drawer,
                &PopoverInteraction::default(),
                scale,
                &mut hit_map,
            );
            let (pad_l, pad_t, pad_r, pad_b) = popover_shadow_insets_px(f64::from(scale));
            let card_w = (344.0 * f64::from(scale)).round() as u32;
            let card_h = (drawer.height * f64::from(scale)).round() as u32;
            assert_eq!(pm.width(), card_w + pad_l as u32 + pad_r as u32);
            assert_eq!(pm.height(), card_h + pad_t as u32 + pad_b as u32);

            // Outermost 1px perimeter must have alpha == 0 (no clipped shadow box).
            let w = pm.width();
            let h = pm.height();
            let data = pm.data();
            for x in 0..w {
                assert_eq!(
                    data[(x * 4 + 3) as usize],
                    0,
                    "top border x={x} scale={scale}"
                );
                assert_eq!(
                    data[(((h - 1) * w + x) * 4 + 3) as usize],
                    0,
                    "bottom border x={x} scale={scale}"
                );
            }
            for y in 0..h {
                assert_eq!(
                    data[((y * w) * 4 + 3) as usize],
                    0,
                    "left border y={y} scale={scale}"
                );
                assert_eq!(
                    data[((y * w + (w - 1)) * 4 + 3) as usize],
                    0,
                    "right border y={y} scale={scale}"
                );
            }

            // Soft black drop shadow directly beneath card center.
            let sx = pad_l as u32 + card_w / 2;
            let sy = pad_t as u32 + card_h + (2.0 * scale).round() as u32;
            let idx = ((sy * w + sx) * 4) as usize;
            assert_eq!(data[idx], 0);
            assert_eq!(data[idx + 1], 0);
            assert_eq!(data[idx + 2], 0);
            assert!(
                data[idx + 3] > 30 && data[idx + 3] < 200,
                "expected soft shadow alpha under card, got {}",
                data[idx + 3]
            );

            // Hit map stays in card-local logical coords (`0..344, 0..height`).
            let legend = hit_map
                .control_rect(&ControlId::PopoverLegend)
                .expect("legend control");
            assert!(legend.x >= 0.0 && legend.right() <= 344.0);
            assert!(legend.y >= 0.0 && legend.bottom() <= drawer.height as f32);
        }
    }
}
