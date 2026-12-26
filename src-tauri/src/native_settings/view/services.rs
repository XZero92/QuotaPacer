use super::super::details;
use super::super::model::StatusLineAction;
use super::*;
use crate::native_overlay::state::provider_display_name;
use crate::overlay_model::{format_reset_time, short_group_label, ClockContext};
use crate::usage::ProviderId;

const ROW_LEFT: f32 = INNER;
const ROW_RIGHT: f32 = INNER + CONTENT;
const ROW_WIDTH: f32 = ROW_RIGHT - ROW_LEFT;
const ROW_BORDER: [u8; 4] = [255, 255, 255, 15];
const PATH_INK: [u8; 4] = [0xd5, 0xdb, 0xe2, 255];

fn label_width(label: &str, size: f32) -> f32 {
    let ems: f32 = label
        .chars()
        .map(|ch| match ch {
            ' ' | '·' | 'i' | 'l' | 'I' | '.' => 0.31,
            'M' | 'W' | 'm' | 'w' => 0.9,
            ch if ch.is_ascii() => 0.59,
            _ => 1.0,
        })
        .sum();
    (ems * size).ceil()
}

impl Frame {
    pub(super) fn services(&mut self, model: &Model, y: f32) -> f32 {
        let title = model.text("서비스 연결", "Connected services");
        let section = self.elements.len();
        self.panel(Area::Body, R::new(LEFT, y, CARD, 0.0), title);
        self.heading(y + 15.0, title);
        let empty = !model.draft.providers.iter().any(|p| p.enabled);
        let help = if model.needs_setup() && !empty {
            model.text(
                "실행 파일과 조회 방식을 확인한 뒤 저장하면 사용량 수집을 시작합니다.",
                "Check the executable and access settings, then save to start tracking usage.",
            )
        } else if model.needs_setup() {
            model.text("CLI를 찾지 못했습니다. 설치한 서비스의 실행 파일을 선택하거나 서비스를 켠 뒤 저장하세요.",
                "No CLI found. Choose an installed CLI or turn on a service for automatic detection, then save.")
        } else if empty && model.discovery.iter().any(|p| !p.initial_scan_completed) {
            model.text("설치된 CLI를 찾고 있습니다.", "Looking for installed CLIs…")
        } else {
            model.text(
                "서비스와 실행 파일, OS 알림 변경은 저장 후 적용됩니다.",
                "Service, executable and OS notification changes apply on save.",
            )
        };
        self.describe(Area::Body, INNER, y + 38.0, CONTENT, help);
        let mut row = y + if model.needs_setup() && model.draft.language == Language::En {
            78.0
        } else {
            60.0
        };
        for (i, provider) in model.draft.providers.iter().enumerate() {
            if i > 0 {
                self.box_at(
                    Area::Body,
                    R::new(INNER, row - 1.0, CONTENT, 1.0),
                    CARD_BORDER,
                    0.0,
                );
            }
            row = self.provider(model, provider, row);
        }
        row += 6.0;
        let permission = match model.permission {
            None => model.text("확인 중", "Checking"),
            Some(true) => model.text("허용됨", "Granted"),
            Some(false) => model.text("허용되지 않음", "Not granted"),
        };
        let permission = format!(
            "{} {permission}",
            model.text("알림 권한:", "Notification permission:")
        );
        self.status(
            Area::Body,
            R::new(INNER, row - 2.0, CONTENT, 18.0),
            &permission,
        );
        row += 33.0;
        self.elements[section].rect.h = row - y;
        row + 12.0
    }

