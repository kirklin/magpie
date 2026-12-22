//! The Wayland protocols for the clipboard, for the windows of others and for
//! typing. Each has a connection of its own.

use std::collections::HashMap;
use std::fs::File;
use std::io::{PipeReader, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{Context as _, Result, ensure};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{MemfdFlags, OFlags, fcntl_setfl, memfd_create};
use wayland_client::backend::ObjectId;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, event_created_child};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1,
    zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1,
    zwlr_data_control_offer_v1::{self, ZwlrDataControlOfferV1},
    zwlr_data_control_source_v1::{self, ZwlrDataControlSourceV1},
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{
    zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
    zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
};

use super::{APP_ID, Changes, Clipboard, Formats, PATIENCE, Window};

/// Objects whose events are of no interest.
macro_rules! ignore_events {
    ($state:ty: $($proxy:ty),+) => {
        $(impl Dispatch<$proxy, ()> for $state {
            fn event(
                _: &mut Self,
                _: &$proxy,
                _: <$proxy as Proxy>::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        })+

        impl Dispatch<WlRegistry, GlobalListContents> for $state {
            fn event(
                _: &mut Self,
                _: &WlRegistry,
                _: wl_registry::Event,
                _: &GlobalListContents,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
            }
        }
    };
}

/// Handles the events of a connection for as long as it lasts.
fn dispatch<State: Send + 'static>(
    name: &str,
    mut queue: EventQueue<State>,
    mut state: State,
) -> Result<()> {
    thread::Builder::new().name(name.into()).spawn(move || {
        loop {
            if let Err(error) = queue.blocking_dispatch(&mut state) {
                log::error!("lost a connection to the compositor: {error}");
                return;
            }
        }
    })?;
    Ok(())
}

// The clipboard. The protocol exists twice with the same requests and events:
// as `ext-data-control`, and as `wlr-data-control` from before that.

enum Device {
    Ext(ExtDataControlManagerV1, ExtDataControlDeviceV1),
    Wlr(ZwlrDataControlManagerV1, ZwlrDataControlDeviceV1),
}

impl Device {
    /// The device of the same manager for a seat, asked for again.
    fn renewed(&self, seat: &WlSeat, queue: &QueueHandle<Watch>) -> Self {
        match self {
            Self::Ext(manager, device) => {
                device.destroy();
                Self::Ext(manager.clone(), manager.get_data_device(seat, queue, ()))
            }
            Self::Wlr(manager, device) => {
                device.destroy();
                Self::Wlr(manager.clone(), manager.get_data_device(seat, queue, ()))
            }
        }
    }

    fn set_selection(&self, formats: Formats, queue: &QueueHandle<Watch>) {
        let names: Vec<_> = formats.iter().map(|(name, _)| *name).collect();
        match self {
            Self::Ext(manager, device) => {
                let source = manager.create_data_source(queue, formats);
                names.into_iter().for_each(|name| source.offer(name.into()));
                device.set_selection(Some(&source));
            }
            Self::Wlr(manager, device) => {
                let source = manager.create_data_source(queue, formats);
                names.into_iter().for_each(|name| source.offer(name.into()));
                device.set_selection(Some(&source));
            }
        }
    }
}

/// What the owner of the clipboard has to offer.
enum Offer {
    Ext(ExtDataControlOfferV1),
    Wlr(ZwlrDataControlOfferV1),
}

impl Offer {
    fn id(&self) -> ObjectId {
        match self {
            Self::Ext(offer) => offer.id(),
            Self::Wlr(offer) => offer.id(),
        }
    }

    fn receive(&self, format: &str, pipe: BorrowedFd) {
        match self {
            Self::Ext(offer) => offer.receive(format.into(), pipe),
            Self::Wlr(offer) => offer.receive(format.into(), pipe),
        }
    }
}

impl Drop for Offer {
    fn drop(&mut self) {
        match self {
            Self::Ext(offer) => offer.destroy(),
            Self::Wlr(offer) => offer.destroy(),
        }
    }
}

struct Selection {
    offer: Offer,
    formats: Vec<String>,
}

/// What the thread that handles the events shares with the others.
struct Shared {
    changes: Changes,
    device: Mutex<Device>,
    selection: Mutex<Option<Arc<Selection>>>,
}

pub struct DataControl {
    connection: Connection,
    queue: QueueHandle<Watch>,
    shared: Arc<Shared>,
}

