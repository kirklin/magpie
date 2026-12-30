//! Pictures of the window, for the README and to look at changes. Nothing
//! shows up on screen, and neither the keyboard nor the clipboard is touched.
//!
//! `MAGPIE_DATA=folder cargo run --features shots < script` reads one step per
//! line: `import file`, `open`, `settings`, `close`, `dark`, `light`, `keys cmd-k`,
//! `type text`, `time count keys`, `glide count x y`, `click x y`, `move x y`,
//! `scroll x y lines`, `update state`, `wait ms`, `resize width height`, and
//! `save file.png`.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use gpui::{
    AnyWindowHandle, Modifiers, MouseButton, ScrollDelta, ScrollEvent, VisualTestAppContext, point,
    px, size,
};
use image::RgbaImage;

use crate::app::{self, magpie};
use crate::platform::{self, PasteError, Permission, Platform, Target};
use crate::settings::Appearance;
use crate::store::{App, Contents, Copied};
use crate::update::State;
use crate::window::{MainWindow, Page, Tab};

/// The real platform, except for what would disturb the user.
struct Quiet(Arc<dyn Platform>);

impl Platform for Quiet {
    fn change_token(&self) -> Option<i64> {
        None
    }

    fn read(&self) -> Result<Option<Copied>> {
        Ok(None)
    }

    fn write(&self, _: &Contents) -> Result<()> {
        Ok(())
    }

    fn frontmost(&self) -> Option<Target> {
        Some(Target {
            app: Some(App {
                id: "com.apple.Notes".into(),
                name: "Notes".into(),
            }),
            pid: None,
            window: None,
        })
    }

    fn activate(&self, _: &Target) -> bool {
        false
    }

    fn can_paste(&self, _: Option<&Target>) -> Result<(), PasteError> {
        Err(PasteError::NotAllowed(Permission::Add))
    }

    fn paste(&self) -> Result<(), PasteError> {
        Ok(())
    }

    fn app_icon(&self, id: &str, edge: u32) -> Option<RgbaImage> {
        self.0.app_icon(id, edge)
    }

    fn file_image(&self, path: &Path, edge: u32) -> Option<RgbaImage> {
        self.0.file_image(path, edge)
    }

    fn is_package(&self, path: &Path) -> bool {
        self.0.is_package(path)
    }

    fn decode_image(&self, path: &Path, edge: u32) -> Option<RgbaImage> {
        self.0.decode_image(path, edge)
    }
}

pub fn run() {
    let script = std::io::read_to_string(std::io::stdin()).expect("a script on the input");
    let mut shots = Shots {
        cx: VisualTestAppContext::new(gpui_platform::current_platform(false)),
        window: None,
    };
    let platform = Arc::new(Quiet(platform::system().expect("a platform")));
    shots
        .cx
        .update(|cx| app::init(platform, cx))
        .expect("the history opens");
    for line in script
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
    {
        if let Err(error) = shots.step(line) {
            eprintln!("{line}: {error:#}");
            std::process::exit(1);
        }
    }
    // Tearing everything down in order is of no use here.
    std::process::exit(0);
}

fn report(line: &str, mut times: Vec<Duration>) {
    times.sort();
    let Some(last) = times.len().checked_sub(1) else {
        return;
    };
    let at = |share: usize| times[(times.len() * share / 100).min(last)];
    println!(
        "{line}: {:?}, 95% within {:?}, at most {:?}",
        at(50),
        at(95),
        at(100)
    );
}

struct Shots {
    cx: VisualTestAppContext,
    window: Option<AnyWindowHandle>,
}

