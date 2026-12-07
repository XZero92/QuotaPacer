//! Webview-less settings window on Windows and Linux.
mod details;
mod model;
mod platform;
mod task;
#[cfg(test)]
mod tests;
mod view;

pub(crate) use model::Target;

use crate::native_overlay::layout::{ControlId, WindowInputEvent};
use crate::native_overlay::painter::OverlayPainter;
use crate::settings_service as service;
use crate::{
    handle_settings_window_destroyed, settings_window_position_beside_overlay, AppState,
    OverlayMenus, SettingsBuildAction, SettingsCloseAction, SettingsNativeCloseAction,
    SettingsOpenAction, SettingsReadyAction, SETTINGS_SURFACE, SETTINGS_WINDOW_GAP,
    SETTINGS_WINDOW_LABEL,
};
use accesskit::Action;
use model::{Effect, Input, Model, Section, StatusLineAction};
use platform::Platform;
use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, LogicalSize, Manager, PhysicalSize, Window, WindowEvent};
use view::{Frame, HEIGHT, WIDTH};

thread_local! {
    // The GTK objects, Win32 subclass and accessibility hosts belong to the UI thread.
    static HOST: RefCell<Option<Host>> = const { RefCell::new(None) };
}

struct Host {
    generation: u64,
    window: Window,
    model: Model,
    frame: Frame,
    painter: OverlayPainter,
    platform: Platform,
    scale: f32,
    height: f32,
    opacity_job: bool,
    pending_opacity: Option<(u64, u64, u8)>,
    tooltip_job: bool,
    profiles_revision: u64,
    discovery_revision: u64,
}

impl Host {
    fn render(&mut self) {
        self.frame = Frame::build_at_height(&mut self.model, self.height);
        self.paint();
    }

    fn paint(&mut self) {
        let pixmap = self.frame.paint(&self.model, &mut self.painter, self.scale);
        if let Err(error) = self.platform.present(&pixmap, self.scale) {
            eprintln!("[QuotaPacer] settings presentation failed: {error}");
        }
        self.painter.store_pixmap(pixmap);
        self.platform
            .update_tree(self.frame.tree(&self.model, self.scale), self.scale);
    }
}

fn with_host<T>(generation: u64, f: impl FnOnce(&mut Host) -> T) -> Option<T> {
    HOST.with(|cell| {
        let mut host = cell.try_borrow_mut().ok()?;
        host.as_mut().filter(|h| h.generation == generation).map(f)
    })
}

pub(super) fn spawn(app: &AppHandle, generation: u64) {
    let handle = app.clone();
    if let Err(error) = app.run_on_main_thread(move || {
        if let Err(error) = build(&handle, generation) {
            eprintln!("[QuotaPacer] native settings window creation failed: {error}");
            failed_build(&handle, generation);
        }
    }) {
        eprintln!("[QuotaPacer] native settings dispatch failed: {error}");
        failed_build(app, generation);
    }
}

fn failed_build(app: &AppHandle, generation: u64) {
    if let Some(state) = app.try_state::<AppState>() {
        if let Ok(mut controller) = state.settings_window.lock() {
            controller.on_build_finished(generation, false, state.exiting.load(Ordering::SeqCst));
        }
    }
}