impl DataControl {
    /// `None` when the compositor has neither protocol, as on GNOME.
    pub fn connect() -> Result<Option<Self>> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<Watch>(&connection)?;
        let handle = queue.handle();
        let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
        let device = if let Ok(manager) =
            globals.bind::<ExtDataControlManagerV1, _, _>(&handle, 1..=1, ())
        {
            let device = manager.get_data_device(&seat, &handle, ());
            Device::Ext(manager, device)
        } else if let Ok(manager) =
            globals.bind::<ZwlrDataControlManagerV1, _, _>(&handle, 1..=2, ())
        {
            let device = manager.get_data_device(&seat, &handle, ());
            Device::Wlr(manager, device)
        } else {
            return Ok(None);
        };
        let shared = Arc::new(Shared {
            changes: Changes::default(),
            device: Mutex::new(device),
            selection: Mutex::default(),
        });
        let mut watch = Watch {
            shared: shared.clone(),
            seat,
            announced: HashMap::new(),
        };
        // Brings what was on the clipboard before Magpie started.
        queue.roundtrip(&mut watch)?;
        dispatch("clipboard", queue, watch)?;
        Ok(Some(Self {
            connection,
            queue: handle,
            shared,
        }))
    }

    fn selection(&self) -> Option<Arc<Selection>> {
        self.shared
            .selection
            .lock()
            .expect("the selection is poisoned")
            .clone()
    }
}

impl Clipboard for DataControl {
    fn changes(&self) -> &Changes {
        &self.shared.changes
    }

    fn formats(&self) -> Result<Vec<String>> {
        Ok(self
            .selection()
            .map_or_else(Vec::new, |selection| selection.formats.clone()))
    }

    fn get(&self, format: &str) -> Result<Vec<u8>> {
        let selection = self.selection().context("the clipboard is empty")?;
        let (reader, writer) = std::io::pipe()?;
        selection.offer.receive(format, writer.as_fd());
        self.connection.flush()?;
        // The other end has its own by now, and the pipe only ends when every
        // writer is gone.
        drop(writer);
        read_all(reader)
    }

    fn set(&self, formats: Formats) -> Result<()> {
        self.shared
            .device
            .lock()
            .expect("the device is poisoned")
            .set_selection(formats, &self.queue);
        self.connection.flush()?;
        Ok(())
    }
}

/// Reads to the end, unless the writer stops writing before.
fn read_all(mut reader: PipeReader) -> Result<Vec<u8>> {
    let patience = Timespec::try_from(PATIENCE)?;
    let mut bytes = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        let ready = rustix::io::retry_on_intr(|| {
            poll(&mut [PollFd::new(&reader, PollFlags::IN)], Some(&patience))
        })?;
        ensure!(ready > 0, "the owner of the clipboard does not answer");
        match reader.read(&mut chunk)? {
            0 => return Ok(bytes),
            length => bytes.extend_from_slice(&chunk[..length]),
        }
    }
}

/// Handles the events of the clipboard.
struct Watch {
    shared: Arc<Shared>,
    seat: WlSeat,
    /// The formats of offers that are not the selection yet.
    announced: HashMap<ObjectId, Vec<String>>,
}

impl Watch {
    fn select(&mut self, offer: Option<Offer>) {
        let selection = offer.map(|offer| {
            let formats = self.announced.remove(&offer.id()).unwrap_or_default();
            Arc::new(Selection { offer, formats })
        });
        // An owner that quits leaves nothing behind that could be recorded.
        let has_changed = selection.is_some();
        *self
            .shared
            .selection
            .lock()
            .expect("the selection is poisoned") = selection;
        if has_changed {
            self.shared.changes.add();
        }
    }

    fn renew_device(&self, queue: &QueueHandle<Self>) {
        let mut device = self.shared.device.lock().expect("the device is poisoned");
        *device = device.renewed(&self.seat, queue);
    }
}

/// Writes one of the formats Magpie offers to whoever pastes it.
fn send(formats: &Formats, format: &str, pipe: OwnedFd) {
    let Some((_, bytes)) = formats.iter().find(|(name, _)| *name == format) else {
        return;
    };
    let bytes = bytes.clone();
    // They may take their time, and must not hold up anything else.
    let sending = thread::Builder::new()
        .name("clipboard-send".into())
        .spawn(move || {
            // Some hand over a pipe that does not wait for its reader.
            let written = fcntl_setfl(&pipe, OFlags::empty())
                .map_err(std::io::Error::from)
                .and_then(|()| File::from(pipe).write_all(&bytes));
            if let Err(error) = written {
                log::debug!("a paste ended early: {error}");
            }
        });
    if let Err(error) = sending {
        log::error!("cannot hand over the clipboard: {error}");
    }
}

ignore_events!(Watch: WlSeat, ExtDataControlManagerV1, ZwlrDataControlManagerV1);

