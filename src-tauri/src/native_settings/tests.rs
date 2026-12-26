use super::details;
use super::model::{Effect, Model, Section, StatusLineAction, Target};
use super::view::Frame;
use crate::native_overlay::layout::{ControlId, KeyEvent, WindowInputEvent};
use crate::native_overlay::painter::OverlayPainter;
use crate::provider::CliInfo;
use crate::settings::{EditableProviderSettings, EditableSettings, Language, PaceSettings};
use crate::statusline::{managed::BlockedReason, StatusLineProfileView, StatusLineStatus};
use crate::usage::{ConnectionState, ProviderId, UsageIssueCode};
use crate::{ProviderDiscoveryInfo, SettingsSession};
use accesskit::{Action, Role, Toggled};
use std::path::{Path, PathBuf};

fn session(id: u64, language: Language) -> SettingsSession {
    SettingsSession {
        session_id: id,
        launch_at_login: false,
        overlay_visible: true,
        weekly_resets: Vec::new(),
        settings: EditableSettings {
            language,
            pace_settings: PaceSettings::default(),
            overlay_opacity: 75,
            providers: ProviderId::REGISTERED
                .into_iter()
                .map(|provider| EditableProviderSettings {
                    provider,
                    enabled: false,
                    oauth_consent: false,
                    executable_path: None,
                    notifications_enabled: false,
                    hidden_scopes: Vec::new(),
                })
                .collect(),
        },
        provider_discovery: ProviderId::REGISTERED
            .into_iter()
            .map(|provider| ProviderDiscoveryInfo {
                provider,
                initial_scan_completed: true,
                detected: true,
                compatible: true,
                version: Some("1.2.3".into()),
                detected_path: Some("fixture/cli".into()),
                connection: ConnectionState::Ready,
                issue_code: None,
                error_message: None,
                available_scopes: Vec::new(),
                has_base_windows: true,
            })
            .collect(),
    }
}

fn model(language: Language) -> Model {
    let session = session(7, language);
    let mut model = Model::new(session.settings.clone(), None);
    model.set_session(session);
    model
}

fn click(model: &mut Model, target: Target) -> Option<Effect> {
    let frame = Frame::build(model);
    model.apply_action(target, Action::Click, None, &frame)
}

fn profile(status: StatusLineStatus) -> StatusLineProfileView {
    StatusLineProfileView {
        profile_id: "fixture".into(),
        settings_path: "fixture/settings.json".into(),
        config_dir: "fixture".into(),
        status,
        blocked_reason: None,
        current_command: None,
        decoded_original_command: None,
        ping_pong_detected: false,
        last_received_at: None,
        ipc_issue: None,
    }
}

fn tree_has_text(frame: &Frame, model: &Model, needle: &str) -> bool {
    frame.tree(model, 1.0).tree.nodes.iter().any(|(_, node)| {
        node.label().is_some_and(|label| label.contains(needle))
            || node
                .description()
                .is_some_and(|description| description.contains(needle))
    })
}