    pub(super) fn recent_history(&mut self, model: &Model, history: f32) -> f32 {
        let title = model.text("최근 이력", "Recent history");
        let button_width = match model.draft.language {
            Language::Ko => 68.0,
            Language::En => 101.0,
        };
        let height = match model.draft.language {
            Language::Ko => 92.0,
            Language::En => 110.0,
        };
        self.panel(Area::Body, R::new(LEFT, history, CARD, height), title);
        self.heading(history + 15.0, title);
        self.text(Area::Body, R::new(INNER, history + 38.0, CONTENT - button_width - 16.0, height - 49.0),
            model.text("최근 사용률 이력과 알림 중복 방지 상태를 최대 25시간 보존합니다. 계정 정보는 저장하지 않습니다.",
                "Usage history and notification deduplication state are kept for up to 25 hours. Account information is not stored."),
            12.0, TEXT_2, false);
        self.button(
            Area::Body,
            R::new(
                INNER + CONTENT - button_width,
                history + (height - 30.0) / 2.0,
                button_width,
                30.0,
            ),
            Target::DeleteHistory,
            model.text("이력 삭제", "Delete history"),
            !model.clearing_history && !model.saving,
            Button::Normal,
        );
        history + height + 14.0
    }

    fn row_separator(&mut self, y: f32) -> f32 {
        self.box_at(
            Area::Body,
            R::new(ROW_LEFT, y, ROW_WIDTH, 1.0),
            ROW_BORDER,
            0.0,
        );
        y + 9.0
    }

    fn badge(&mut self, x: f32, y: f32, width: f32, text: &str, tone: [u8; 4]) {
        let fill = match tone {
            WARN => [244, 185, 95, 31],
            DANGER => [255, 107, 110, 31],
            _ => {
                self.text(
                    Area::Body,
                    R::new(x, y + 2.0, width, 16.0),
                    text,
                    11.0,
                    tone,
                    false,
                );
                return;
            }
        };
        self.box_at(Area::Body, R::new(x, y, width, 18.0), fill, 9.0);
        self.text(
            Area::Body,
            R::new(x + 6.0, y + 2.0, width - 12.0, 15.0),
            text,
            11.0,
            tone,
            false,
        );
        self.elements.last_mut().unwrap().centered = true;
    }

