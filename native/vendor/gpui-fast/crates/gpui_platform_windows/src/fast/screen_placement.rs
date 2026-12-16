//! Read a window's placement in screen coordinates.
//!
//! `GetWindowPlacement` gives `rcNormalPosition` in workspace coordinates,
//! whose origin is the monitor's work area, unless the window is a
//! `WS_EX_TOOLWINDOW`. Windows are created at screen coordinates. With a bar
//! docked at the top or the left of the monitor the two differ by the bar's
//! thickness, so a window reopened at the bounds it saved moved up or left by
//! that much each time, until its title bar was off the screen.
//!
//! Chromium converts it the same way (`HWNDMessageHandler::GetWindowPlacement`).

use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowPlacement, WINDOWPLACEMENT, WS_EX_TOOLWINDOW},
};

/// `GetWindowPlacement`, with `rcNormalPosition` in screen coordinates.
///
/// # Safety
///
/// As `GetWindowPlacement`'s.
pub(crate) unsafe fn screen_placement(
    hwnd: HWND,
    placement: &mut WINDOWPLACEMENT,
) -> windows::core::Result<()> {
    unsafe { GetWindowPlacement(hwnd, placement) }?;
    if crate::get_window_long(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
        return Ok(());
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        placement.rcNormalPosition =
            workspace_to_screen(placement.rcNormalPosition, info.rcMonitor, info.rcWork);
    }
    Ok(())
}

fn workspace_to_screen(rect: RECT, monitor: RECT, work: RECT) -> RECT {
    let (x, y) = (work.left - monitor.left, work.top - monitor.top);
    RECT {
        left: rect.left + x,
        top: rect.top + y,
        right: rect.right + x,
        bottom: rect.bottom + y,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    /// The displays of rscode#877: a 38 px bar at the top of the primary one.
    #[test]
    fn a_bar_at_the_top_or_left_moves_the_placement_by_its_thickness() {
        let monitor = rect(0, 0, 1920, 1080);
        let saved = rect(368, 117, 1392, 885);
        assert_eq!(
            workspace_to_screen(saved, monitor, rect(0, 38, 1760, 1080)),
            rect(368, 155, 1392, 923)
        );
        assert_eq!(
            workspace_to_screen(saved, monitor, rect(60, 0, 1920, 1080)),
            rect(428, 117, 1452, 885)
        );
    }

    #[test]
    fn a_bar_at_the_bottom_or_right_leaves_the_placement() {
        let saved = rect(2100, -400, 3124, 200);
        assert_eq!(
            workspace_to_screen(
                saved,
                rect(1920, -511, 3200, 289),
                rect(1920, -511, 3140, 241)
            ),
            saved
        );
    }
}

#[cfg(all(test, feature = "d3d11"))]
mod native_tests {
    use std::{cell::RefCell, rc::Rc, time::Duration};

    use gpui::{
        AppContext, Application, Bounds, Empty, Pixels, PlatformDisplay, QuitMode, WindowBounds,
        WindowOptions, point, px, size,
    };
    use windows::{
        Win32::{
            Foundation::HWND,
            UI::{
                Shell::{ABE_TOP, ABM_NEW, ABM_REMOVE, ABM_SETPOS, APPBARDATA, SHAppBarMessage},
                WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_EX_NOACTIVATE,
                    WS_EX_TOOLWINDOW, WS_POPUP,
                },
            },
        },
        core::w,
    };

    use crate::{WindowsDisplay, WindowsPlatform};

    const THICKNESS: i32 = 38;

    /// A bar that takes the top of a display from its work area until dropped.
    struct TopBar(HWND);

    impl TopBar {
        fn new(display: &WindowsDisplay) -> Self {
            let monitor = display.physical_bounds();
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
                    w!("STATIC"),
                    w!(""),
                    WS_POPUP,
                    monitor.left().0,
                    monitor.top().0,
                    monitor.size.width.0,
                    THICKNESS,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .unwrap();
            let bar = Self(hwnd);
            let mut data = bar.data();
            assert_ne!(unsafe { SHAppBarMessage(ABM_NEW, &mut data) }, 0);
            data.uEdge = ABE_TOP;
            data.rc = super::RECT {
                left: monitor.left().0,
                top: monitor.top().0,
                right: monitor.right().0,
                bottom: monitor.top().0 + THICKNESS,
            };
            assert_ne!(unsafe { SHAppBarMessage(ABM_SETPOS, &mut data) }, 0);
            bar
        }

        fn data(&self) -> APPBARDATA {
            APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.0,
                ..Default::default()
            }
        }
    }

    impl Drop for TopBar {
        fn drop(&mut self) {
            unsafe {
                SHAppBarMessage(ABM_REMOVE, &mut self.data());
                let _ = DestroyWindow(self.0);
            }
        }
    }

    /// Reopens a window at the bounds it reports, as an app that restores its
    /// windows does, with a bar docked at the top of every display.
    #[test]
    #[ignore = "interactive desktop; docks a bar at the top of every display for a few seconds"]
    fn reopening_a_window_at_its_bounds_keeps_it_in_place() {
        let checked = Rc::new(RefCell::new(Vec::new()));
        let seen = checked.clone();
        Application::with_platform(Rc::new(WindowsPlatform::new(false).unwrap())).run(move |cx| {
            cx.set_quit_mode(QuitMode::Explicit);
            cx.spawn(async move |cx| {
                let ids = cx.update(|cx| {
                    cx.displays()
                        .iter()
                        .map(|display| display.id())
                        .collect::<Vec<_>>()
                });
                let bars = ids
                    .iter()
                    .map(|id| TopBar::new(&WindowsDisplay::new(*id).unwrap()))
                    .collect::<Vec<_>>();
                let executor = cx.background_executor().clone();
                let wait = |ms| executor.timer(Duration::from_millis(ms));
                wait(1000).await;
                for id in ids {
                    let display = WindowsDisplay::new(id).unwrap();
                    let inset = display.visible_bounds().top() - display.bounds().top();
                    let requested = Bounds::new(
                        display.bounds().origin + point(px(200.), px(150.)),
                        size(px(640.), px(400.)),
                    );
                    let kinds: [fn(Bounds<Pixels>) -> WindowBounds; 2] =
                        [WindowBounds::Windowed, WindowBounds::Maximized];
                    for kind in kinds {
                        let mut bounds = requested;
                        for _ in 0..3 {
                            let options = WindowOptions {
                                window_bounds: Some(kind(bounds)),
                                display_id: Some(id),
                                focus: false,
                                ..Default::default()
                            };
                            let window = cx
                                .update(|cx| cx.open_window(options, |_, cx| cx.new(|_| Empty)))
                                .await
                                .unwrap();
                            wait(250).await;
                            bounds = window
                                .update(cx, |_, window, _| {
                                    let bounds = window.window_bounds().get_bounds();
                                    window.remove_window();
                                    bounds
                                })
                                .unwrap();
                        }
                        seen.borrow_mut().push((inset, requested, bounds));
                    }
                }
                drop(bars);
                cx.update(|cx| cx.quit());
            })
            .detach();
        });
        let checked = checked.borrow();
        assert!(!checked.is_empty(), "no display was checked");
        for (inset, requested, reopened) in checked.iter() {
            assert!(*inset > px(0.), "the bar took nothing from the work area");
            let moved = reopened.origin - requested.origin;
            assert!(
                moved.x.abs() <= px(1.) && moved.y.abs() <= px(1.),
                "after 3 launches the window moved by {moved:?} with a {inset:?} bar: {checked:#?}"
            );
        }
    }
}
