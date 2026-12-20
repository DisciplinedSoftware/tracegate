//! The app's icon on macOS (in the menu bar) and Windows (in the notification area), with the same
//! menu as the Linux tray (`tracegate_desktop::tray`). On macOS, also the app's own menu: Cmd+Q asks
//! before quitting, Cmd+W hides the window, and the Edit menu gives the page copy and paste.
//! Made and changed on the main thread, where the app's event loop runs.

use std::sync::Arc;

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::Action;

pub struct Tray {
    _icon: TrayIcon,
    status: MenuItem,
    login: CheckMenuItem,
    /// The app's own menu (macOS), kept for as long as the app runs.
    #[cfg(target_os = "macos")]
    _app_menu: Menu,
}

impl Tray {
    /// Shows the icon. `act` is told what was chosen, from the menu or a click on the icon.
    pub fn new(status: &str, at_login: bool, act: Arc<dyn Fn(Action) + Send + Sync>) -> Result<Tray, String> {
        let open = MenuItem::with_id("open", "Open Tracegate", true, None);
        let status_item = MenuItem::with_id("status", status, false, None);
        let browser = MenuItem::with_id("browser", "Open in the browser", true, None);
        let login = CheckMenuItem::with_id("login", "Start at login", true, at_login, None);
        let quit = MenuItem::with_id("quit", "Quit Tracegate…", true, None);
        let menu = Menu::new();
        menu.append_items(&[
            &open,
            &status_item,
            &browser,
            &PredefinedMenuItem::separator(),
            &login,
            &PredefinedMenuItem::separator(),
            &quit,
        ])
        .map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let app_menu = app_menu()?;
        {
            let act = act.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let action = match event.id.0.as_str() {
                    "open" => Action::Open,
                    "browser" => Action::Browser,
                    "login" => Action::ToggleLogin,
                    "quit" => Action::Quit,
                    _ => return,
                };
                act(action);
            })));
        }
        // Windows: a click on the icon shows the window, the menu is on the right button.
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event
                && cfg!(windows)
            {
                act(Action::Open);
            }
        }));
        // 18 points high in the menu bar, drawn at twice that for Retina screens; 32 pixels on Windows.
        let size: usize = if cfg!(target_os = "macos") { 36 } else { 32 };
        let image = tray_icon::Icon::from_rgba(tracegate_desktop::icon::rgba(size), size as u32, size as u32)
            .map_err(|e| e.to_string())?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(!cfg!(windows))
            .with_tooltip("Tracegate")
            .with_icon(image)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Tray {
            _icon: icon,
            status: status_item,
            login,
            #[cfg(target_os = "macos")]
            _app_menu: app_menu,
        })
    }

    /// Shows the status and the login switch as they are now.
    pub fn refresh(&self, status: &str, at_login: bool) {
        self.status.set_text(status);
        self.login.set_checked(at_login);
    }
}

/// macOS: the app's menu in the menu bar while its window is in front.
#[cfg(target_os = "macos")]
fn app_menu() -> Result<Menu, String> {
    use tray_icon::menu::accelerator::{Accelerator, Code, Modifiers};
    use tray_icon::menu::{AboutMetadata, Submenu};
    let quit = MenuItem::with_id("quit", "Quit Tracegate", true, Some(Accelerator::new(Modifiers::META, Code::KeyQ)));
    let app = Submenu::with_items(
        "Tracegate",
        true,
        &[
            &PredefinedMenuItem::about(None, Some(AboutMetadata { name: Some("Tracegate".into()), ..Default::default() })),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::separator(),
            &quit,
        ],
    )
    .map_err(|e| e.to_string())?;
    let edit = Submenu::with_items(
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(None),
            &PredefinedMenuItem::redo(None),
            &PredefinedMenuItem::separator(),
            &PredefinedMenuItem::cut(None),
            &PredefinedMenuItem::copy(None),
            &PredefinedMenuItem::paste(None),
            &PredefinedMenuItem::select_all(None),
        ],
    )
    .map_err(|e| e.to_string())?;
    let window =
        Submenu::with_items("Window", true, &[&PredefinedMenuItem::minimize(None), &PredefinedMenuItem::close_window(None)])
            .map_err(|e| e.to_string())?;
    let menu = Menu::with_items(&[&app, &edit, &window]).map_err(|e| e.to_string())?;
    menu.init_for_nsapp();
    Ok(menu)
}
