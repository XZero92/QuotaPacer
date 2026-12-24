#[cfg(windows)]
use super::HEIGHT;
#[cfg(not(target_os = "macos"))]
use super::WIDTH;
use super::{action, input, with_host};
use crate::native_overlay::a11y::A11yTreeSnapshot;
use crate::native_overlay::layout::CursorKind;
#[cfg(not(target_os = "macos"))]
use crate::native_overlay::layout::WindowInputEvent;
use std::{path::PathBuf, sync::Arc};
#[cfg(not(target_os = "macos"))]
use tauri::LogicalSize;
use tauri::{Manager, PhysicalPosition, Window};
use tiny_skia::Pixmap;

fn numeric_value(data: Option<accesskit::ActionData>) -> Option<f64> {
    match data {
        Some(accesskit::ActionData::NumericValue(value)) => Some(value),
        _ => None,
    }
}

/// Resizes and moves the hidden window. `position` is physical and the size is logical.
#[cfg(not(target_os = "macos"))]
pub fn place_window(
    window: &Window,
    position: PhysicalPosition<i32>,
    (width, height): (f64, f64),
    _scale: f64,
) {
    let _ = window.set_size(LogicalSize::new(width, height));
    let _ = window.set_position(position);
}

#[cfg(windows)]
mod imp {
    use super::*;
    use crate::native_overlay::a11y::WindowA11y;
    use crate::native_overlay::win_layered::{
        configure_layered_styles, extract_hwnd, install_input_subclass, request_drag, set_cloaked,
        set_window_pos_rect, LayeredPresenter,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};

    pub use super::place_window as place;

    pub fn pick(
        window: &Window,
        title: String,
        done: impl FnOnce(Result<Option<PathBuf>, String>) + Send + 'static,
    ) {
        let hwnd = match extract_hwnd(window) {
            Ok(hwnd) => hwnd,
            Err(error) => {
                done(Err(error));
                return;
            }
        };
        crate::native_settings::task::spawn(
            "settings-file-picker",
            move || crate::native_overlay::win_layered::pick_file_dialog(hwnd, &title),
            move |result| done(result.map_err(|error| error.to_string())),
        );
    }

    pub struct Platform {
        hwnd: isize,
        presenter: LayeredPresenter,
        tree: WindowA11y,
    }

