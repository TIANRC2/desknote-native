//! System tray icon, menu and click handling.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug)]
pub enum TrayCommand {
    Show,
    NewWindow,
    Overview,
    Quit,
}

static COMMANDS: LazyLock<Mutex<Vec<TrayCommand>>> = LazyLock::new(Default::default);
static READY: AtomicBool = AtomicBool::new(false);

pub fn is_ready() -> bool {
    READY.load(Ordering::Relaxed)
}

pub fn take_commands() -> Vec<TrayCommand> {
    std::mem::take(&mut *COMMANDS.lock().unwrap())
}

fn push(command: TrayCommand) {
    COMMANDS.lock().unwrap().push(command);
}

pub struct AppTray {
    _icon: TrayIcon,
    _menu: Menu,
}

impl AppTray {
    pub fn create(ctx: &eframe::egui::Context) -> Result<Self, String> {
        let image = image::load_from_memory(include_bytes!("../assets/icons/32x32.png"))
            .map_err(|e| e.to_string())?
            .to_rgba8();
        let icon = tray_icon::Icon::from_rgba(
            image.as_raw().clone(),
            image.width(),
            image.height(),
        )
        .map_err(|e| e.to_string())?;

        let show = MenuItem::with_id("show", "打开便笺", true, None);
        let new_window = MenuItem::with_id("new", "新建便笺", true, None);
        let overview = MenuItem::with_id("overview", "全部便笺", true, None);
        let separator = PredefinedMenuItem::separator();
        let quit = MenuItem::with_id("quit", "退出", true, None);
        let menu = Menu::with_items(&[&show, &new_window, &overview, &separator, &quit])
            .map_err(|e| e.to_string())?;

        let menu_ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |event: MenuEvent| {
            let command = match event.id.as_ref() {
                "show" => Some(TrayCommand::Show),
                "new" => Some(TrayCommand::NewWindow),
                "overview" => Some(TrayCommand::Overview),
                "quit" => Some(TrayCommand::Quit),
                _ => None,
            };
            if let Some(command) = command {
                push(command);
            }
            menu_ctx.request_repaint();
        })));

        let tray_ctx = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                push(TrayCommand::Show);
            }
            tray_ctx.request_repaint();
        }));

        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip("Desknote Native");
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon);
        let icon_handle = builder
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| e.to_string())?;
        READY.store(true, Ordering::Relaxed);
        Ok(Self {
            _icon: icon_handle,
            _menu: menu,
        })
    }
}
