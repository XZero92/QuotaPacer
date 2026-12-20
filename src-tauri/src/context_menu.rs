//! Shows the overlay context menu one at a time.
//!
//! Windows tracks a context menu in a modal loop that keeps dispatching input to the overlay,
//! and muda keeps the menu mutably borrowed for that whole loop. Opening the menu again from
//! that input panicked inside the window procedure, which aborts the process. A request that
//! arrives while the menu is open therefore closes it instead, and a right click opens it again
//! at the cursor once the first menu has returned, as elsewhere in Windows.

use std::cell::Cell;
use tauri::menu::Menu;
use tauri::{LogicalPosition, Runtime, Window};

thread_local! {
    static MENU_OPEN: Cell<bool> = const { Cell::new(false) };
    static MENU_PAINTED: Cell<bool> = const { Cell::new(false) };
    static REOPEN_AT_CURSOR: Cell<bool> = const { Cell::new(false) };
}

/// Whether this thread is showing a menu that Windows has not painted yet.
///
/// Windows paints a popup menu only after the thread has handled its posted and input
/// messages, so a window repaint handled first, such as the overlay losing the hover to the
/// menu or an animation frame, keeps the menu an empty box for as long as the repaint takes.
/// The overlay holds its repaints back while this is true.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_opening() -> bool {
    MENU_OPEN.get() && !MENU_PAINTED.get()
}

/// Records that the open menu has been painted, which its owner learns from `WM_ENTERIDLE`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn mark_painted() {
    MENU_PAINTED.set(true);
}

/// What a request does when it arrives while the menu is already open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WhileOpen {
    /// Close the menu, like pressing the button that opened it again.
    Close,
    /// Close the menu and open it again at the cursor, like a right click elsewhere.
    ReopenAtCursor,
}

/// Shows `menu` at `position` relative to `window`, or at the cursor for `None`.
pub(crate) fn popup<R: Runtime>(
    window: &Window<R>,
    menu: &Menu<R>,
    position: Option<LogicalPosition<f64>>,
    while_open: WhileOpen,
) -> tauri::Result<()> {
    track(
        position,
        while_open,
        |position| {
            #[cfg(windows)]
            match_dark_background(window, menu);
            match position {
                Some(position) => window.popup_menu_at(menu, position),
                None => window.popup_menu(menu),
            }
        },
        close_open_menu,
    )
}

fn track<P, E>(
    position: Option<P>,
    while_open: WhileOpen,
    mut show: impl FnMut(Option<P>) -> Result<(), E>,
    close: impl FnOnce(),
) -> Result<(), E> {
    if MENU_OPEN.get() {
        if while_open == WhileOpen::ReopenAtCursor {
            REOPEN_AT_CURSOR.set(true);
        }
        close();
        return Ok(());
    }
    let _open = OpenMenu::enter();
    let mut result = show(position);
    while result.is_ok() && REOPEN_AT_CURSOR.replace(false) {
        MENU_PAINTED.set(false);
        result = show(None);
    }
    result
}

/// Marks the menu open on this thread until dropped, also when `show` unwinds.
struct OpenMenu;

impl OpenMenu {
    fn enter() -> Self {
        MENU_OPEN.set(true);
        MENU_PAINTED.set(false);
        REOPEN_AT_CURSOR.set(false);
        Self
    }
}

impl Drop for OpenMenu {
    fn drop(&mut self) {
        MENU_OPEN.set(false);
        REOPEN_AT_CURSOR.set(false);
    }
}

#[cfg(windows)]
fn close_open_menu() {
    // Ends the menu this thread is tracking; TrackPopupMenu then returns without a selection.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::EndMenu();
    }
}

#[cfg(not(windows))]
fn close_open_menu() {
    // GTK shows the menu without a modal loop, so no request arrives while it is tracked;
    // a macOS menu cannot be ended from here, so the request is dropped.
}