impl Shots {
    fn step(&mut self, line: &str) -> Result<()> {
        let (step, rest) = line.split_once(' ').unwrap_or((line, ""));
        let numbers: Vec<f32> = rest
            .split(' ')
            .filter_map(|word| word.parse().ok())
            .collect();
        let at = |index: usize| px(numbers.get(index).copied().unwrap_or_default());
        match step {
            "import" => {
                let store = self
                    .cx
                    .update(|cx| magpie(cx).library.read(cx).store.clone());
                let count = store.import(Path::new(rest))?;
                self.cx.update(|cx| {
                    let library = magpie(cx).library.clone();
                    library
                        .update(cx, |library, cx| library.change(|_| Ok(((), true)), cx))
                        .detach();
                });
                println!("imported {}", count.added);
            }
            "open" => self.open(Page::History)?,
            "close" => {
                let window = self.window.take().context("no window is open")?;
                self.cx
                    .update_window(window, |_, window, _| window.remove_window())?;
            }
            "settings" => self.open(Page::Settings(Tab::General))?,
            "dark" | "light" => self.cx.update(|cx| {
                let appearance = if step == "dark" {
                    Appearance::Dark
                } else {
                    Appearance::Light
                };
                app::change_settings(|settings| settings.appearance = appearance, cx);
            }),
            "update" => {
                let version = "9.9.9".into();
                let state = match rest {
                    "checking" => State::Checking,
                    "current" => State::Current,
                    "failed" => State::Failed,
                    "downloading" => State::Downloading {
                        version,
                        percent: 42,
                    },
                    "ready" => State::Ready(version),
                    "installing" => State::Installing(version),
                    "available" => State::Available {
                        version,
                        failed: false,
                    },
                    "not-installed" => State::Available {
                        version,
                        failed: true,
                    },
                    _ => bail!("no such state"),
                };
                self.cx.update(|cx| app::set_update(state, cx));
            }
            "keys" => self.cx.simulate_keystrokes(self.window()?, rest),
            "time" => {
                let window = self.window()?;
                let (count, keys) = rest.split_once(' ').context("a number and keys")?;
                let mut times = Vec::new();
                for _ in 0..count.parse()? {
                    let start = Instant::now();
                    self.cx.simulate_keystrokes(window, keys);
                    self.draw(window)?;
                    times.push(start.elapsed());
                }
                report(line, times);
            }
            // Two fingers on a trackpad: many small steps, each of them drawn.
            "glide" => {
                let window = self.window()?;
                let mut times = Vec::new();
                for _ in 0..numbers.first().copied().unwrap_or_default() as usize {
                    let event = ScrollEvent {
                        position: point(at(1), at(2)),
                        delta: ScrollDelta::Pixels(point(px(0.), px(-12.))),
                        ..Default::default()
                    };
                    let start = Instant::now();
                    self.cx.simulate_event(window, event);
                    self.cx.update_window(window, |_, window, cx| {
                        window.draw(cx).clear(cx);
                    })?;
                    times.push(start.elapsed());
                }
                report(line, times);
            }
            "type" => self.cx.simulate_input(self.window()?, rest),
            "click" => {
                let window = self.window()?;
                self.cx
                    .simulate_click(window, point(at(0), at(1)), Modifiers::default());
            }
            "move" => {
                let (window, button) = (self.window()?, None::<MouseButton>);
                let position = point(at(0), at(1));
                self.cx
                    .simulate_mouse_move(window, position, button, Modifiers::default());
            }
            "scroll" => {
                let window = self.window()?;
                let event = ScrollEvent {
                    position: point(at(0), at(1)),
                    delta: ScrollDelta::Lines(point(0., -f32::from(at(2)))),
                    ..Default::default()
                };
                self.cx.simulate_event(window, event);
            }
            "wait" => {
                // Animations go by the real clock, timers by that of the test.
                let time = Duration::from_millis(f32::from(at(0)) as u64);
                std::thread::sleep(time);
                self.cx.advance_clock(time);
            }
            "resize" => {
                let window = self.window()?;
                self.cx
                    .update_window(window, |_, window, _| window.resize(size(at(0), at(1))))?;
            }
            "save" => self.save(Path::new(rest))?,
            _ => bail!("no such step"),
        }
        self.cx.run_until_parked();
        Ok(())
    }

    fn window(&self) -> Result<AnyWindowHandle> {
        self.window.context("no window is open")
    }

    fn open(&mut self, page: Page) -> Result<()> {
        let window = self
            .cx
            .open_offscreen_window(size(px(880.), px(580.)), |window, cx| {
                gpui::AppContext::new(cx, |cx| MainWindow::new(page, window, cx))
            })?;
        self.window = Some(window.into());
        Ok(())
    }

    fn draw(&mut self, window: AnyWindowHandle) -> Result<()> {
        self.cx.update_window(window, |_, window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        })
    }

    fn save(&mut self, path: &Path) -> Result<()> {
        let window = self.window()?;
        self.draw(window)?;
        let image = self.cx.capture_screenshot(window)?;
        image.save(path)?;
        println!("{}", path.display());
        Ok(())
    }
}