    fn provider(
        &mut self,
        model: &Model,
        draft: &crate::settings::EditableProviderSettings,
        top: f32,
    ) -> f32 {
        let provider = draft.provider;
        let name = provider_display_name(provider);
        let info = model
            .discovery
            .iter()
            .find(|probe| probe.provider == provider);
        let (badge, tone) = details::provider_badge(model, draft, info);
        let group = self.elements.len();
        self.panel(Area::Body, R::new(INNER, top, CONTENT, 0.0), name);
        self.elements[group].visual = Visual::Box([0, 0, 0, 0], 0.0);
        self.elements.push(Element::new(
            Area::Body,
            R::new(ROW_LEFT, top + 17.0, 16.0, 16.0),
            Visual::Icon(provider),
        ));
        let name_x = ROW_LEFT + 23.0;
        let name_width = match provider {
            ProviderId::Codex => 45.0,
            ProviderId::ClaudeCode => 86.0,
            ProviderId::Antigravity => 75.0,
        };
        self.text(
            Area::Body,
            R::new(name_x, top + 16.0, name_width, 20.0),
            name,
            14.0,
            TEXT_1,
            true,
        );
        let badge_x = name_x + name_width + 7.0;
        let badge_width = label_width(&badge, 11.0) + 14.0;
        let pending = model
            .saved_provider(provider)
            .is_some_and(|saved| saved != draft);
        let badge_width = badge_width.min(ROW_RIGHT - badge_x - if pending { 126.0 } else { 54.0 });
        self.badge(badge_x, top + 16.0, badge_width, &badge, tone);
        if pending {
            self.text(
                Area::Body,
                R::new(ROW_RIGHT - 120.0, top + 18.0, 66.0, 16.0),
                model.text("저장 전", "Unsaved"),
                11.0,
                WARN,
                false,
            );
            self.elements.last_mut().unwrap().right_aligned = true;
        }
        if !draft.enabled && !pending && model.needs_setup() {
            self.button(
                Area::Body,
                R::new(ROW_RIGHT - 180.0, top + 12.0, 124.0, 26.0),
                Target::Choose(provider),
                model.text("파일 선택 후 켜기", "Choose & enable"),
                model.ready(),
                Button::Compact,
            );
            self.elements.last_mut().unwrap().name = model
                .text(
                    &format!("{name} 실행 파일 선택 후 켜기"),
                    &format!("Choose {name} CLI and enable"),
                )
                .into();
        }
        if !draft.enabled
            && !pending
            && info
                .is_some_and(|info| info.initial_scan_completed && info.detected && info.compatible)
        {
            let hint = model.text("발견됨 · 켜기", "Detected · Turn on");
            self.button(
                Area::Body,
                R::new(
                    badge_x + badge_width + 8.0,
                    top + 15.0,
                    label_width(hint, 11.0) + 17.0,
                    20.0,
                ),
                Target::Detected(provider),
                hint,
                model.ready(),
                Button::Detected,
            );
        }
        self.switch_at(
            ROW_RIGHT - 44.0,
            top + 13.0,
            Target::Enabled(provider),
            model.text(&format!("{name} 사용"), &format!("Enable {name}")),
            draft.enabled,
            model.ready(),
        );

        if !draft.enabled {
            let mut bottom = top + 48.0;
            if provider == ProviderId::ClaudeCode
                && (!model.profile_feedback.is_empty()
                    || model.profiles.iter().any(|p| {
                        details::status_actions(p.status).contains(&StatusLineAction::Disconnect)
                    }))
            {
                let start = self.row_separator(bottom);
                bottom = self.statusline(model, start, false) + 8.0;
            }
            self.elements[group].rect.h = bottom - top;
            return bottom;
        }

        let mut y = top + 47.0;
        if !pending
            && info.is_some_and(|p| p.connection == crate::usage::ConnectionState::LoginRequired)
        {
            self.text(
                Area::Body,
                R::new(ROW_LEFT, y, ROW_WIDTH, 18.0),
                model.text(
                    "CLI에서 로그인한 뒤 오버레이 메뉴에서 새로고침하세요.",
                    "Sign in via the CLI, then choose Refresh in the overlay menu.",
                ),
                11.0,
                TEXT_2,
                false,
            );
            y += 22.0;
        }
        self.text(
            Area::Body,
            R::new(ROW_LEFT, y, 262.0, 17.0),
            model.text("실행 파일", "Executable"),
            12.0,
            TEXT_2,
            false,
        );
        let path = draft.executable_path.clone().unwrap_or_else(|| {
            match info.and_then(|probe| probe.detected_path.as_ref()) {
                Some(path) => model
                    .text(
                        &format!("자동 탐지 ({path})"),
                        &format!("Auto-detect ({path})"),
                    )
                    .into(),
                None if info.is_some_and(|p| p.initial_scan_completed && !p.detected) => model
                    .text(
                        "자동 탐지 실패 · 실행 파일을 선택하세요",
                        "Not found · Choose an executable",
                    )
                    .into(),
                None => model.text("자동 탐지", "Auto-detect").into(),
            }
        });
        let choosing = model.inspecting == Some(provider);
        let choice = if choosing {
            model.text("확인 중", "Checking")
        } else {
            model.text("선택", "Choose")
        };
        let choice_width = label_width(choice, 11.0) + 18.0;
        let reset_label = model.text("자동 탐지로 되돌리기", "Reset to auto-detect");
        let reset_width = label_width(reset_label, 11.0) + 18.0;
        let reset_x = ROW_RIGHT - reset_width;
        let actions_right = if draft.executable_path.is_some() {
            reset_x - 6.0
        } else {
            ROW_RIGHT
        };
        let choice_x = actions_right - choice_width;
        self.full_value(
            R::new(ROW_LEFT, y + 16.0, choice_x - ROW_LEFT - 10.0, 16.0),
            &path,
        );
        self.button(
            Area::Body,
            R::new(choice_x, y + 3.0, choice_width, 24.0),
            Target::Choose(provider),
            choice,
            model.ready(),
            Button::Compact,
        );
        self.elements.last_mut().unwrap().name = model
            .text(
                &format!("{name} 실행 파일 선택"),
                &format!("Choose {name} executable"),
            )
            .into();
        if draft.executable_path.is_some() {
            self.button(
                Area::Body,
                R::new(reset_x, y + 3.0, reset_width, 24.0),
                Target::Reset(provider),
                reset_label,
                model.ready(),
                Button::Compact,
            );
        }
        y += 38.0;

        if provider == ProviderId::ClaudeCode {
            y = self.row_separator(y);
            self.text(
                Area::Body,
                R::new(ROW_LEFT, y, ROW_WIDTH - 54.0, 18.0),
                model.text(
                    "상시 조회 허용 · 저장 시 적용",
                    "Allow background checks · applies on save",
                ),
                12.0,
                TEXT_2,
                false,
            );
            self.text(Area::Body, R::new(ROW_LEFT, y + 20.0, ROW_WIDTH - 54.0, 34.0),
                model.text("로컬 Claude 로그인 토큰을 조회할 때마다 읽어 Anthropic 사용량 API에만 보냅니다. 토큰을 저장하거나 갱신하지 않습니다.",
                    "Reads your local Claude login token on each check and sends it only to the Anthropic usage API. Tokens are never stored or refreshed."),
                11.0, TEXT_2, false);
            self.switch_at(
                ROW_RIGHT - 44.0,
                y + 14.0,
                Target::Consent,
                model.text(
                    "Claude Code 사용량 조회 동의",
                    "Claude Code usage API consent",
                ),
                draft.oauth_consent,
                model.ready(),
            );
            y += 60.0;
            if !model.profiles.is_empty() || !model.profile_feedback.is_empty() {
                y = self.row_separator(y);
                y = self.statusline(model, y, true);
            }
        }

        let scopes = details::scopes(model, draft, info);
        if !scopes.is_empty() {
            y = self.row_separator(y);
            self.text(
                Area::Body,
                R::new(ROW_LEFT, y, ROW_WIDTH, 17.0),
                model.text("표시할 모델", "Visible models"),
                12.0,
                TEXT_2,
                false,
            );
            self.text(
                Area::Body,
                R::new(ROW_LEFT, y + 19.0, ROW_WIDTH, 17.0),
                model.text(
                    "숨긴 모델은 오버레이, 페이스 상세, 알림에서 모두 제외됩니다.",
                    "Hidden models are excluded from the overlay, pace details, and notifications.",
                ),
                11.0,
                TEXT_2,
                false,
            );
            y += 41.0;
            let mut x = ROW_LEFT;
            for scope in scopes {
                let short = short_group_label(&scope.name);
                let short = if short.is_empty() {
                    &scope.name
                } else {
                    &short
                };
                let note_width = if scope.observed {
                    0.0
                } else {
                    6.0 + label_width(model.text("미관측", "Not observed"), 10.0)
                };
                let width = (39.0 + label_width(short, 12.0) + note_width).min(ROW_WIDTH);
                if x + width > ROW_RIGHT {
                    x = ROW_LEFT;
                    y += 32.0;
                }
                self.button(
                    Area::Body,
                    R::new(x, y, width, 26.0),
                    Target::Scope(provider, scope.name.clone()),
                    short,
                    model.ready() && !scope.locked,
                    Button::Scope {
                        observed: scope.observed,
                        locked: scope.locked,
                    },
                );
                let entry = self.elements.last_mut().unwrap();
                entry.role = Some(Role::CheckBox);
                entry.selected = Some(scope.visible);
                entry.name = model
                    .text(
                        &format!("{name} {short} 표시"),
                        &format!("Show {name} {short}"),
                    )
                    .into();
                entry.tooltip = if scope.locked {
                    Some(
                        model
                            .text(
                                "마지막으로 표시 중인 모델은 숨길 수 없습니다.",
                                "The last visible model cannot be hidden.",
                            )
                            .into(),
                    )
                } else if short != &scope.name {
                    Some(scope.name)
                } else {
                    None
                };
                x += width + 6.0;
            }
            y += 36.0;
        }
        y = self.row_separator(y);
        let title = model.text("OS 경고 알림", "OS warning notifications");
        self.text(
            Area::Body,
            R::new(ROW_LEFT, y + 4.0, ROW_WIDTH - 54.0, 20.0),
            title,
            12.0,
            TEXT_2,
            false,
        );
        self.switch_at(
            ROW_RIGHT - 44.0,
            y,
            Target::Notifications(provider),
            &format!("{name} {title}"),
            draft.notifications_enabled,
            model.ready(),
        );
        self.elements[group].rect.h = y + 37.0 - top;
        y + 37.0
    }