macro_rules! handle_data_control {
    (
        $variant:ident,
        $device_events:ident::$device:ident,
        $offer_events:ident::$offer:ident,
        $source_events:ident::$source:ident
    ) => {
        impl Dispatch<$device, ()> for Watch {
            fn event(
                watch: &mut Self,
                _: &$device,
                event: $device_events::Event,
                _: &(),
                _: &Connection,
                queue: &QueueHandle<Self>,
            ) {
                match event {
                    $device_events::Event::DataOffer { id } => {
                        watch.announced.insert(id.id(), Vec::new());
                    }
                    $device_events::Event::Selection { id } => {
                        watch.select(id.map(Offer::$variant));
                    }
                    // What is only selected, for the middle mouse button.
                    $device_events::Event::PrimarySelection { id: Some(offer) } => {
                        watch.announced.remove(&offer.id());
                        offer.destroy();
                    }
                    $device_events::Event::Finished => watch.renew_device(queue),
                    _ => {}
                }
            }

            event_created_child!(Watch, $device, [
                $device_events::EVT_DATA_OFFER_OPCODE => ($offer, ()),
            ]);
        }

        impl Dispatch<$offer, ()> for Watch {
            fn event(
                watch: &mut Self,
                offer: &$offer,
                event: $offer_events::Event,
                _: &(),
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                if let $offer_events::Event::Offer { mime_type } = event {
                    watch.announced.entry(offer.id()).or_default().push(mime_type);
                }
            }
        }

        impl Dispatch<$source, Formats> for Watch {
            fn event(
                _: &mut Self,
                source: &$source,
                event: $source_events::Event,
                formats: &Formats,
                _: &Connection,
                _: &QueueHandle<Self>,
            ) {
                match event {
                    $source_events::Event::Send { mime_type, fd } => send(formats, &mime_type, fd),
                    // Something else is on the clipboard now.
                    $source_events::Event::Cancelled => source.destroy(),
                    _ => {}
                }
            }
        }
    };
}

handle_data_control!(
    Ext,
    ext_data_control_device_v1::ExtDataControlDeviceV1,
    ext_data_control_offer_v1::ExtDataControlOfferV1,
    ext_data_control_source_v1::ExtDataControlSourceV1
);
handle_data_control!(
    Wlr,
    zwlr_data_control_device_v1::ZwlrDataControlDeviceV1,
    zwlr_data_control_offer_v1::ZwlrDataControlOfferV1,
    zwlr_data_control_source_v1::ZwlrDataControlSourceV1
);

// The windows of all applications.

struct Toplevel {
    handle: ZwlrForeignToplevelHandleV1,
    app_id: Option<String>,
    is_active: bool,
    /// Changes come one by one, and count together once all are there.
    next_app_id: Option<String>,
    next_is_active: Option<bool>,
}

type ToplevelMap = Arc<Mutex<HashMap<u32, Toplevel>>>;

/// Knows which window is active and can activate others, on the compositors
/// that have `wlr-foreign-toplevel-management`.
pub struct Toplevels {
    connection: Connection,
    seat: WlSeat,
    windows: ToplevelMap,
}

impl Toplevels {
    /// `None` when the compositor does not have the protocol, as on GNOME and
    /// KDE.
    pub fn connect() -> Result<Option<Self>> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<ToplevelWatch>(&connection)?;
        let handle = queue.handle();
        if globals
            .bind::<ZwlrForeignToplevelManagerV1, _, _>(&handle, 1..=3, ())
            .is_err()
        {
            return Ok(None);
        }
        let seat = globals.bind(&handle, 1..=1, ())?;
        let windows = ToplevelMap::default();
        let mut watch = ToplevelWatch {
            windows: windows.clone(),
        };
        // The first brings the windows, the second what they are.
        queue.roundtrip(&mut watch)?;
        queue.roundtrip(&mut watch)?;
        dispatch("toplevels", queue, watch)?;
        Ok(Some(Self {
            connection,
            seat,
            windows,
        }))
    }

    pub fn active(&self) -> Option<Window> {
        let windows = self.windows.lock().expect("the windows are poisoned");
        let (id, window) = windows.iter().find(|(_, window)| window.is_active)?;
        Some(Window {
            id: u64::from(*id),
            pid: None,
            class: window.app_id.clone(),
        })
    }

    pub fn activate(&self, window: u64) -> Result<()> {
        self.activate_first(|id, _| u64::from(id) == window)
    }

    pub fn activate_own(&self) -> Result<()> {
        self.activate_first(|_, window| window.app_id.as_deref() == Some(APP_ID))
    }

    fn activate_first(&self, matches: impl Fn(u32, &Toplevel) -> bool) -> Result<()> {
        let windows = self.windows.lock().expect("the windows are poisoned");
        let (_, window) = windows
            .iter()
            .find(|(id, window)| matches(**id, window))
            .context("the window is gone")?;
        window.handle.activate(&self.seat);
        self.connection.flush()?;
        Ok(())
    }
}

