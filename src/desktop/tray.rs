//! The notification area icon and its menu.
//!
//! Closing the window can hide RustyKanali to the tray while playback keeps
//! running. Menu choices arrive in the desktop's event inbox as
//! [`Event::Tray`](super::tasks::Event::Tray).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Open,
    Brightness(u8),
    /// Plays the recent media at this index of [`Menu::recent`].
    Play(usize),
    Quit,
}

/// What the tray menu shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Menu {
    /// Whether the display accepts brightness and media changes now.
    pub can_control: bool,
    pub brightness: Option<u8>,
    pub recent: Vec<String>,
}

/// Brightness steps in the tray menu.
pub const BRIGHTNESS_STEPS: [u8; 5] = [0, 25, 50, 75, 100];
/// The most recent media the tray menu lists.
pub const RECENT_ITEMS: usize = 8;

/// Reads the action of a menu item id.
#[cfg(any(windows, test))]
pub fn parse(id: &str) -> Option<Action> {
    match id {
        "open" => Some(Action::Open),
        "quit" => Some(Action::Quit),
        _ => {
            if let Some(level) = id.strip_prefix("brightness:") {
                level.parse().ok().map(Action::Brightness)
            } else {
                id.strip_prefix("play:")?.parse().ok().map(Action::Play)
            }
        }
    }
}

#[cfg(windows)]
pub use self::windows::{Tray, first_instance, hide_window, mark_window, show_window};

#[cfg(windows)]
mod windows {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::ptr;
    use std::sync::Arc;
    use tray_icon::menu::{
        CheckMenuItem, IsMenuItem, Menu as NativeMenu, MenuEvent, MenuItem, PredefinedMenuItem,
        Submenu,
    };
    use tray_icon::{
        Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
    };

    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM,
    };
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GWL_EXSTYLE, GetPropW, GetWindowLongPtrW, SW_HIDE, SW_RESTORE,
        SW_SHOWMINNOACTIVE, SetForegroundWindow, SetPropW, SetWindowLongPtrW, ShowWindow,
        WS_EX_TOOLWINDOW,
    };
    use windows_sys::core::BOOL;

    use super::super::tasks::{Event, Events};
    use super::{Action, BRIGHTNESS_STEPS, Menu, parse};

    /// Window property that marks the desktop window.
    const WINDOW_PROPERTY: &str = "RustyKanali.Desktop";
    /// Held by the running desktop of this session.
    const INSTANCE_MUTEX: &str = "Local\\RustyKanali.Desktop";

    pub struct Tray {
        icon: TrayIcon,
        shown: Option<Menu>,
    }

    impl Tray {
        /// Adds the icon to the notification area. Call it on the window's
        /// thread, which handles the icon's messages.
        pub fn new(events: &Events) -> Option<Self> {
            let image = image::load_from_memory_with_format(
                include_bytes!("../../assets/branding/icon.ico"),
                image::ImageFormat::Ico,
            )
            .ok()?
            .into_rgba8();
            let (width, height) = image.dimensions();
            let icon = Icon::from_rgba(image.into_raw(), width, height).ok()?;

            let menu_events = events.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                if let Some(action) = parse(&event.id.0) {
                    menu_events.send(Event::Tray(action));
                }
            })));
            let click_events = events.clone();
            TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    click_events.send(Event::Tray(Action::Open));
                }
            }));

            let icon = TrayIconBuilder::new()
                .with_tooltip("RustyKanali")
                .with_icon(icon)
                .with_menu_on_left_click(false)
                .build()
                .inspect_err(|error| log::warn!("Could not add the tray icon. {error}"))
                .ok()?;
            Some(Self { icon, shown: None })
        }

        /// Rebuilds the menu when its contents changed.
        pub fn set_menu(&mut self, menu: &Menu) {
            if self.shown.as_ref() == Some(menu) {
                return;
            }
            match build(menu) {
                Ok(native) => {
                    self.icon.set_menu(Some(Box::new(native)));
                    self.shown = Some(menu.clone());
                }
                Err(error) => log::warn!("Could not build the tray menu. {error}"),
            }
        }
    }

    fn build(menu: &Menu) -> tray_icon::menu::Result<NativeMenu> {
        let open = MenuItem::with_id("open", "Open RustyKanali", true, None);
        let levels: Vec<CheckMenuItem> = BRIGHTNESS_STEPS
            .iter()
            .map(|&level| {
                CheckMenuItem::with_id(
                    format!("brightness:{level}"),
                    format!("{level}%"),
                    menu.can_control,
                    menu.brightness == Some(level),
                    None,
                )
            })
            .collect();
        let levels: Vec<&dyn IsMenuItem> = levels.iter().map(|item| item as _).collect();
        let brightness = Submenu::with_items("Brightness", menu.can_control, &levels)?;

        let recent: Vec<MenuItem> = menu
            .recent
            .iter()
            .enumerate()
            .map(|(index, name)| {
                MenuItem::with_id(format!("play:{index}"), name, menu.can_control, None)
            })
            .collect();
        let recent: Vec<&dyn IsMenuItem> = recent.iter().map(|item| item as _).collect();
        let media = Submenu::with_items(
            "Recent media",
            menu.can_control && !recent.is_empty(),
            &recent,
        )?;

        let quit = MenuItem::with_id("quit", "Quit", true, None);
        NativeMenu::with_items(&[
            &open,
            &PredefinedMenuItem::separator(),
            &brightness,
            &media,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
    }

    fn handle(window: &impl HasWindowHandle) -> Option<HWND> {
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as HWND),
            _ => None,
        }
    }

    /// Hides the window from the screen, the taskbar and Alt+Tab.
    ///
    /// The window stays minimized instead of hidden, because eframe stops
    /// running the app while its window is hidden. The shell does not show
    /// minimized tool windows.
    pub fn hide_window(_: &eframe::egui::Context, window: &impl HasWindowHandle) {
        let Some(window) = handle(window) else {
            return;
        };
        // SAFETY: the handle belongs to this thread's live eframe window.
        unsafe {
            ShowWindow(window, SW_HIDE);
            let style = GetWindowLongPtrW(window, GWL_EXSTYLE);
            SetWindowLongPtrW(window, GWL_EXSTYLE, style | WS_EX_TOOLWINDOW as isize);
            ShowWindow(window, SW_SHOWMINNOACTIVE);
        }
    }

    /// Brings the window back from the tray.
    pub fn show_window(_: &eframe::egui::Context, window: &impl HasWindowHandle) {
        if let Some(window) = handle(window) {
            restore(window);
        }
    }

    /// Shows a window that [`hide_window`] hid. Works for the window of
    /// another RustyKanali process too.
    fn restore(window: HWND) {
        // SAFETY: Windows validates the handle. A closed window only makes
        // the calls fail.
        unsafe {
            ShowWindow(window, SW_HIDE);
            let style = GetWindowLongPtrW(window, GWL_EXSTYLE);
            SetWindowLongPtrW(window, GWL_EXSTYLE, style & !(WS_EX_TOOLWINDOW as isize));
            ShowWindow(window, SW_RESTORE);
            SetForegroundWindow(window);
        }
    }

    /// Marks the desktop window so a second launch can find it.
    pub fn mark_window(window: &impl HasWindowHandle) {
        if let Some(window) = handle(window) {
            let name = crate::windows::wide(WINDOW_PROPERTY);
            // SAFETY: the name is a terminated UTF-16 string, and the handle
            // belongs to this thread's live window.
            unsafe { SetPropW(window, name.as_ptr(), 1 as HANDLE) };
        }
    }

    /// Takes the per-user desktop lock. When another desktop holds it, shows
    /// that desktop's window and returns false.
    pub fn first_instance() -> bool {
        let name = crate::windows::wide(INSTANCE_MUTEX);
        // SAFETY: the name is a terminated UTF-16 string. The handle stays
        // open until the process ends, which releases the lock.
        let mutex = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
        if mutex.is_null() || unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            return true;
        }
        unsafe { CloseHandle(mutex) };
        // SAFETY: the callback matches WNDENUMPROC and only reads windows.
        unsafe { EnumWindows(Some(show_marked), 0) };
        false
    }

    unsafe extern "system" fn show_marked(window: HWND, _: LPARAM) -> BOOL {
        let name = crate::windows::wide(WINDOW_PROPERTY);
        // SAFETY: EnumWindows passes valid top-level windows.
        if unsafe { GetPropW(window, name.as_ptr()) }.is_null() {
            return 1;
        }
        restore(window);
        0
    }
}

