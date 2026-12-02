//! Construction of an owned system web view for a GPUI window.

use std::{cell::OnceCell, rc::Rc};

pub struct Child<T>(Rc<OnceCell<Option<T>>>);

impl<T> Child<T> {
    pub fn get(&self) -> Option<&T> {
        self.0.get().and_then(Option::as_ref)
    }

    pub fn pending(&self) -> bool {
        self.0.get().is_none()
    }

    pub fn ready(value: Option<T>) -> Self {
        Self(Rc::new(OnceCell::from(value)))
    }
}

// Creating a controller dispatches events. The owner can discard this specific request
// before construction starts, during construction, or while the native child is attached.
#[cfg(any(windows, test))]
fn complete<T>(
    request: std::rc::Weak<OnceCell<Option<T>>>,
    create: impl FnOnce() -> Option<T>,
    attach: impl FnOnce(&T) -> bool,
) {
    if request.strong_count() == 0 {
        return;
    }
    let child = create();
    if request.strong_count() == 0 {
        return;
    }
    let child = child.filter(attach);
    if let Some(result) = request.upgrade() {
        let _ = result.set(child);
    }
}

#[cfg(not(windows))]
pub type Parent = gpui::Window;

#[cfg(not(windows))]
pub fn build<T>(
    window: &gpui::Window,
    _cx: &gpui::App,
    create: impl FnOnce(&Parent) -> Option<T>,
) -> Child<T> {
    Child::ready(create(window))
}

#[cfg(windows)]
pub use win32::{Parent, attach, build};

#[cfg(windows)]
mod win32 {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle};
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WINDOW_EX_STYLE, WS_POPUP},
    };
    use windows::core::w;
    use wry::WebViewExtWindows as _;

    // A user can close or replace the real window while WebView2 creates its controller.
    // Keep an invisible native parent alive through every nested pump, then attach the
    // finished child to the original GPUI window only if both it and its request survive.
    pub struct Parent(HWND);

    impl Parent {
        fn new() -> Option<Self> {
            // SAFETY: STATIC is a system class. This hidden window belongs to the calling UI thread.
            unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    None,
                    WS_POPUP,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .ok()
            .map(Self)
        }
    }

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, raw_window_handle::HandleError> {
            let hwnd = std::num::NonZeroIsize::new(self.0.0 as isize)
                .ok_or(raw_window_handle::HandleError::Unavailable)?;
            // SAFETY: we own the HWND until Drop, after construction returns on this thread.
            Ok(unsafe { WindowHandle::borrow_raw(Win32WindowHandle::new(hwnd).into()) })
        }
    }

    impl Drop for Parent {
        fn drop(&mut self) {
            // SAFETY: executed on the thread that created this window.
            let _ = unsafe { DestroyWindow(self.0) };
        }
    }

    fn parent_hwnd(window: &gpui::Window) -> Option<isize> {
        let RawWindowHandle::Win32(parent) = HasWindowHandle::window_handle(window).ok()?.as_raw()
        else {
            return None;
        };
        Some(parent.hwnd.get())
    }

    pub fn attach(view: &wry::WebView, hwnd: isize) -> Option<()> {
        view.reparent(hwnd).ok()
    }

    pub fn build<T: 'static>(
        window: &gpui::Window,
        cx: &gpui::App,
        create: impl FnOnce(&Parent) -> Option<T> + 'static,
        attach: impl FnOnce(&T, isize) -> Option<()> + 'static,
    ) -> Child<T> {
        let result = Rc::new(OnceCell::new());
        let request = Rc::downgrade(&result);
        let mut target = window.to_async(cx);
        window.after_windows_dispatch(move || {
            if request.strong_count() == 0 {
                return;
            }
            if target.update(|_, _| ()).is_err() {
                if let Some(result) = request.upgrade() {
                    let _ = result.set(None);
                }
                return;
            }
            let parent = Parent::new();
            // No borrow of GPUI, or strong reference to the request, across the modal pump.
            complete(
                request,
                || parent.as_ref().and_then(create),
                |view| {
                    // Resolve the generational GPUI handle again after the pump. End the
                    // application borrow before calling SetParent or starting a trusted page.
                    let hwnd = target
                        .update(|window, _| parent_hwnd(window))
                        .ok()
                        .flatten();
                    hwnd.is_some_and(|hwnd| attach(view, hwnd).is_some())
                },
            );
            let _ = target.update(|window, _| window.refresh());
        });
        Child(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn dropping_a_queued_request_skips_construction() {
        let owner = Child::<()>(Rc::new(OnceCell::new()));
        let request = Rc::downgrade(&owner.0);
        drop(owner);
        complete(
            request,
            || panic!("stale construction"),
            |_| panic!("stale attachment"),
        );
    }

    #[test]
    fn a_replacement_during_the_pump_never_receives_the_old_child() {
        let owner = Child(Rc::new(OnceCell::new()));
        let request = Rc::downgrade(&owner.0);
        let replacement = Child(Rc::new(OnceCell::new()));
        complete(
            request,
            || {
                drop(owner);
                Some("old")
            },
            |_| panic!("stale attachment"),
        );
        assert!(replacement.pending());
        complete(Rc::downgrade(&replacement.0), || Some("current"), |_| true);
        assert_eq!(replacement.get(), Some(&"current"));
    }

    #[test]
    fn a_closed_target_drops_the_finished_child_and_settles_failure() {
        struct View<'a>(&'a Cell<bool>);
        impl Drop for View<'_> {
            fn drop(&mut self) {
                self.0.set(true);
            }
        }
        let dropped = Cell::new(false);
        let owner = Child(Rc::new(OnceCell::new()));
        complete(Rc::downgrade(&owner.0), || Some(View(&dropped)), |_| false);
        assert!(dropped.get());
        assert!(!owner.pending());
        assert!(owner.get().is_none());
    }
}