#[test]
fn service_order_hints_and_status_do_not_modify_the_draft() {
    let mut model = model(Language::En);
    let frame = Frame::build(&mut model);
    let order = frame.tab_order(false);
    let enabled: Vec<_> = order
        .iter()
        .filter_map(|target| {
            if let Target::Enabled(provider) = target {
                Some(*provider)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(enabled, ProviderId::REGISTERED);
    assert!(tree_has_text(&frame, &model, "Detected · Turn on"));
    assert!(!model.dirty());
    click(&mut model, Target::Detected(ProviderId::Codex));
    assert!(model.dirty());
    assert!(model.draft.providers[0].enabled);
    assert!(!model.saved_provider(ProviderId::Codex).unwrap().enabled);
}

fn enable_provider(model: &mut Model, provider: ProviderId) {
    if let Some(entry) = model
        .draft
        .providers
        .iter_mut()
        .find(|entry| entry.provider == provider)
    {
        entry.enabled = true;
    }
}

fn enable_all_providers(language: Language) -> Model {
    let mut s = session(7, language);
    for entry in &mut s.settings.providers {
        entry.enabled = true;
    }
    let mut model = Model::new(s.settings.clone(), None);
    model.set_session(s);
    model
}

#[test]
fn setup_requires_a_completed_empty_scan_and_a_valid_choice() {
    let mut m = model(Language::Ko);
    for probe in &mut m.discovery {
        probe.detected = false;
        probe.detected_path = None;
        probe.compatible = false;
        probe.connection = ConnectionState::Disabled;
    }
    m.discovery[0].initial_scan_completed = false;
    assert!(!m.needs_setup());
    m.discovery[0].initial_scan_completed = true;
    let frame = Frame::build(&mut m);
    assert!(frame.body_rect(&Target::ExpandPlan).is_some());
    assert!(frame.body_rect(&Target::Preset(0)).is_none());
    let id = ProviderId::Codex;
    let target = Target::Choose(id);
    assert!(frame.body_rect(&target).is_some());
    click(&mut m, target.clone());
    m.finish_inspection(id, Some(Err("invalid".into())));
    assert!(!m.dirty());
    click(&mut m, target);
    m.finish_inspection(
        id,
        Some(Ok((
            PathBuf::from("test-cli"),
            CliInfo {
                path: "test-cli".into(),
                version: "1".into(),
                meets_recommended_version: true,
                app_server_supported: true,
            },
        ))),
    );
    assert!(m.draft.providers[0].enabled);
    assert!(!m.saved_provider(id).unwrap().enabled);
    assert!(tree_has_text(&Frame::build(&mut m), &m, "저장 전"));
    click(&mut m, Target::ExpandPlan);
    assert!(Frame::build(&mut m).body_rect(&Target::Preset(0)).is_some());
}

#[test]
fn session_waiting_copy_disappears_after_first_report() {
    let mut m = enable_all_providers(Language::Ko);
    m.profiles = vec![profile(StatusLineStatus::Connected)];
    m.section = Some(Section::Claude);
    let frame = Frame::build(&mut m);
    assert!(tree_has_text(&frame, &m, "첫 수신 대기"));
    assert!(tree_has_text(&frame, &m, "확인 즉시 적용"));
    m.profiles[0].last_received_at = Some(1_764_385_200);
    assert!(!tree_has_text(&Frame::build(&mut m), &m, "첫 수신 대기"));
}

#[test]
fn cli_picker_validates_before_replacing_and_reset_is_a_draft() {
    let mut model = enable_all_providers(Language::En);
    let target = Target::Choose(ProviderId::Codex);
    assert!(matches!(
        click(&mut model, target.clone()),
        Some(Effect::Choose(ProviderId::Codex, _))
    ));
    assert!(!model.ready());
    model.finish_inspection(ProviderId::Codex, Some(Err("invalid".into())));
    assert_eq!(model.message, "invalid");
    assert!(!model.dirty());
    click(&mut model, target);
    let path = PathBuf::from("fixture/codex");
    model.finish_inspection(
        ProviderId::Codex,
        Some(Ok((
            path,
            CliInfo {
                path: "fixture/codex".into(),
                version: "9.0".into(),
                meets_recommended_version: true,
                app_server_supported: true,
            },
        ))),
    );
    assert_eq!(
        model.draft.providers[0].executable_path.as_deref(),
        Some("fixture/codex")
    );
    assert_eq!(model.inspected_versions[&ProviderId::Codex], "9.0");
    click(&mut model, Target::Reset(ProviderId::Codex));
    assert!(!model.dirty());
    assert!(model.inspected_versions.is_empty());
}

#[test]
fn permission_result_and_deferred_close_preserve_app_draft_rules() {
    let mut model = enable_all_providers(Language::En);
    let target = Target::Notifications(ProviderId::Codex);
    assert!(matches!(
        click(&mut model, target.clone()),
        Some(Effect::Notifications(ProviderId::Codex))
    ));
    model.finish_permission(ProviderId::Codex, Ok(false));
    assert!(model
        .message
        .contains("Inline warnings will remain visible"));
    assert!(!model.dirty());
    click(&mut model, target.clone());
    assert!(model.request_close().is_none());
    assert!(!model.confirm_close);
    model.finish_permission(ProviderId::Codex, Ok(true));
    assert!(model.draft.providers[0].notifications_enabled);
    assert!(model.confirm_close);
    click(&mut model, Target::KeepEditing);
    assert!(!model.modal());
    click(&mut model, target);
    assert!(!model.dirty());
}

#[test]
fn history_is_immediate_and_does_not_dirty_the_form() {
    let mut model = model(Language::Ko);
    assert!(click(&mut model, Target::DeleteHistory).is_none());
    assert!(model.confirm_clear_history);
    assert_eq!(model.focus, Some(Target::CancelClearHistory));
    click(&mut model, Target::CancelClearHistory);
    assert!(!model.confirm_clear_history);
    assert!(!model.clearing_history);

    assert!(click(&mut model, Target::DeleteHistory).is_none());
    assert!(matches!(
        click(&mut model, Target::ConfirmClearHistory),
        Some(Effect::ClearHistory)
    ));
    assert!(model.clearing_history);
    assert!(!model.dirty());
    assert!(click(&mut model, Target::DeleteHistory).is_none());
}

#[test]
fn disabled_provider_cards_collapse_and_ctrl_s_saves_draft() {
    let mut model = model(Language::En);
    let collapsed = Frame::build(&mut model);
    assert!(collapsed
        .body_rect(&Target::Choose(ProviderId::Codex))
        .is_none());
    click(&mut model, Target::Enabled(ProviderId::Codex));
    let expanded = Frame::build(&mut model);
    assert!(expanded
        .body_rect(&Target::Choose(ProviderId::Codex))
        .is_some());
    assert!(tree_has_text(
        &expanded,
        &model,
        "You have unsaved changes."
    ));

    let save_effect = model
        .input(WindowInputEvent::Key(KeyEvent::Save), &expanded, 1.0)
        .effect;
    assert!(matches!(
        save_effect,
        Some(Effect::Save { close: false, .. })
    ));
}

#[test]
fn global_save_captures_all_edits_and_cancel_closes_new_session() {
    let mut model = enable_all_providers(Language::En);
    click(&mut model, Target::Launch);
    click(&mut model, Target::Preset(3));
    click(&mut model, Target::Consent);
    click(&mut model, Target::Notifications(ProviderId::Codex));
    model.finish_permission(ProviderId::Codex, Ok(true));
    let frame = Frame::build(&mut model);
    let preview = model.apply_action(Target::Opacity, Action::SetValue, Some(66.0), &frame);
    assert!(matches!(preview, Some(Effect::Opacity(7, 1, 66))));
    assert!(model.request_close().is_none());
    let Some(Effect::Save {
        session: id,
        settings,
        launch,
        close,
    }) = click(&mut model, Target::SaveAndClose)
    else {
        panic!("missing save effect")
    };
    assert_eq!(id, 7);
    assert_eq!(settings.overlay_opacity, 66);
    assert_eq!(
        settings.pace_settings.weekday_weights,
        [4, 4, 4, 4, 4, 10, 10]
    );
    assert!(
        settings
            .providers
            .iter()
            .find(|p| p.provider == ProviderId::ClaudeCode)
            .unwrap()
            .oauth_consent
    );
    assert!(settings.providers[0].notifications_enabled && launch && close);
    let mut saved = session(8, Language::En);
    saved.settings = settings;
    saved.launch_at_login = launch;
    assert!(matches!(
        model.save_finished(Ok(saved), close),
        Some(Effect::Close(Some(8)))
    ));
    assert!(!model.dirty());
}

#[test]
fn reopening_starts_from_the_latest_saved_value_and_invalid_weights_recover() {
    let mut model = model(Language::Ko);
    click(&mut model, Target::Launch);
    let mut reloaded = session(8, Language::En);
    reloaded.settings.pace_settings.weekday_weights = [0; 7];
    model.set_session(reloaded);
    assert_eq!(model.draft.language, Language::En);
    assert_eq!(model.draft.pace_settings.weekday_weights, [5; 7]);
    assert!(!model.launch);
    assert!(model.dirty());
    assert!(model.weight_message.contains("Invalid daily intensity"));
}

#[test]
fn services_and_plan_deep_links_move_scroll_without_moving_focus() {
    let mut model = model(Language::En);
    model.focus = Some(Target::Close);
    model.section = Some(Section::Plan);
    Frame::build(&mut model);
    let plan = model.scroll;
    assert!(plan > 0.0);
    model.section = Some(Section::Services);
    let frame = Frame::build(&mut model);
    assert!(model.scroll < plan);
    assert!(frame
        .body_rect(&Target::Enabled(ProviderId::Codex))
        .is_some_and(|rect| frame.viewport.contains(rect.x, rect.y)));
    assert_eq!(model.focus, Some(Target::Close));
}

#[test]
fn protected_scope_and_unobserved_hidden_scope_are_independent() {
    let mut model = enable_all_providers(Language::En);
    let provider = ProviderId::Antigravity;
    let info = model
        .discovery
        .iter_mut()
        .find(|info| info.provider == provider)
        .unwrap();
    info.available_scopes = vec!["Gemini Models".into(), "Claude and GPT models".into()];
    info.has_base_windows = false;
    let draft = model
        .draft
        .providers
        .iter_mut()
        .find(|entry| entry.provider == provider)
        .unwrap();
    draft.hidden_scopes = vec!["Old model".into(), "Claude and GPT models".into()];
    let locked = Target::Scope(provider, "Gemini Models".into());
    let frame = Frame::build(&mut model);
    assert!(!frame.available(&locked, false, false));
    assert!(tree_has_text(
        &frame,
        &model,
        "last visible model cannot be hidden"
    ));
    click(&mut model, Target::Scope(provider, "Old model".into()));
    let draft = model
        .draft
        .providers
        .iter()
        .find(|entry| entry.provider == provider)
        .unwrap();
    assert_eq!(draft.hidden_scopes, ["Claude and GPT models"]);
    let info = model
        .discovery
        .iter_mut()
        .find(|info| info.provider == provider)
        .unwrap();
    info.has_base_windows = true;
    let frame = Frame::build(&mut model);
    assert!(frame.available(&locked, false, false));
}

#[test]
fn disabled_claude_keeps_the_disconnect_action() {
    let mut m = model(Language::Ko);
    let p = profile(StatusLineStatus::Connected);
    let path = p.settings_path.clone();
    m.profiles = vec![p];
    let frame = Frame::build(&mut m);
    assert!(frame.body_rect(&Target::Consent).is_none());
    assert!(frame
        .body_rect(&Target::StatusLine(path, StatusLineAction::Disconnect))
        .is_some());
}

#[test]
fn statusline_shows_original_command_then_requests_the_confirmed_effect() {
    let mut model = enable_all_providers(Language::En);
    let mut profile = profile(StatusLineStatus::External);
    profile.decoded_original_command = Some("original --arg".into());
    profile.current_command = Some("wrapper --chain".into());
    profile.last_received_at = Some(1_780_000_000);
    let path = profile.settings_path.clone();
    model.profiles = vec![profile];
    let frame = Frame::build(&mut model);
    assert!(tree_has_text(&frame, &model, "original --arg"));
    assert!(!tree_has_text(&frame, &model, "wrapper --chain"));
    assert!(!tree_has_text(&frame, &model, "No data received yet"));
    let control = Target::StatusLine(path.clone(), StatusLineAction::Connect);
    model.focus = Some(control.clone());
    assert!(click(&mut model, control.clone()).is_none());
    assert_eq!(model.focus, Some(Target::CancelStatusLine));
    let frame = Frame::build(&mut model);
    assert!(tree_has_text(&frame, &model, "saves a backup"));
    assert!(!frame.available(&Target::Close, true, false));
    click(&mut model, Target::CancelStatusLine);
    assert_eq!(model.focus, Some(control.clone()));
    click(&mut model, control);
    assert!(matches!(click(&mut model, Target::ConfirmStatusLine),
        Some(Effect::StatusLine(actual, StatusLineAction::Connect)) if actual == path));
    assert!(!model.dirty());
}

#[test]
fn statusline_reconnect_and_blocked_states_match_the_actions_and_help() {
    let model = model(Language::En);
    let mut profile = profile(StatusLineStatus::Blocked);
    profile.blocked_reason = Some(BlockedReason::AllowManagedHooksOnly);
    assert!(details::status_guidance(&model, &profile)
        .unwrap()
        .contains("allowManagedHooksOnly"));
    assert!(details::status_actions(profile.status).is_empty());
    profile.status = StatusLineStatus::Displaced;
    profile.ping_pong_detected = true;
    assert!(details::status_guidance(&model, &profile)
        .unwrap()
        .contains("within 24 hours"));
    assert_eq!(
        details::status_actions(profile.status),
        [StatusLineAction::Reconnect]
    );
    profile.status = StatusLineStatus::Nested;
    assert!(details::status_guidance(&model, &profile)
        .unwrap()
        .contains("wrapping"));
    assert!(details::status_actions(profile.status).is_empty());
    assert_eq!(
        details::status_actions(StatusLineStatus::ConnectedStale),
        [StatusLineAction::Reconnect, StatusLineAction::Disconnect]
    );
}

#[test]
fn provider_badge_uses_matching_persisted_auth_and_inspected_version() {
    let mut opening = session(7, Language::En);
    opening.settings.providers[0].enabled = true;
    opening.provider_discovery[0].connection = ConnectionState::UnsupportedAuth;
    opening.provider_discovery[0].issue_code = Some(UsageIssueCode::ApiKeyAuthUnsupported);
    let mut model = Model::new(opening.settings.clone(), None);
    model.set_session(opening);
    let badge = details::provider_badge(&model, &model.draft.providers[0], model.discovery.first());
    assert_eq!(badge.0, "API key auth");
    model.draft.providers[0].executable_path = Some("new-cli".into());
    model
        .inspected_versions
        .insert(ProviderId::Codex, "9.9".into());
    let badge = details::provider_badge(&model, &model.draft.providers[0], model.discovery.first());
    assert_eq!(badge.0, "Detected · 9.9");
}

#[test]
fn accessibility_tree_exposes_values_toggle_popup_and_dialog() {
    let mut model = model(Language::En);
    click(&mut model, Target::Language);
    let frame = Frame::build(&mut model);
    let tree = frame.tree(&model, 2.0);
    let node = |target: Target| {
        let id = tree
            .control_map
            .iter()
            .find_map(|(id, control)| {
                (*control == ControlId::Settings(target.clone())).then_some(id)
            })
            .unwrap();
        &tree
            .tree
            .nodes
            .iter()
            .find(|(node, _)| node == id)
            .unwrap()
            .1
    };
    let language = node(Target::Language);
    assert_eq!(language.role(), Role::ComboBox);
    assert_eq!(language.is_expanded(), Some(true));
    assert!(language.active_descendant().is_some());
    let slider = node(Target::Weight(0));
    assert_eq!(slider.role(), Role::Slider);
    assert_eq!(slider.numeric_value(), Some(5.0));
    assert_eq!(slider.max_numeric_value(), Some(10.0));
    assert!(slider.value().unwrap().contains("14.3%"));
    assert_eq!(node(Target::Launch).toggled(), Some(Toggled::False));
    click(&mut model, Target::Launch);
    model.request_close();
    let frame = Frame::build(&mut model);
    let tree = frame.tree(&model, 1.0);
    assert!(tree
        .tree
        .nodes
        .iter()
        .any(|(_, n)| n.role() == Role::AlertDialog && n.is_modal()));
    assert!(!tree
        .control_map
        .values()
        .any(|id| *id == ControlId::Settings(Target::Launch)));
}

#[test]
fn opacity_tooltip_is_transient_and_values_are_integral() {
    let mut model = model(Language::En);
    assert!(model.opacity_tooltip_until.is_none());
    model.focus = Some(Target::Opacity);
    let frame = Frame::build(&mut model);
    let result = model.input(WindowInputEvent::Key(KeyEvent::Right), &frame, 1.0);
    assert!(matches!(result.effect, Some(Effect::Opacity(7, 1, 76))));
    assert!(model.opacity_tooltip_until.is_some());
}

#[test]
fn tooltip_fits_short_labels_and_wraps_long_values_inside_the_window() {
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
    let mut painter = OverlayPainter::new(Some(&resources));
    let mut model = model(Language::En);
    let frame = Frame::build(&mut model);
    let (anchor, label) = frame.tooltip_at(493.0, 30.0).unwrap();
    assert_eq!(label, "Close");
    let tooltip_bounds = |model: &mut Model, painter: &mut OverlayPainter| {
        let mut frame = Frame::build(model);
        frame.paint(model, painter, 2.0);
        frame
            .tree(model, 2.0)
            .tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::Tooltip)
            .unwrap()
            .1
            .bounds()
            .unwrap()
    };
    model.tooltip = Some((anchor, label));
    let compact = tooltip_bounds(&mut model, &mut painter);
    assert!(compact.x1 - compact.x0 < 100.0);
    assert!(compact.y0 >= f64::from(anchor.bottom()) * 2.0);

    let path = format!("C:/{}", "deeply-nested-folder/".repeat(15));
    model.tooltip = Some((anchor, path));
    let wrapped = tooltip_bounds(&mut model, &mut painter);
    assert!(wrapped.y1 - wrapped.y0 > compact.y1 - compact.y0);
    assert!(wrapped.x0 >= 0.0 && wrapped.x1 <= 1040.0);
    assert!(wrapped.y0 >= 0.0 && wrapped.y1 <= 1320.0);
}

#[test]
fn confirmation_dialogs_cover_the_background_and_order_buttons_left_to_right() {
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
    let mut painter = OverlayPainter::new(Some(&resources));
    for (action, title, expected) in [
        (
            None,
            "Save your changes?",
            vec![Target::SaveAndClose, Target::Discard, Target::KeepEditing],
        ),
        (
            Some(StatusLineAction::Connect),
            "Connect Claude statusLine?",
            vec![Target::ConfirmStatusLine, Target::CancelStatusLine],
        ),
        (
            Some(StatusLineAction::Disconnect),
            "Disconnect statusLine?",
            vec![Target::ConfirmStatusLine, Target::CancelStatusLine],
        ),
    ] {
        let mut model = model(Language::En);
        if let Some(action) = action {
            let status = if action == StatusLineAction::Disconnect {
                StatusLineStatus::Connected
            } else {
                StatusLineStatus::Absent
            };
            let profile = profile(status);
            let target = Target::StatusLine(profile.settings_path.clone(), action);
            enable_provider(&mut model, ProviderId::ClaudeCode);
            model.profiles = vec![profile];
            model.section = Some(Section::Services);
            click(&mut model, target);
        } else {
            click(&mut model, Target::Launch);
            click(&mut model, Target::Close);
        }
        let mut frame = Frame::build(&mut model);
        let pixels = frame.paint(&model, &mut painter, 1.0);
        let snapshot = frame.tree(&model, 1.0);
        let dialog = &snapshot
            .tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::AlertDialog)
            .unwrap()
            .1;
        assert_eq!(dialog.label(), Some(title));
        assert!(dialog.is_modal());
        let rect = dialog.bounds().unwrap();
        let x = rect.x0 as usize + 10;
        let y = ((rect.y0 + rect.y1) / 2.0) as usize;
        let offset = (y * pixels.width() as usize + x) * 4;
        assert_eq!(
            &pixels.data()[offset..offset + 4],
            &crate::native_overlay::painter::SURFACE_2,
        );

        let buttons: Vec<_> = dialog
            .children()
            .iter()
            .filter_map(|id| {
                let ControlId::Settings(target) = snapshot.control_map.get(id)? else {
                    return None;
                };
                let (_, button) = snapshot
                    .tree
                    .nodes
                    .iter()
                    .find(|(node_id, _)| node_id == id)?;
                assert_eq!(button.role(), Role::Button);
                assert!(button.supports_action(Action::Click));
                Some((target.clone(), button.bounds().unwrap()))
            })
            .collect();
        assert_eq!(
            buttons.iter().map(|(target, _)| target).collect::<Vec<_>>(),
            expected.iter().collect::<Vec<_>>()
        );
        assert_eq!(frame.tab_order(true), expected);
        assert!(buttons
            .windows(2)
            .all(|pair| pair[0].1.x1 + 8.0 == pair[1].1.x0));
        assert_eq!(buttons.last().unwrap().1.x1, rect.x1 - 21.0);
        assert_eq!(
            snapshot.control_map.get(&snapshot.tree.focus),
            Some(&ControlId::Settings(expected.last().unwrap().clone()))
        );
        let enter = model.input(WindowInputEvent::Key(KeyEvent::Enter), &frame, 1.0);
        assert!(enter.effect.is_none() && !model.modal());
    }
}

#[test]
fn pointer_focus_has_no_ring_until_keyboard_input_in_an_active_window() {
    let resources = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
    let mut painter = OverlayPainter::new(Some(&resources));
    let mut model = model(Language::En);
    let mut frame = Frame::build(&mut model);
    let plain = frame.paint(&model, &mut painter, 1.0).data().to_vec();
    let mut pixels = |model: &mut Model| {
        let mut frame = Frame::build(model);
        frame.paint(model, &mut painter, 1.0).data().to_vec()
    };

    let snapshot = frame.tree(&model, 1.0);
    let close = snapshot
        .tree
        .nodes
        .iter()
        .find(|(id, _)| snapshot.control_map.get(id) == Some(&ControlId::Settings(Target::Close)))
        .and_then(|(_, node)| node.bounds())
        .unwrap();
    let (x, y) = (
        ((close.x0 + close.x1) / 2.0) as i32,
        ((close.y0 + close.y1) / 2.0) as i32,
    );
    model.input(WindowInputEvent::LeftDown { x, y }, &frame, 1.0);
    model.input(WindowInputEvent::LeftUp { x: 0, y: 0 }, &frame, 1.0);
    assert_eq!(model.focus, Some(Target::Close));
    assert_eq!(model.ring_target(), None);
    assert!(pixels(&mut model) == plain, "a click must not paint a ring");

    // A key that leaves focus in place reveals the ring on the clicked control.
    model.input(WindowInputEvent::Key(KeyEvent::Left), &frame, 1.0);
    assert_eq!(model.ring_target(), Some(&Target::Close));
    assert!(pixels(&mut model) != plain, "keyboard focus paints a ring");

    assert!(model.window_focus_changed(false));
    assert_eq!(model.ring_target(), None);
    assert!(
        pixels(&mut model) == plain,
        "an inactive window hides the ring"
    );
    assert!(model.window_focus_changed(true));
    assert_eq!(model.ring_target(), Some(&Target::Close));

    model.input(WindowInputEvent::LeftDown { x: 2, y: 2 }, &frame, 1.0);
    assert_eq!(model.ring_target(), None);
}

#[test]
fn executable_actions_follow_reading_order_and_profile_paths_share_metadata_rows() {
    let mut model = enable_all_providers(Language::En);
    let codex = ProviderId::Codex;
    model
        .draft
        .providers
        .iter_mut()
        .find(|provider| provider.provider == codex)
        .unwrap()
        .executable_path = Some("C:/fixture/codex.exe".into());
    model.profiles = [StatusLineStatus::Absent, StatusLineStatus::Connected]
        .into_iter()
        .enumerate()
        .map(|(index, status)| {
            let mut profile = profile(status);
            profile.settings_path = format!("C:/fixture/claude-{index}/settings.json");
            profile
        })
        .collect();
    model.section = Some(Section::Services);
    let frame = Frame::build(&mut model);
    let choose = Target::Choose(codex);
    let reset = Target::Reset(codex);
    let order = frame.tab_order(false);
    assert!(order
        .windows(2)
        .any(|pair| pair == [choose.clone(), reset.clone()]));
    assert!(frame.body_rect(&choose).unwrap().right() < frame.body_rect(&reset).unwrap().x);

    let tree = frame.tree(&model, 1.0).tree;
    let row = |label: &str| {
        tree.nodes
            .iter()
            .find(|(_, node)| node.label() == Some(label))
            .unwrap()
            .1
            .bounds()
            .unwrap()
    };
    let received = row("Last received: No data received yet");
    let path = row("C:/fixture/claude-0/settings.json");
    assert!(received.y1 > received.y0);
    assert_eq!(received.y0, path.y0);
    assert!(received.x1 < path.x0);
}

#[test]
fn settings_cpu_raster_matches_golden_pngs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let resources = root.join("resources");
    assert!(
        resources.join("fonts/Pretendard-SemiBold.ttf").is_file(),
        "npm run prepare:bridge must install the pinned font before raster tests"
    );
    let fixtures = root.join("tests/fixtures/native-settings");
    for (language, scale, filename) in [
        (Language::Ko, 1.0, "home-ko-1x.png"),
        (Language::En, 2.0, "services-en-2x.png"),
    ] {
        let mut model = model(language);
        if language == Language::En {
            model.section = Some(Section::Services);
            model.profiles = vec![profile(StatusLineStatus::ConnectedStale)];
        }
        let mut frame = Frame::build(&mut model);
        let mut painter = OverlayPainter::new(Some(&resources));
        let rendered = frame.paint(&model, &mut painter, scale);
        let path = fixtures.join(filename);
        if std::env::var_os("QUOTAPACER_UPDATE_SETTINGS_GOLDENS").is_some() {
            std::fs::create_dir_all(&fixtures).unwrap();
            rendered.save_png(&path).unwrap();
        }
        let golden = tiny_skia::Pixmap::load_png(&path).unwrap();
        assert_eq!(rendered.width(), golden.width());
        assert_eq!(rendered.height(), golden.height());
        assert!(
            rendered.data() == golden.data(),
            "settings golden pixels differ in {filename}"
        );
    }
}
