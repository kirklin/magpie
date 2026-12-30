use anyhow::Result;
use futures::channel::mpsc::UnboundedSender;
use image::imageops::FilterType;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Icon, MenuItem, ToolTip};

use super::{Event, Labels};

/// The edges of the icon in pixels. The panel takes the one that fits best.
const EDGES: [u32; 4] = [22, 32, 48, 64];

pub struct Tray {
    item: Handle<Item>,
}

impl Tray {
    pub fn new(
        labels: Labels,
        icon_png: &'static [u8],
        events: UnboundedSender<Event>,
    ) -> Result<Self> {
        let item = Item {
            labels,
            icons: icons(icon_png)?,
            events,
        };
        // When Magpie starts along with the desktop, the panel may come later.
        let item = item.assume_sni_available(true).spawn()?;
        Ok(Self { item })
    }

    pub fn set_labels(&self, labels: Labels) {
        if self.item.update(|item| item.labels = labels).is_none() {
            log::warn!("the tray icon is gone");
        }
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.item.shutdown().wait();
    }
}

struct Item {
    labels: Labels,
    icons: Vec<Icon>,
    events: UnboundedSender<Event>,
}

impl Item {
    fn send(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    fn entry(label: &str, event: Event) -> MenuItem<Self> {
        StandardItem {
            label: escape(label),
            activate: Box::new(move |item: &mut Self| item.send(event)),
            ..Default::default()
        }
        .into()
    }
}

impl ksni::Tray for Item {
    fn id(&self) -> String {
        "com.magpie.clipboard".into()
    }

    fn title(&self) -> String {
        "Magpie".into()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            title: "Magpie".into(),
            ..Default::default()
        }
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icons.clone()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send(Event::IconClicked);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = vec![
            Self::entry(&self.labels.toggle, Event::Toggle),
            CheckmarkItem {
                label: escape(&self.labels.pause),
                checked: self.labels.paused,
                activate: Box::new(|item: &mut Self| item.send(Event::TogglePaused)),
                ..Default::default()
            }
            .into(),
            Self::entry(&self.labels.settings, Event::OpenSettings),
            MenuItem::Separator,
        ];
        let update = self.labels.update.as_ref();
        items.extend(update.map(|label| Self::entry(label, Event::Update)));
        items.push(Self::entry(&self.labels.quit, Event::Quit));
        items
    }
}

/// An underscore marks the key that selects an item, unless there are two.
fn escape(label: &str) -> String {
    label.replace('_', "__")
}

fn icons(png: &[u8]) -> Result<Vec<Icon>> {
    let image = image::load_from_memory(png)?;
    Ok(EDGES
        .into_iter()
        .map(|edge| {
            let image = image
                .resize_exact(edge, edge, FilterType::CatmullRom)
                .into_rgba8();
            Icon {
                width: edge as i32,
                height: edge as i32,
                // Panels want the alpha channel first.
                data: image
                    .pixels()
                    .flat_map(|pixel| {
                        let [red, green, blue, alpha] = pixel.0;
                        [alpha, red, green, blue]
                    })
                    .collect(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_have_their_alpha_first() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(8, 8, image::Rgba([1, 2, 3, 4]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let icons = icons(png.get_ref()).unwrap();
        assert_eq!(icons.len(), EDGES.len());
        assert_eq!(icons[0].data.len(), 22 * 22 * 4);
        assert_eq!(icons[0].data[..4], [4, 1, 2, 3]);
    }
}