    fn full_value(&mut self, rect: R, text: &str) {
        self.text(Area::Body, rect, text, 11.0, PATH_INK, false);
        self.elements.last_mut().unwrap().tooltip = Some(text.into());
    }

    fn statusline(&mut self, model: &Model, mut y: f32, enabled: bool) -> f32 {
        for (index, profile) in model
            .profiles
            .iter()
            .filter(|p| {
                enabled || details::status_actions(p.status).contains(&StatusLineAction::Disconnect)
            })
            .enumerate()
        {
            if index > 0 {
                y += 6.0;
            }
            let (badge, tone) = details::status_badge(model, profile.status);
            let waiting = profile.status == crate::statusline::StatusLineStatus::Connected
                && profile.last_received_at.is_none()
                && profile.ipc_issue.is_none();
            self.text(
                Area::Body,
                R::new(ROW_LEFT, y + 4.0, 68.0, 18.0),
                "statusLine",
                12.0,
                TEXT_2,
                false,
            );
            let mut x = ROW_RIGHT;
            let badge_x = ROW_LEFT + 67.0;
            for &action in details::status_actions(profile.status).iter().rev() {
                if !enabled && action != StatusLineAction::Disconnect {
                    continue;
                }
                let label = match action {
                    StatusLineAction::Connect => {
                        model.text("statusLine 연결", "Connect statusLine")
                    }
                    StatusLineAction::Reconnect => model.text("다시 연결", "Reconnect"),
                    StatusLineAction::Disconnect => model.text("해제", "Disconnect"),
                };
                let width = label_width(label, 11.0) + 18.0;
                x -= width;
                self.button(
                    Area::Body,
                    R::new(x, y, width, 24.0),
                    Target::StatusLine(profile.settings_path.clone(), action),
                    label,
                    model.profile_running.is_none(),
                    Button::Compact,
                );
                x -= 6.0;
            }
            let badge_width = (label_width(badge, 11.0) + 14.0).min(x - badge_x);
            self.badge(badge_x, y + 2.0, badge_width, badge, tone);
            self.text(
                Area::Body,
                R::new(ROW_LEFT, y + 28.0, ROW_WIDTH, 16.0),
                if !enabled {
                    model.text(
                        "서비스가 꺼져도 statusLine 연결은 유지됩니다.",
                        "Turning off the service keeps statusLine connected.",
                    )
                } else if waiting {
                    model.text(
                        "첫 수신 대기 · Claude Code 세션에서 사용량이 도착하면 표시됩니다.",
                        "Waiting for the first usage update from a Claude Code session.",
                    )
                } else {
                    model.text(
                        "상시 조회 없이 세션 사용량을 받을 수 있습니다.",
                        "Receive session usage without background checks.",
                    )
                },
                11.0,
                TEXT_2,
                false,
            );
            self.text(
                Area::Body,
                R::new(ROW_LEFT, y + 46.0, ROW_WIDTH, 16.0),
                model.text(
                    "연결·해제는 확인 즉시 적용되며 저장하지 않아도 유지됩니다.",
                    "Link changes take effect immediately and are kept even if you discard edits.",
                ),
                11.0,
                TEXT_2,
                false,
            );
            let received = profile
                .last_received_at
                .map(|time| {
                    format_reset_time(Some(time), ClockContext::local_now(), model.draft.language)
                })
                .unwrap_or_else(|| model.text("수신 기록 없음", "No data received yet").into());
            let received = format!(
                "{} {received}",
                model.text("마지막 수신:", "Last received:")
            );
            let path = (model.profiles.len() > 1).then_some(profile.settings_path.as_str());
            y = self.statusline_meta(y + 65.0, &received, path);
            if let Some(command) = profile
                .decoded_original_command
                .as_ref()
                .or(profile.current_command.as_ref())
            {
                self.bordered_box(
                    Area::Body,
                    R::new(ROW_LEFT, y, ROW_WIDTH, 21.0),
                    [0, 0, 0, 66],
                    HAIRLINE,
                    5.0,
                );
                self.full_value(
                    R::new(ROW_LEFT + 6.0, y + 3.0, ROW_WIDTH - 12.0, 16.0),
                    &format!(
                        "{} {command}",
                        model.text("원래 명령:", "Original command:")
                    ),
                );
                y += 25.0;
            }
            for (message, ink) in [
                (details::status_guidance(model, profile), WARN),
                (
                    profile
                        .ipc_issue
                        .map(|issue| details::ipc_message(model, issue)),
                    TEXT_2,
                ),
            ]
            .into_iter()
            {
                let Some(message) = message else { continue };
                self.text(
                    Area::Body,
                    R::new(ROW_LEFT, y, ROW_WIDTH, 56.0),
                    message,
                    11.0,
                    ink,
                    false,
                );
                self.elements.last_mut().unwrap().live = profile.ipc_issue.is_some();
                y += 57.0;
            }
        }
        if !model.profile_feedback.is_empty() {
            self.status(
                Area::Body,
                R::new(ROW_LEFT, y, ROW_WIDTH, 38.0),
                &model.profile_feedback,
            );
            y += 42.0;
        }
        y
    }