#[cfg(target_os = "linux")]
pub use self::linux::{Tray, first_instance, hide_window, mark_window, show_window};

/// The StatusNotifierItem icon that most Linux desktops show, and a local
/// socket that lets a second launch show the running desktop.
#[cfg(target_os = "linux")]
mod linux {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
    use std::sync::{Mutex, OnceLock};

    use eframe::egui::{Context, ViewportCommand};
    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};
    use ksni::{Icon, MenuItem, ToolTip};
    use raw_window_handle::HasWindowHandle;

    use super::super::tasks::{Event, Events};
    use super::{Action, BRIGHTNESS_STEPS, Menu};

    /// Held by the running desktop. Taken when the app starts.
    static LISTENER: Mutex<Option<UnixListener>> = Mutex::new(None);

    /// The menu state that ksni reads from its own thread.
    struct Item {
        events: Events,
        menu: Menu,
        icon: Vec<Icon>,
    }

    impl Item {
        fn send(&self, action: Action) {
            if action == Action::Open {
                // The window may be minimized, which slows its event loop.
                restore(&self.events.context);
            }
            self.events.send(Event::Tray(action));
        }
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "rustykanali".into()
        }

        fn title(&self) -> String {
            "RustyKanali".into()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            self.icon.clone()
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                title: "RustyKanali".into(),
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.send(Action::Open);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let menu = &self.menu;
            let item = |label: String, enabled: bool, action: Action| -> MenuItem<Self> {
                StandardItem {
                    label,
                    enabled,
                    activate: Box::new(move |item: &mut Self| item.send(action)),
                    ..Default::default()
                }
                .into()
            };
            let levels = BRIGHTNESS_STEPS
                .iter()
                .map(|&level| {
                    CheckmarkItem {
                        label: format!("{level}%"),
                        enabled: menu.can_control,
                        checked: menu.brightness == Some(level),
                        activate: Box::new(move |item: &mut Self| {
                            item.send(Action::Brightness(level));
                        }),
                        ..Default::default()
                    }
                    .into()
                })
                .collect();
            let recent: Vec<MenuItem<Self>> = menu
                .recent
                .iter()
                .enumerate()
                .map(|(index, name)| item(name.clone(), menu.can_control, Action::Play(index)))
                .collect();
            vec![
                item("Open RustyKanali".into(), true, Action::Open),
                MenuItem::Separator,
                SubMenu {
                    label: "Brightness".into(),
                    enabled: menu.can_control,
                    submenu: levels,
                    ..Default::default()
                }
                .into(),
                SubMenu {
                    label: "Recent media".into(),
                    enabled: menu.can_control && !recent.is_empty(),
                    submenu: recent,
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                item("Quit".into(), true, Action::Quit),
            ]
        }
    }

    pub struct Tray {
        handle: Handle<Item>,
        shown: Menu,
    }

    impl Tray {
        /// Starts the tray icon and the listener for second launches.
        /// Returns `None` when the desktop has no tray, such as GNOME without
        /// the AppIndicator extension.
        pub fn new(events: &Events) -> Option<Self> {
            listen(events);
            let image = image::load_from_memory_with_format(
                include_bytes!("../../assets/branding/icon.ico"),
                image::ImageFormat::Ico,
            )
            .ok()?
            .into_rgba8();
            let (width, height) = image.dimensions();
            // StatusNotifierItem pixmaps are ARGB in network byte order.
            let data = image
                .pixels()
                .flat_map(|pixel| {
                    let [red, green, blue, alpha] = pixel.0;
                    [alpha, red, green, blue]
                })
                .collect();
            let item = Item {
                events: events.clone(),
                menu: Menu::default(),
                icon: vec![Icon {
                    width: i32::try_from(width).ok()?,
                    height: i32::try_from(height).ok()?,
                    data,
                }],
            };
            let handle = item
                .spawn()
                .inspect_err(|error| log::warn!("Could not add the tray icon. {error}"))
                .ok()?;
            Some(Self {
                handle,
                shown: Menu::default(),
            })
        }

        /// Updates the menu when its contents changed.
        pub fn set_menu(&mut self, menu: &Menu) {
            if &self.shown == menu {
                return;
            }
            let next = menu.clone();
            self.handle.update(move |item| item.menu = next);
            self.shown = menu.clone();
        }
    }

    /// Hides the window to the tray.
    ///
    /// Wayland compositors do not let programs hide their windows, so the
    /// window is also minimized. X11 hides it.
    pub fn hide_window(context: &Context, _: &impl HasWindowHandle) {
        context.send_viewport_cmd(ViewportCommand::Visible(false));
        context.send_viewport_cmd(ViewportCommand::Minimized(true));
    }

    pub fn show_window(context: &Context, _: &impl HasWindowHandle) {
        restore(context);
    }

    fn restore(context: &Context) {
        context.send_viewport_cmd(ViewportCommand::Visible(true));
        context.send_viewport_cmd(ViewportCommand::Minimized(false));
        context.send_viewport_cmd(ViewportCommand::Focus);
        context.request_repaint();
    }

    /// The desktop needs no window mark on Linux. The socket finds it.
    pub fn mark_window(_: &impl HasWindowHandle) {}

    /// An abstract socket name, so no file is left behind after a crash.
    fn address() -> Option<SocketAddr> {
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        SocketAddr::from_abstract_name(format!("rustykanali.desktop.{uid}")).ok()
    }

    /// Takes the per-user desktop socket. When another desktop holds it,
    /// asks that desktop to show its window and returns false.
    pub fn first_instance() -> bool {
        let Some(address) = address() else {
            return true;
        };
        match UnixListener::bind_addr(&address) {
            Ok(listener) => {
                *LISTENER.lock().unwrap_or_else(|error| error.into_inner()) = Some(listener);
                true
            }
            // Connecting is the request. The running desktop needs no data.
            Err(_) => UnixStream::connect_addr(&address).is_err(),
        }
    }

    /// Shows the window whenever a second launch connects.
    fn listen(events: &Events) {
        static STARTED: OnceLock<()> = OnceLock::new();
        let Some(listener) = LISTENER
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        else {
            return;
        };
        STARTED.get_or_init(|| {
            let events = events.clone();
            let _ = std::thread::Builder::new()
                .name("single-instance".into())
                .spawn(move || {
                    for connection in listener.incoming() {
                        if connection.is_err() {
                            continue;
                        }
                        restore(&events.context);
                        events.send(Event::Tray(Action::Open));
                    }
                });
        });
    }
}

#[cfg(test)]
#[path = "../../tests/desktop/tray.rs"]
mod tests;