fn build(app: &AppHandle, generation: u64) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.exiting.load(Ordering::SeqCst) {
        failed_build(app, generation);
        return Ok(());
    }
    let section = state
        .settings_window
        .lock()
        .ok()
        .and_then(|mut c| c.take_section())
        .as_deref()
        .and_then(Section::parse);
    let mut model = Model::new(state.settings.editable_settings(), section);
    let title = model.text("QuotaPacer 설정", "QuotaPacer Settings");
    let window = Window::builder(app, SETTINGS_WINDOW_LABEL)
        .title(title)
        .inner_size(f64::from(WIDTH), f64::from(HEIGHT))
        .decorations(false)
        .shadow(true)
        .resizable(false)
        .visible(false)
        .background_color(SETTINGS_SURFACE)
        .build()
        .map_err(|error| error.to_string())?;
    let height = position(&window, app);
    let platform = match Platform::attach(&window, generation, title, height) {
        Ok(platform) => platform,
        Err(error) => {
            let _ = window.destroy();
            return Err(error);
        }
    };
    install_events(&window, generation);
    let frame = Frame::build_at_height(&mut model, height);
    let scale = platform.scale(&window);
    let resources = app.path().resource_dir().ok();
    let mut host = Host {
        generation,
        window: window.clone(),
        model,
        frame,
        painter: OverlayPainter::new(resources.as_deref()),
        platform,
        scale,
        height,
        opacity_job: false,
        pending_opacity: None,
        tooltip_job: false,
        profiles_revision: 0,
        discovery_revision: 0,
    };
    host.paint();
    HOST.with(|cell| *cell.borrow_mut() = Some(host));

    let exiting = state.exiting.load(Ordering::SeqCst);
    let ready = state
        .settings_window
        .lock()
        .map(|mut c| {
            let late_section = c.take_section().as_deref().and_then(Section::parse);
            if let Some(late_section) = late_section {
                with_host(generation, |host| host.model.section = Some(late_section));
            }
            if c.on_build_finished(generation, true, exiting)
                == SettingsBuildAction::DestroyImmediately
            {
                SettingsReadyAction::Destroy { generation }
            } else {
                c.on_ready(exiting)
            }
        })
        .unwrap_or(SettingsReadyAction::Destroy { generation });
    match ready {
        SettingsReadyAction::ShowAndFocus => {
            with_host(generation, |host| {
                if host.model.section.is_some() {
                    host.render();
                }
            });
            reveal(&window, generation);
        }
        SettingsReadyAction::Destroy { .. } => {
            let _ = window.destroy();
            return Ok(());
        }
        SettingsReadyAction::None => return Ok(()),
    }

    // The first frame can show immediately. Autostart and CLI discovery run
    // independently, so probing an executable cannot hold the form disabled.
    let handle = app.clone();
    let failed = app.clone();
    task::spawn(
        "settings-session",
        move || {
            let state = handle.state::<AppState>();
            let result = service::start_session(&handle, &state, generation, Vec::new());
            let _ = handle.run_on_main_thread(move || {
                with_host(generation, |host| {
                    match result {
                        Ok(session) => host.model.set_session(session),
                        Err(error) => host.model.message = error,
                    }
                    host.render();
                });
            });
            let current = state
                .settings_window
                .lock()
                .ok()
                .and_then(|controller| controller.session_generation());
            if current == Some(generation) && !state.exiting.load(Ordering::SeqCst) {
                let discovery = service::collect_provider_discovery(&state);
                let _ = handle.run_on_main_thread(move || {
                    with_host(generation, |host| {
                        if host.discovery_revision == 0 {
                            host.model.discovery = discovery;
                            host.render();
                        }
                    });
                });
            }
        },
        move |result| {
            if let Err(error) = result {
                let _ = failed.run_on_main_thread(move || {
                    with_host(generation, |host| {
                        host.model.message = error.to_string();
                        host.render();
                    });
                });
            }
        },
    );
    refresh_profiles(app, generation);
    spawn_effect(
        app,
        generation,
        |app| service::notification_permission(app, false),
        |host, granted| {
            if host.model.permission.is_none() && !host.model.requesting_permission {
                host.model.permission = Some(granted.unwrap_or(false));
            }
            None
        },
    );
    Ok(())
}

fn position(window: &Window, app: &AppHandle) -> f32 {
    let overlay = app
        .try_state::<Arc<crate::native_overlay::NativeOverlayController>>()
        .and_then(|ctrl| ctrl.main_window_rect());
    let monitor = overlay
        .as_ref()
        .and_then(|(_, _, monitor)| monitor.clone())
        .or_else(|| window.primary_monitor().ok().flatten());
    let Some(monitor) = monitor else {
        return HEIGHT;
    };
    let work = monitor.work_area();
    let scale = monitor.scale_factor();
    let height = (HEIGHT as f64)
        .min(work.size.height as f64 / scale)
        .max(300.0);
    let size = PhysicalSize::new(
        (f64::from(WIDTH) * scale).round() as u32,
        (height * scale).round() as u32,
    );
    let _ = window.set_size(LogicalSize::new(f64::from(WIDTH), height));
    let _ = window.set_position(settings_window_position_beside_overlay(
        overlay.map(|(position, size, _)| (position, size)),
        work.position,
        work.size,
        size,
        (SETTINGS_WINDOW_GAP * scale).round() as i32,
    ));
    height as f32
}