struct ToplevelWatch {
    windows: ToplevelMap,
}

ignore_events!(ToplevelWatch: WlSeat);

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for ToplevelWatch {
    fn event(
        watch: &mut Self,
        _: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            let mut windows = watch.windows.lock().expect("the windows are poisoned");
            windows.insert(
                toplevel.id().protocol_id(),
                Toplevel {
                    handle: toplevel,
                    app_id: None,
                    is_active: false,
                    next_app_id: None,
                    next_is_active: None,
                },
            );
        }
    }

    event_created_child!(ToplevelWatch, ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for ToplevelWatch {
    fn event(
        watch: &mut Self,
        handle: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::{Event, State};

        let id = handle.id().protocol_id();
        let mut windows = watch.windows.lock().expect("the windows are poisoned");
        let Some(window) = windows.get_mut(&id) else {
            return;
        };
        match event {
            Event::AppId { app_id } => window.next_app_id = Some(app_id),
            Event::State { state } => {
                let mut states = state
                    .as_chunks()
                    .0
                    .iter()
                    .map(|state| u32::from_ne_bytes(*state));
                window.next_is_active = Some(states.any(|state| state == State::Activated as u32));
            }
            Event::Done => {
                if let Some(app_id) = window.next_app_id.take() {
                    window.app_id = Some(app_id);
                }
                if let Some(is_active) = window.next_is_active.take() {
                    window.is_active = is_active;
                }
            }
            Event::Closed => {
                windows.remove(&id);
                handle.destroy();
            }
            _ => {}
        }
    }
}

// Typing.

struct Typing;

ignore_events!(Typing: WlSeat, ZwpVirtualKeyboardManagerV1, ZwpVirtualKeyboardV1);

/// Whether applications may add a keyboard. They may on Sway, Hyprland, niri
/// and COSMIC, but not on GNOME and KDE.
pub fn has_virtual_keyboard() -> Result<bool> {
    let connection = Connection::connect_to_env()?;
    let (globals, _queue) = registry_queue_init::<Typing>(&connection)?;
    let interface = ZwpVirtualKeyboardManagerV1::interface().name;
    Ok(globals
        .contents()
        .with_list(|globals| globals.iter().any(|global| global.interface == interface)))
}

/// Presses Ctrl+V on a keyboard that only exists for this.
pub fn paste() -> Result<()> {
    /// An ordinary keyboard, so that every application understands the keys.
    const KEYMAP: &str = "xkb_keymap {\n\
        xkb_keycodes \"magpie\" { include \"evdev\" };\n\
        xkb_types \"magpie\" { include \"complete\" };\n\
        xkb_compatibility \"magpie\" { include \"complete\" };\n\
        xkb_symbols \"magpie\" { include \"pc+us\" };\n\
        };\n\0";
    const FORMAT_XKB_V1: u32 = 1;
    /// From `input-event-codes.h` of Linux.
    const KEY_V: u32 = 47;
    const CONTROL: u32 = 1 << 2;

    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<Typing>(&connection)?;
    let handle = queue.handle();
    let seat: WlSeat = globals.bind(&handle, 1..=1, ())?;
    let manager: ZwpVirtualKeyboardManagerV1 = globals.bind(&handle, 1..=1, ())?;
    let keyboard = manager.create_virtual_keyboard(&seat, &handle, ());

    let mut keymap = File::from(memfd_create("magpie-keymap", MemfdFlags::CLOEXEC)?);
    keymap.write_all(KEYMAP.as_bytes())?;
    keyboard.keymap(FORMAT_XKB_V1, keymap.as_fd(), KEYMAP.len() as u32);
    // Applications drop a key that comes along with the new keymap.
    queue.roundtrip(&mut Typing)?;
    thread::sleep(Duration::from_millis(50));

    // This keyboard has its own modifiers, whatever the user still holds down
    // on the real one.
    keyboard.modifiers(CONTROL, 0, 0, 0);
    keyboard.key(0, KEY_V, 1);
    keyboard.key(0, KEY_V, 0);
    keyboard.modifiers(0, 0, 0, 0);
    queue.roundtrip(&mut Typing)?;
    keyboard.destroy();
    connection.flush()?;
    Ok(())
}