    impl Platform {
        pub fn attach(
            window: &Window,
            generation: u64,
            title: &str,
            height: f32,
        ) -> Result<Self, String> {
            let hwnd = extract_hwnd(window)?;
            let scale = window.scale_factor().unwrap_or(1.0);
            configure_layered_styles(hwnd, false, false);
            let app = window.app_handle().clone();
            let tree = WindowA11y::attach_with_data(
                hwnd,
                title,
                f64::from(WIDTH) * scale,
                f64::from(height) * scale,
                Arc::new(move |request, control, data| {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        action(&handle, generation, request, control, numeric_value(data))
                    });
                }),
            );
            let app = window.app_handle().clone();
            let win = window.clone();
            install_input_subclass(
                hwnd,
                0x5150_0003,
                Box::new(move |event| {
                    if let WindowInputEvent::DpiChanged { dpi, x, y } = event {
                        let scale = f32::from(dpi) / 96.0;
                        let height = win
                            .monitor_from_point(x.into(), y.into())
                            .ok()
                            .flatten()
                            .map(|monitor| {
                                HEIGHT
                                    .min(monitor.work_area().size.height as f32 / scale)
                                    .max(300.0)
                            })
                            .unwrap_or(HEIGHT);
                        set_window_pos_rect(
                            hwnd,
                            x,
                            y,
                            (WIDTH * scale).round() as i32,
                            (height * scale).round() as i32,
                        );
                        with_host(generation, |host| {
                            host.scale = scale;
                            host.height = height;
                            host.render();
                        });
                        return CursorKind::Arrow;
                    }
                    let result = input(&app, generation, event);
                    unsafe {
                        if result.capture {
                            SetCapture(hwnd);
                        } else if matches!(event, WindowInputEvent::LeftUp { .. }) {
                            ReleaseCapture();
                        }
                        if result.drag_title {
                            request_drag();
                        }
                    }
                    result.cursor.unwrap_or(CursorKind::Arrow)
                }),
            )?;
            Ok(Self {
                hwnd,
                presenter: LayeredPresenter::new(hwnd),
                tree,
            })
        }

        pub fn scale(&self, window: &Window) -> f32 {
            window.scale_factor().unwrap_or(1.0) as f32
        }

        pub fn present(&mut self, pixmap: &Pixmap, _scale: f32) -> Result<(), String> {
            self.presenter.present(pixmap, 255).map_err(str::to_owned)
        }

        pub fn update_tree(&mut self, snapshot: A11yTreeSnapshot, _scale: f32) {
            self.tree.update(snapshot);
        }

        /// Keeps the window out of DWM composition until `after_show`.
        pub fn before_show(&self) {
            set_cloaked(self.hwnd, true);
        }

        /// tao's `show()` drops `WS_EX_LAYERED`; restore it and the last frame, then uncloak.
        pub fn after_show(&self) {
            configure_layered_styles(self.hwnd, false, false);
            let _ = self.presenter.present_cached_with_alpha(255);
            set_cloaked(self.hwnd, false);
        }

        pub fn focus(&self) {}
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use crate::native_overlay::gtk_presenter::{
        connect_drawing_area_events, CairoPresenter, InputDispatchOutcome,
    };
    use crate::native_overlay::linux_a11y::LinuxWindowA11y;
    use gtk::prelude::*;

    pub use super::place_window as place;

    pub fn pick(
        window: &Window,
        title: String,
        done: impl FnOnce(Result<Option<PathBuf>, String>) + Send + 'static,
    ) {
        match window.gtk_window() {
            Ok(parent) => crate::native_overlay::gtk_presenter::choose_cli_file_async(
                &parent,
                &title,
                move |path| done(Ok(path)),
            ),
            Err(error) => done(Err(error.to_string())),
        }
    }

    pub struct Platform {
        presenter: CairoPresenter,
        tree: Option<LinuxWindowA11y>,
    }

    impl Platform {
        pub fn attach(
            window: &Window,
            generation: u64,
            title: &str,
            height: f32,
        ) -> Result<Self, String> {
            let gtk_window = window.gtk_window().map_err(|error| error.to_string())?;
            let vbox = window.default_vbox().map_err(|error| error.to_string())?;
            let presenter = CairoPresenter::new();
            let drawing = presenter.widget();
            drawing.set_size_request(WIDTH as i32, height.round() as i32);
            vbox.pack_start(drawing, true, true, 0);
            drawing.show();

            let app = window.app_handle().clone();
            let tree = LinuxWindowA11y::attach_with_data(
                drawing,
                title,
                Arc::new(move |request, control, data| {
                    let handle = app.clone();
                    let _ = app.run_on_main_thread(move || {
                        action(&handle, generation, request, control, numeric_value(data))
                    });
                }),
            );
            let app = window.app_handle().clone();
            connect_drawing_area_events(
                drawing,
                gtk_window.upcast(),
                move |event: WindowInputEvent| {
                    let result = input(&app, generation, event);
                    InputDispatchOutcome {
                        cursor: result.cursor.unwrap_or(CursorKind::Arrow),
                        begin_drag: result.drag_title,
                    }
                },
                move |scale| {
                    with_host(generation, |host| {
                        host.scale = scale as f32;
                        host.render();
                    });
                },
            );
            Ok(Self { presenter, tree })
        }

        pub fn scale(&self, _window: &Window) -> f32 {
            self.presenter.widget().scale_factor().max(1) as f32
        }

        pub fn present(&mut self, pixmap: &Pixmap, scale: f32) -> Result<(), String> {
            self.presenter.present(pixmap, f64::from(scale), 255)
        }

        pub fn update_tree(&mut self, snapshot: A11yTreeSnapshot, scale: f32) {
            if let Some(tree) = &mut self.tree {
                tree.update(snapshot, f64::from(scale));
            }
        }

        pub fn before_show(&self) {}

        pub fn after_show(&self) {}

        pub fn focus(&self) {
            self.presenter.widget().grab_focus();
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::*;
    use crate::native_overlay::mac_surface::{set_window_rect, InputOutcome, SurfaceView};
    use crate::native_overlay::ns_window;
    use objc2::rc::Retained;
    use tauri_plugin_dialog::DialogExt;

    /// Resizes and moves the hidden window. tao would apply both only after the window is shown.
    pub fn place(window: &Window, position: PhysicalPosition<i32>, size: (f64, f64), scale: f64) {
        if let Ok((native_window, mtm)) = ns_window(window) {
            set_window_rect(&native_window, (position.x, position.y), size, scale, mtm);
        }
    }

    pub fn pick(
        window: &Window,
        title: String,
        done: impl FnOnce(Result<Option<PathBuf>, String>) + Send + 'static,
    ) {
        window
            .dialog()
            .file()
            .set_title(title)
            .set_parent(window)
            .pick_file(move |path| {
                done(
                    path.map(|path| path.into_path())
                        .transpose()
                        .map_err(|error| error.to_string()),
                )
            });
    }

    pub struct Platform {
        view: Retained<SurfaceView>,
    }

    impl Platform {
        pub fn attach(
            window: &Window,
            generation: u64,
            title: &str,
            _height: f32,
        ) -> Result<Self, String> {
            let (native_window, mtm) = ns_window(window)?;
            let content = native_window
                .contentView()
                .ok_or("the settings window has no content view")?;
            let view = SurfaceView::install(&content, mtm);

            let app = window.app_handle().clone();
            view.attach_a11y(
                title,
                Arc::new(move |request, control, data| {
                    action(&app, generation, request, control, numeric_value(data));
                }),
            );
            let app = window.app_handle().clone();
            view.set_handlers(
                move |event| {
                    let result = input(&app, generation, event);
                    InputOutcome {
                        cursor: result.cursor.unwrap_or(CursorKind::Arrow),
                        begin_drag: result.drag_title,
                    }
                },
                move |scale| {
                    with_host(generation, |host| {
                        host.scale = scale as f32;
                        host.render();
                    });
                },
                |_| {},
            );
            Ok(Self { view })
        }

        pub fn scale(&self, window: &Window) -> f32 {
            window.scale_factor().unwrap_or(1.0) as f32
        }

        pub fn present(&mut self, pixmap: &Pixmap, _scale: f32) -> Result<(), String> {
            self.view.present(pixmap)
        }

        pub fn update_tree(&mut self, snapshot: A11yTreeSnapshot, _scale: f32) {
            self.view.update_a11y(snapshot);
        }

        pub fn before_show(&self) {}

        pub fn after_show(&self) {}

        pub fn focus(&self) {
            self.view.take_key_events();
        }
    }

    impl Drop for Platform {
        fn drop(&mut self) {
            self.view.detach();
        }
    }
}

pub use imp::{pick, place, Platform};