fn reveal(window: &Window, generation: u64) {
    with_host(generation, |host| host.platform.before_show());
    let _ = window.show();
    let _ = window.unminimize();
    let _ = window.set_focus();
    with_host(generation, |host| {
        host.platform.after_show();
        host.platform.focus();
    });
}

pub(super) fn focus(app: &AppHandle, section: Option<String>) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let state = handle.state::<AppState>();
        let generation = state.settings_window.lock().ok().and_then(|mut c| {
            c.take_section();
            c.session_generation()
        });
        let window = generation.and_then(|generation| {
            with_host(generation, |host| {
                if let Some(section) = section.as_deref().and_then(Section::parse) {
                    host.model.section = Some(section);
                    host.model.list = None;
                    host.render();
                }
                (host.window.clone(), generation)
            })
        });
        if let Some((window, generation)) = window {
            reveal(&window, generation);
        } else {
            let action = state
                .settings_window
                .lock()
                .map(|mut c| {
                    c.reset_if_missing_open_window(section, state.exiting.load(Ordering::SeqCst))
                })
                .unwrap_or(SettingsOpenAction::Ignore);
            if let SettingsOpenAction::Create { generation } = action {
                spawn(&handle, generation);
            }
        }
    });
}

fn install_events(window: &Window, generation: u64) {
    let app = window.app_handle().clone();
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            let state = app.state::<AppState>();
            let action = state
                .settings_window
                .lock()
                .map(|mut c| {
                    c.on_native_close_requested(generation, state.exiting.load(Ordering::SeqCst))
                })
                .unwrap_or(SettingsNativeCloseAction::AllowClose);
            if action == SettingsNativeCloseAction::DelegateToFrontend {
                api.prevent_close();
                let effect = with_host(generation, |host| {
                    let effect = host.model.request_close();
                    if !matches!(effect, Some(Effect::Close(_))) {
                        host.render();
                    }
                    effect
                })
                .flatten();
                if let Some(effect) = effect {
                    apply_effect(&app, generation, effect);
                }
            }
        }
        WindowEvent::Focused(focused) => {
            with_host(generation, |host| {
                if host.model.window_focus_changed(*focused) {
                    host.render();
                }
            });
        }
        WindowEvent::Destroyed => {
            drop_host(generation);
            handle_settings_window_destroyed(&app, generation);
        }
        _ => {}
    });
}

fn drop_host(generation: u64) {
    let host = HOST.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|host| host.generation == generation)
        {
            slot.take()
        } else {
            None
        }
    });
    // Win32 accessibility and GTK objects may send callbacks as they are
    // released. Drop the painter and platform resources outside the TLS borrow.
    drop(host);
}

fn close(app: &AppHandle, generation: u64, session: Option<u64>) {
    let state = app.state::<AppState>();
    if let Some(session) = session {
        if let Err(error) = service::cancel_settings_session(session, app, &state) {
            with_host(generation, |host| {
                host.model.message = error;
                host.render();
            });
            return;
        }
    }
    let action = state
        .settings_window
        .lock()
        .map(|mut c| c.request_close())
        .unwrap_or(SettingsCloseAction::None);
    if action == (SettingsCloseAction::HideAndDestroy { generation }) {
        if let Some(window) = with_host(generation, |host| host.window.clone()) {
            let _ = window.hide();
            if window.destroy().is_err() && app.get_window(SETTINGS_WINDOW_LABEL).is_none() {
                drop_host(generation);
                handle_settings_window_destroyed(app, generation);
            }
        }
    }
}