/// Gives the menu the dark menu background as its brush when the window is dark.
///
/// A dark popup menu is first composed with the default light menu brush and only then painted
/// dark, which showed a light rectangle for about 50ms whenever the overlay was the foreground
/// window. The light theme keeps the default brush.
#[cfg(windows)]
fn match_dark_background<R: Runtime>(window: &Window<R>, menu: &Menu<R>) {
    use std::sync::OnceLock;
    use tauri::menu::ContextMenu;
    use tauri::Theme;
    use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetMenuInfo, MENUINFO, MIM_APPLYTOSUBMENUS, MIM_BACKGROUND,
    };

    /// Background of a Windows 11 dark popup menu, #2C2C2C, as COLORREF 0x00BBGGRR.
    const DARK_MENU_BACKGROUND: u32 = 0x002C_2C2C;
    static DARK_MENU_BRUSH: OnceLock<isize> = OnceLock::new();

    let Ok(hmenu) = menu.hpopupmenu() else {
        return;
    };
    let brush = if matches!(window.theme(), Ok(Theme::Dark)) {
        *DARK_MENU_BRUSH.get_or_init(|| unsafe { CreateSolidBrush(DARK_MENU_BACKGROUND) })
    } else {
        0
    };
    let info = MENUINFO {
        cbSize: std::mem::size_of::<MENUINFO>() as u32,
        fMask: MIM_BACKGROUND | MIM_APPLYTOSUBMENUS,
        dwStyle: 0,
        cyMax: 0,
        hbrBack: brush,
        dwContextHelpID: 0,
        dwMenuData: 0,
    };
    unsafe {
        SetMenuInfo(hmenu, &info);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Runs `track` for a menu whose open period runs `nested` once, from the first show.
    fn open_with_nested_request(
        position: Option<i32>,
        nested: Option<(Option<i32>, WhileOpen)>,
    ) -> (Vec<Option<i32>>, usize) {
        let shown = RefCell::new(Vec::new());
        let closed = Cell::new(0);
        let nested = Cell::new(nested);
        track(
            position,
            WhileOpen::Close,
            |at| {
                shown.borrow_mut().push(at);
                if let Some((nested_at, while_open)) = nested.take() {
                    track(
                        nested_at,
                        while_open,
                        |_| -> Result<(), ()> { panic!("a second menu opened while one was open") },
                        || closed.set(closed.get() + 1),
                    )?;
                }
                Ok::<(), ()>(())
            },
            || panic!("nothing to close"),
        )
        .unwrap();
        (shown.into_inner(), closed.get())
    }

    #[test]
    fn a_menu_opens_once_without_requests_while_open() {
        assert_eq!(open_with_nested_request(Some(4), None), (vec![Some(4)], 0));
    }

    #[test]
    fn a_right_click_while_open_closes_the_menu_and_reopens_it_at_the_cursor() {
        assert_eq!(
            open_with_nested_request(Some(4), Some((None, WhileOpen::ReopenAtCursor))),
            (vec![Some(4), None], 1)
        );
    }

    #[test]
    fn the_menu_button_while_open_only_closes_the_menu() {
        assert_eq!(
            open_with_nested_request(None, Some((Some(9), WhileOpen::Close))),
            (vec![None], 1)
        );
    }

    #[test]
    fn a_menu_that_fails_or_panics_leaves_the_menu_closed() {
        assert_eq!(
            track(None::<i32>, WhileOpen::Close, |_| Err("failed"), || {}),
            Err("failed")
        );
        let panicked = std::panic::catch_unwind(|| {
            track(
                None::<i32>,
                WhileOpen::Close,
                |_| -> Result<(), ()> { panic!("menu failed") },
                || {},
            )
        });
        assert!(panicked.is_err());
        assert_eq!(open_with_nested_request(None, None), (vec![None], 0));
    }

    #[test]
    fn each_shown_menu_is_opening_until_it_is_painted() {
        let mut opening = Vec::new();
        track(
            Some(4),
            WhileOpen::Close,
            |at| {
                opening.push(is_opening());
                mark_painted();
                opening.push(is_opening());
                if at.is_some() {
                    // A right click on the painted menu shows it again at the cursor.
                    track(
                        None::<i32>,
                        WhileOpen::ReopenAtCursor,
                        |_| -> Result<(), ()> { panic!("a second menu opened while one was open") },
                        || {},
                    )?;
                }
                Ok::<(), ()>(())
            },
            || panic!("nothing to close"),
        )
        .unwrap();
        assert_eq!(opening, [true, false, true, false]);
        assert!(!is_opening());
    }

    #[test]
    fn a_menu_that_closes_unpainted_is_no_longer_opening() {
        track(None::<i32>, WhileOpen::Close, |_| Ok::<(), ()>(()), || {}).unwrap();
        assert!(!is_opening());
    }
}
