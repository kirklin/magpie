use std::sync::Arc;

use anyhow::Result;
use futures::channel::mpsc::UnboundedSender;
use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{Event, Labels};

const ITEMS: [(&str, Event); 5] = [
    ("toggle", Event::Toggle),
    ("pause", Event::TogglePaused),
    ("settings", Event::OpenSettings),
    ("update", Event::Update),
    ("quit", Event::Quit),
];

pub struct Tray {
    icon: TrayIcon,
}

impl Tray {
    pub fn new(labels: Labels, png: &[u8], events: UnboundedSender<Event>) -> Result<Self> {
        let clicks = events.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = clicks.unbounded_send(Event::IconClicked);
            }
        }));
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Some((_, event)) = ITEMS.iter().find(|(id, _)| *id == event.id().as_ref()) {
                let _ = events.unbounded_send(*event);
            }
        })));
        let image = image::load_from_memory(png)?.into_rgba8();
        let (width, height) = image.dimensions();
        let icon = Icon::from_rgba(image.into_raw(), width, height)?;
        let builder = TrayIconBuilder::new();
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon);
        let icon = builder
            .with_tooltip("Magpie")
            .with_menu(Box::new(menu(&labels)?))
            .with_menu_on_left_click(false)
            .build()?;
        Ok(Self { icon })
    }

    pub fn set_labels(&self, labels: Labels) {
        match menu(&labels) {
            Ok(menu) => self.icon.set_menu(Some(Box::new(menu))),
            Err(error) => log::warn!("cannot update the tray menu: {error}"),
        }
    }
}

fn menu(labels: &Labels) -> Result<Menu> {
    let id = |event: Event| {
        let (id, _) = ITEMS
            .iter()
            .find(|(_, other)| *other == event)
            .expect("every menu item is listed");
        MenuId::new(id)
    };
    let menu = Menu::new();
    menu.append_items(&[
        &MenuItem::with_id(id(Event::Toggle), &labels.toggle, true, None),
        &CheckMenuItem::with_id(
            id(Event::TogglePaused),
            &labels.pause,
            true,
            labels.paused,
            None,
        ),
        &MenuItem::with_id(id(Event::OpenSettings), &labels.settings, true, None),
        &PredefinedMenuItem::separator(),
    ])?;
    if let Some(update) = &labels.update {
        menu.append(&MenuItem::with_id(id(Event::Update), update, true, None))?;
    }
    menu.append(&MenuItem::with_id(
        id(Event::Quit),
        &labels.quit,
        true,
        None,
    ))?;
    Ok(menu)
}