fn input(app: &AppHandle, generation: u64, event: WindowInputEvent) -> Input {
    let outcome = with_host(generation, |host| {
        let coordinate_scale = host.scale;
        let output = host.model.input(event, &host.frame, coordinate_scale);
        if output.redraw && !matches!(output.effect, Some(Effect::Close(_))) {
            host.render();
        }
        output
    })
    .unwrap_or_default();
    let Input { effect, .. } = outcome;
    if let Some(effect) = effect {
        apply_effect(app, generation, effect);
    }
    schedule_opacity_tooltip(app, generation);
    Input {
        effect: None,
        ..outcome
    }
}

fn action(
    app: &AppHandle,
    generation: u64,
    action: Action,
    control: ControlId,
    value: Option<f64>,
) {
    let ControlId::Settings(target) = control else {
        return;
    };
    let effect = with_host(generation, |host| {
        let effect = host.model.apply_action(target, action, value, &host.frame);
        if !matches!(effect, Some(Effect::Close(_))) {
            host.render();
        }
        effect
    })
    .flatten();
    if let Some(effect) = effect {
        apply_effect(app, generation, effect);
    }
    schedule_opacity_tooltip(app, generation);
}

fn apply_effect(app: &AppHandle, generation: u64, effect: Effect) {
    match effect {
        Effect::Close(session) => close(app, generation, session),
        Effect::Language(session, revision, language) => {
            let _ = service::preview_language(
                session,
                revision,
                language,
                app,
                &app.state::<AppState>(),
            );
            if let Some(window) = with_host(generation, |host| host.window.clone()) {
                let title = match language {
                    crate::settings::Language::Ko => "QuotaPacer 설정",
                    crate::settings::Language::En => "QuotaPacer Settings",
                };
                let _ = window.set_title(title);
            }
        }
        Effect::Opacity(session, revision, value) => {
            let schedule = with_host(generation, |host| {
                host.pending_opacity = Some((session, revision, value));
                !std::mem::replace(&mut host.opacity_job, true)
            })
            .unwrap_or(false);
            if schedule {
                later(app, Duration::from_millis(16), move |app, _| {
                    let pending = with_host(generation, |host| {
                        host.opacity_job = false;
                        host.pending_opacity.take()
                    })
                    .flatten();
                    if let Some((session, rev, value)) = pending {
                        let _ = service::preview_overlay_opacity(
                            session,
                            rev,
                            value,
                            app,
                            &app.state::<AppState>(),
                        );
                    }
                });
            }
        }
        Effect::Choose(provider, title) => {
            if let Some(window) = with_host(generation, |host| host.window.clone()) {
                let handle = app.clone();
                platform::pick(&window, title, move |path| {
                    spawn_effect(
                        &handle,
                        generation,
                        move |app| {
                            path?
                                .map(|path| {
                                    service::inspect_provider_cli(
                                        provider,
                                        Some(path.to_string_lossy().into_owned()),
                                        &app.state::<AppState>(),
                                    )
                                    .map(|cli| (path, cli))
                                })
                                .transpose()
                        },
                        move |host, result| {
                            host.model.finish_inspection(provider, result.transpose())
                        },
                    );
                });
            }
        }
        Effect::Notifications(provider) => spawn_effect(
            app,
            generation,
            |app| service::notification_permission(app, true),
            move |host, result| host.model.finish_permission(provider, result),
        ),
        Effect::StatusLine(path, kind) => spawn_effect(
            app,
            generation,
            move |app| {
                let state = app.state::<AppState>();
                match kind {
                    StatusLineAction::Disconnect => {
                        service::disconnect_claude_statusline(path, &state)
                    }
                    StatusLineAction::Connect | StatusLineAction::Reconnect => {
                        service::connect_claude_statusline(path, &state)
                    }
                }
            },
            move |host, result| {
                host.model.profile_running = None;
                host.model.profile_feedback =
                    match result {
                        Ok(profiles) => {
                            // Prevent an in-flight pre-write snapshot from replacing the results.
                            host.profiles_revision += 1;
                            host.model.profiles = profiles;
                            if kind == StatusLineAction::Disconnect {
                                host.model.text(
                                "statusLine 연결을 해제하고 원래 설정을 복원했습니다.",
                                "Disconnected statusLine and restored the previous setting.",
                            ).into()
                            } else {
                                host.model
                                    .text("statusLine을 연결했습니다.", "Connected statusLine.")
                                    .into()
                            }
                        }
                        Err(error) => error,
                    };
                None
            },
        ),
        Effect::ClearHistory => spawn_effect(
            app,
            generation,
            |app| service::clear_pace_history(&app.state::<AppState>()),
            |host, result| {
                host.model.clearing_history = false;
                host.model.message = match result {
                    Ok(()) => host
                        .model
                        .text(
                            "최근 페이스 이력과 알림 상태를 삭제했습니다.",
                            "Recent pace history and notification state were deleted.",
                        )
                        .into(),
                    Err(error) => error,
                };
                None
            },
        ),
        Effect::Save {
            session,
            settings,
            launch,
            close,
        } => {
            with_host(generation, |host| {
                host.pending_opacity = None;
                host.discovery_revision += 1;
            });
            spawn_effect(
                app,
                generation,
                move |app| {
                    service::save_editable_settings(
                        session,
                        settings,
                        launch,
                        app,
                        &app.state::<AppState>(),
                        &app.state::<OverlayMenus>(),
                    )
                },
                move |host, result| host.model.save_finished(result, close),
            );
        }
    }
}