    fn statusline_meta(&mut self, y: f32, received: &str, path: Option<&str>) -> f32 {
        let (line, gap, size) = (16.0, 6.0, 11.0);
        let width = path.map_or(0.0, |path| label_width(path, size).min(240.0));
        let fits = path.is_some() && label_width(received, size) + gap + width <= ROW_WIDTH;
        let received_width = if fits {
            ROW_WIDTH - width - gap
        } else {
            ROW_WIDTH
        };
        self.text(
            Area::Body,
            R::new(ROW_LEFT, y, received_width, line),
            received,
            size,
            TEXT_2,
            false,
        );
        if let Some(path) = path {
            let (x, path_y) = if fits {
                (ROW_RIGHT - width, y)
            } else {
                (ROW_LEFT, y + line + gap)
            };
            self.text(
                Area::Body,
                R::new(x, path_y, width, line),
                path,
                size,
                TEXT_2,
                false,
            );
            let entry = self.elements.last_mut().unwrap();
            entry.tooltip = Some(path.into());
            entry.right_aligned = fits;
            return path_y + line + 2.0;
        }
        y + line + 2.0
    }

    pub(super) fn status_dialog(&mut self, model: &Model, path: &str, action: StatusLineAction) {
        let title = match action {
            StatusLineAction::Disconnect => {
                model.text("statusLine 연결을 해제할까요?", "Disconnect statusLine?")
            }
            StatusLineAction::Reconnect => {
                model.text("statusLine을 다시 연결할까요?", "Reconnect statusLine?")
            }
            StatusLineAction::Connect => model.text(
                "Claude statusLine을 연결할까요?",
                "Connect Claude statusLine?",
            ),
        };
        let description = if action == StatusLineAction::Disconnect {
            model.text(&format!("{path}에서 QuotaPacer 브리지를 제거하고 원래 statusLine 설정으로 되돌립니다."),
                &format!("Removes the QuotaPacer bridge from {path} and restores the previous statusLine setting.")).to_owned()
        } else {
            model.text(&format!("~/.claude/settings.json({path})의 statusLine 항목을 수정하며, 첫 수정 전 원본 백업을 QuotaPacer 앱 데이터 폴더에 저장합니다. 기존 명령이 있으면 체이닝으로 유지됩니다."),
                &format!("Modifies the statusLine entry in ~/.claude/settings.json ({path}) and saves a backup of the original file in QuotaPacer's app data folder before the first edit. Any existing command is preserved via chaining.")).to_owned()
        };
        let description = description
            + model.text(
                " 즉시 적용되며 설정을 취소해도 유지됩니다.",
                " Applies immediately, even if you discard other settings.",
            );
        let primary = if action == StatusLineAction::Disconnect {
            model.text("해제", "Disconnect")
        } else {
            model.text("확인하고 실행", "Confirm and apply")
        };
        self.confirmation_dialog(
            title,
            &description,
            &[
                (Target::ConfirmStatusLine, primary, Button::Primary),
                (
                    Target::CancelStatusLine,
                    model.text("취소", "Cancel"),
                    Button::Normal,
                ),
            ],
            true,
        );
    }
}