fn spawn_effect<T: Send + 'static>(
    app: &AppHandle,
    generation: u64,
    work: impl FnOnce(&AppHandle) -> Result<T, String> + Send + 'static,
    finish: impl FnOnce(&mut Host, Result<T, String>) -> Option<Effect> + Send + 'static,
) {
    let handle = app.clone();
    let worker = app.clone();
    task::spawn(
        "settings-operation",
        move || work(&worker),
        move |result| {
            let result = result.unwrap_or_else(|error| Err(error.to_string()));
            let target = handle.clone();
            let _ = handle.run_on_main_thread(move || {
                let effect = with_host(generation, |host| {
                    let effect = finish(host, result);
                    if !matches!(effect, Some(Effect::Close(_))) {
                        host.render();
                    }
                    effect
                })
                .flatten();
                if let Some(effect) = effect {
                    apply_effect(&target, generation, effect);
                }
            });
        },
    );
}

pub(super) fn statusline_changed(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let generation = HOST.with(|cell| {
            cell.try_borrow()
                .ok()
                .and_then(|host| host.as_ref().map(|host| host.generation))
        });
        if let Some(generation) = generation {
            refresh_profiles(&handle, generation);
        }
    });
}

fn refresh_profiles(app: &AppHandle, generation: u64) {
    if let Some(revision) = with_host(generation, |host| {
        host.profiles_revision += 1;
        host.profiles_revision
    }) {
        spawn_effect(
            app,
            generation,
            |app| {
                Ok(service::get_claude_statusline_state(
                    &app.state::<AppState>(),
                ))
            },
            move |host, result| {
                if host.profiles_revision == revision {
                    match result {
                        Ok(profiles) => host.model.profiles = profiles,
                        Err(error) => host.model.profile_feedback = error,
                    }
                }
                None
            },
        );
    }
}

fn later(
    app: &AppHandle,
    delay: Duration,
    callback: impl FnOnce(&AppHandle, bool) + Send + 'static,
) {
    let handle = app.clone();
    task::spawn(
        "settings-timer",
        move || std::thread::sleep(delay),
        move |result| {
            let target = handle.clone();
            let _ = handle.run_on_main_thread(move || callback(&target, result.is_ok()));
        },
    );
}

fn schedule_opacity_tooltip(app: &AppHandle, generation: u64) {
    let delay = with_host(generation, |host| {
        let deadline = host.model.opacity_tooltip_until?;
        if host.tooltip_job {
            return None;
        }
        host.tooltip_job = true;
        Some(deadline.saturating_duration_since(Instant::now()))
    })
    .flatten();
    if let Some(delay) = delay {
        later(app, delay, move |app, waited| {
            with_host(generation, |host| {
                host.tooltip_job = false;
                if !waited
                    || host
                        .model
                        .opacity_tooltip_until
                        .is_some_and(|deadline| deadline <= Instant::now())
                {
                    host.model.opacity_tooltip_until = None;
                    host.render();
                }
            });
            schedule_opacity_tooltip(app, generation);
        });
    }
}
