//! X11: the clipboard, the window in front, and typing.
//!
//! The clipboard is used in GNOME's Wayland session too. Mutter owns it there
//! on behalf of Wayland applications, and takes over what X11 ones offer.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use anyhow::{Context as _, Result, bail, ensure};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xfixes::{ConnectionExt as _, SelectionEventMask};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _,
    CreateWindowAux, EventMask, KEY_PRESS_EVENT, KEY_RELEASE_EVENT, PropMode, Property,
    PropertyNotifyEvent, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent,
    Window as WindowId, WindowClass,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE};

use super::{Changes, Clipboard, Formats, PATIENCE, Window};

struct Display {
    connection: RustConnection,
    root: WindowId,
    /// Never shown. It owns the clipboard, or receives what is on it.
    window: WindowId,
    atoms: Mutex<HashMap<String, Atom>>,
}

impl Display {
    fn connect() -> Result<Self> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection.setup().roots[screen].root;
        let window = connection.generate_id()?;
        connection.create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        connection.flush()?;
        Ok(Self {
            connection,
            root,
            window,
            atoms: Mutex::default(),
        })
    }

    fn atom(&self, name: &str) -> Result<Atom> {
        let mut atoms = self.atoms.lock().expect("the atoms are poisoned");
        if let Some(atom) = atoms.get(name) {
            return Ok(*atom);
        }
        let atom = self
            .connection
            .intern_atom(false, name.as_bytes())?
            .reply()?
            .atom;
        atoms.insert(name.into(), atom);
        Ok(atom)
    }

    fn atom_name(&self, atom: Atom) -> Result<String> {
        let name = self.connection.get_atom_name(atom)?.reply()?.name;
        Ok(String::from_utf8_lossy(&name).into_owned())
    }

    fn clipboard_owner(&self) -> Result<WindowId> {
        let clipboard = self.atom("CLIPBOARD")?;
        Ok(self
            .connection
            .get_selection_owner(clipboard)?
            .reply()?
            .owner)
    }

    /// The first number in a property of a window.
    fn number(&self, window: WindowId, name: &str, kind: AtomEnum) -> Result<Option<u32>> {
        let property = self.atom(name)?;
        let reply = self
            .connection
            .get_property(false, window, property, kind, 0, 1)?
            .reply()?;
        Ok(reply.value32().and_then(|mut numbers| numbers.next()))
    }
}

/// The CLIPBOARD selection.
pub struct Selection {
    owner: Arc<Owner>,
    /// Locked for as long as something is received, because everything arrives
    /// in the same window.
    receiver: Mutex<Display>,
}

impl Selection {
    pub fn connect() -> Result<Self> {
        let owner = Arc::new(Owner {
            display: Display::connect()?,
            changes: Changes::default(),
            offered: Mutex::default(),
        });
        owner.watch()?;
        let serving = owner.clone();
        thread::Builder::new()
            .name("clipboard".into())
            .spawn(move || serving.serve())?;
        Ok(Self {
            owner,
            receiver: Mutex::new(Display::connect()?),
        })
    }

    /// Asks the owner of the clipboard for one of its formats.
    fn receive(&self, format: &str) -> Result<Vec<u8>> {
        let display = self.receiver.lock().expect("the receiver is poisoned");
        let connection = &display.connection;
        let window = display.window;
        let property = display.atom("MAGPIE_CLIPBOARD")?;
        let target = display.atom(format)?;
        let increments = display.atom("INCR")?;

        // An earlier owner may have answered after all, but too late.
        connection.delete_property(window, property)?;
        connection.sync()?;
        while connection.poll_for_event()?.is_some() {}

        connection.convert_selection(
            window,
            display.atom("CLIPBOARD")?,
            target,
            property,
            CURRENT_TIME,
        )?;
        let answer = wait_for(connection, |event| match event {
            Event::SelectionNotify(answer) if answer.target == target => Some(answer),
            _ => None,
        })?;
        ensure!(
            answer.property != NONE,
            "the owner of the clipboard refused"
        );

        // Reading deletes the property, which asks for the next part if the
        // content comes in several.
        let take = || -> Result<_> {
            let everything = u32::MAX / 4;
            Ok(connection
                .get_property(true, window, property, AtomEnum::ANY, 0, everything)?
                .reply()?)
        };
        let first = take()?;
        if first.type_ != increments {
            return Ok(first.value);
        }
        let mut content = Vec::new();
        loop {
            wait_for(connection, |event| match event {
                Event::PropertyNotify(change) => {
                    (change.atom == property && change.state == Property::NEW_VALUE).then_some(())
                }
                _ => None,
            })?;
            let part = take()?.value;
            if part.is_empty() {
                return Ok(content);
            }
            content.extend(part);
        }
    }
}

impl Clipboard for Selection {
    fn changes(&self) -> &Changes {
        &self.owner.changes
    }

    fn formats(&self) -> Result<Vec<String>> {
        if self.owner.display.clipboard_owner()? == NONE {
            return Ok(Vec::new());
        }
        self.receive("TARGETS")?
            .as_chunks()
            .0
            .iter()
            .map(|atom| u32::from_ne_bytes(*atom))
            .filter(|atom| *atom != NONE)
            .map(|atom| self.owner.display.atom_name(atom))
            .collect()
    }

    fn get(&self, format: &str) -> Result<Vec<u8>> {
        self.receive(format)
    }

    fn set(&self, formats: Formats) -> Result<()> {
        self.owner.offer(formats)
    }
}

/// Waits for an event that `pick` takes, and drops the ones before it.
fn wait_for<T>(connection: &RustConnection, mut pick: impl FnMut(Event) -> Option<T>) -> Result<T> {
    connection.flush()?;
    let deadline = Instant::now() + PATIENCE;
    loop {
        while let Some(event) = connection.poll_for_event()? {
            if let Some(picked) = pick(event) {
                return Ok(picked);
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        ensure!(
            !left.is_zero(),
            "the owner of the clipboard does not answer"
        );
        let left = Timespec::try_from(left)?;
        rustix::io::retry_on_intr(|| {
            poll(
                &mut [PollFd::new(connection.stream(), PollFlags::IN)],
                Some(&left),
            )
        })?;
    }
}

/// Hears of every change of the clipboard, and hands out what Magpie put there.
struct Owner {
    display: Display,
    changes: Changes,
    offered: Mutex<Vec<(Atom, Arc<[u8]>)>>,
}

/// Content on its way to another application in several parts.
struct Transfer {
    kind: Atom,
    content: Arc<[u8]>,
    sent: usize,
}

/// By the window and the property that the parts go to.
type Transfers = HashMap<(WindowId, Atom), Transfer>;

impl Owner {
    fn watch(&self) -> Result<()> {
        let connection = &self.display.connection;
        connection.xfixes_query_version(5, 0)?.reply()?;
        connection
            .xfixes_select_selection_input(
                self.display.window,
                self.display.atom("CLIPBOARD")?,
                SelectionEventMask::SET_SELECTION_OWNER,
            )?
            .check()?;
        // Only later changes are reported.
        if self.display.clipboard_owner()? != NONE {
            self.changes.add();
        }
        Ok(())
    }

    fn offer(&self, formats: Formats) -> Result<()> {
        let formats = formats
            .into_iter()
            .map(|(name, content)| Ok((self.display.atom(name)?, content)))
            .collect::<Result<_>>()?;
        let clipboard = self.display.atom("CLIPBOARD")?;
        // Held until Magpie is the owner, see `forget`.
        let mut offered = self.offered.lock().expect("the offer is poisoned");
        *offered = formats;
        self.display
            .connection
            .set_selection_owner(self.display.window, clipboard, CURRENT_TIME)?
            .check()?;
        Ok(())
    }

    /// Handles the events for as long as the connection lasts.
    fn serve(&self) {
        let mut transfers = Transfers::new();
        loop {
            let event = match self.display.connection.wait_for_event() {
                Ok(event) => event,
                Err(error) => {
                    log::error!("lost the connection to the X server: {error}");
                    return;
                }
            };
            if let Err(error) = self.handle(event, &mut transfers) {
                log::warn!("cannot hand over the clipboard: {error:#}");
            }
        }
    }

    fn handle(&self, event: Event, transfers: &mut Transfers) -> Result<()> {
        match event {
            Event::XfixesSelectionNotify(change) if change.owner != NONE => self.changes.add(),
            Event::SelectionRequest(request) => self.answer(&request, transfers)?,
            Event::SelectionClear(_) => self.forget()?,
            Event::PropertyNotify(change) if change.state == Property::DELETE => {
                self.send_next(&change, transfers)?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Frees what Magpie offered once somebody else owns the clipboard, unless
    /// it has something new there already.
    fn forget(&self) -> Result<()> {
        let mut offered = self.offered.lock().expect("the offer is poisoned");
        if self.display.clipboard_owner()? != self.display.window {
            offered.clear();
        }
        Ok(())
    }

    fn answer(&self, request: &SelectionRequestEvent, transfers: &mut Transfers) -> Result<()> {
        let connection = &self.display.connection;
        // Very old applications name no property.
        let property = if request.property == NONE {
            request.target
        } else {
            request.property
        };
        let is_answered = self.fulfil(request, property, transfers)?;
        let answer = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if is_answered { property } else { NONE },
        };
        connection.send_event(false, request.requestor, EventMask::NO_EVENT, answer)?;
        connection.flush()?;
        Ok(())
    }

    /// Puts what was asked for into `property`. Returns whether Magpie has it.
    fn fulfil(
        &self,
        request: &SelectionRequestEvent,
        property: Atom,
        transfers: &mut Transfers,
    ) -> Result<bool> {
        let connection = &self.display.connection;
        let window = request.requestor;
        let targets = self.display.atom("TARGETS")?;
        let offered = self.offered.lock().expect("the offer is poisoned");
        if request.target == targets {
            let formats: Vec<Atom> = [targets]
                .into_iter()
                .chain(offered.iter().map(|(format, _)| *format))
                .collect();
            connection.change_property32(
                PropMode::REPLACE,
                window,
                property,
                AtomEnum::ATOM,
                &formats,
            )?;
            return Ok(true);
        }
        let Some((kind, content)) = offered.iter().find(|(format, _)| *format == request.target)
        else {
            return Ok(false);
        };
        if content.len() <= self.largest_part() {
            connection.change_property8(PropMode::REPLACE, window, property, *kind, content)?;
            return Ok(true);
        }
        // Each part is sent when the property is deleted, starting with this
        // announcement of them.
        connection.change_window_attributes(
            window,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )?;
        let size = u32::try_from(content.len())?;
        let increments = self.display.atom("INCR")?;
        connection.change_property32(PropMode::REPLACE, window, property, increments, &[size])?;
        let transfer = Transfer {
            kind: *kind,
            content: content.clone(),
            sent: 0,
        };
        transfers.insert((window, property), transfer);
        Ok(true)
    }

    fn largest_part(&self) -> usize {
        const REQUEST_HEADER: usize = 64;
        self.display.connection.maximum_request_bytes() - REQUEST_HEADER
    }

    fn send_next(&self, change: &PropertyNotifyEvent, transfers: &mut Transfers) -> Result<()> {
        let place = (change.window, change.atom);
        let Some(transfer) = transfers.get_mut(&place) else {
            return Ok(());
        };
        let rest = &transfer.content[transfer.sent..];
        let part = &rest[..rest.len().min(self.largest_part())];
        let (window, property) = place;
        let connection = &self.display.connection;
        connection.change_property8(PropMode::REPLACE, window, property, transfer.kind, part)?;
        connection.flush()?;
        transfer.sent += part.len();
        // An empty part is the last one.
        if part.is_empty() {
            transfers.remove(&place);
        }
        Ok(())
    }
}

// Names of keys from `keysymdef.h`.
const CONTROL_LEFT: u32 = 0xffe3;
const LETTER_V: u32 = 0x0076;
const MODIFIERS: [u32; 9] = [
    0xffe1, // Left Shift
    0xffe2, // Right Shift
    0xffe9, // Left Alt
    0xffea, // Right Alt
    0xffe7, // Left Meta
    0xffe8, // Right Meta
    0xffeb, // Left Super
    0xffec, // Right Super
    0xfe03, // AltGr
];

/// The windows of all applications, and the keyboard.
pub struct Desktop {
    display: Display,
}

impl Desktop {
    pub fn connect() -> Result<Self> {
        Ok(Self {
            display: Display::connect()?,
        })
    }

    pub fn window_in_front(&self) -> Result<Option<Window>> {
        let display = &self.display;
        let window = display.number(display.root, "_NET_ACTIVE_WINDOW", AtomEnum::WINDOW)?;
        let Some(window) = window.filter(|window| *window != NONE) else {
            return Ok(None);
        };
        Ok(Some(Window {
            id: window.into(),
            pid: display
                .number(window, "_NET_WM_PID", AtomEnum::CARDINAL)?
                .filter(|pid| *pid != 0),
            class: self.class(window)?,
        }))
    }

    /// The second part of WM_CLASS. The first is the name of the instance.
    fn class(&self, window: WindowId) -> Result<Option<String>> {
        let reply = self
            .display
            .connection
            .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)?
            .reply()?;
        Ok(reply
            .value
            .split(|byte| *byte == 0)
            .nth(1)
            .filter(|class| !class.is_empty())
            .map(|class| String::from_utf8_lossy(class).into_owned()))
    }

    pub fn activate(&self, window: u64) -> Result<()> {
        /// Window managers obey a pager, but may think that an application only
        /// wants attention.
        const FROM_A_PAGER: u32 = 2;
        let display = &self.display;
        let message = ClientMessageEvent::new(
            32,
            WindowId::try_from(window)?,
            display.atom("_NET_ACTIVE_WINDOW")?,
            [FROM_A_PAGER, CURRENT_TIME, 0, 0, 0],
        );
        display.connection.send_event(
            false,
            display.root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            message,
        )?;
        display.connection.flush()?;
        Ok(())
    }

    /// Presses Ctrl+V.
    pub fn paste(&self) -> Result<()> {
        let connection = &self.display.connection;
        let (first, last) = (
            connection.setup().min_keycode,
            connection.setup().max_keycode,
        );
        let layout = connection
            .get_keyboard_mapping(first, last - first + 1)?
            .reply()?;
        if layout.keysyms_per_keycode == 0 {
            bail!("there is no keyboard");
        }
        let code = |key: u32| -> Option<u8> {
            let index = layout
                .keysyms
                .chunks(layout.keysyms_per_keycode.into())
                .position(|keys| keys.contains(&key))?;
            Some(first + u8::try_from(index).ok()?)
        };
        let control = code(CONTROL_LEFT).context("the keyboard has no Ctrl")?;
        let v = code(LETTER_V).context("the keyboard has no V")?;
        let down = connection.query_keymap()?.reply()?.keys;
        let is_down = |code: &u8| down[usize::from(code / 8)] & (1 << (code % 8)) != 0;

        let send = |kind: u8, code: u8| -> Result<()> {
            connection.xtest_fake_input(kind, code, CURRENT_TIME, self.display.root, 0, 0, 0)?;
            Ok(())
        };
        send(KEY_PRESS_EVENT, control)?;
        // What the user still holds down would make this another shortcut.
        for modifier in MODIFIERS.into_iter().filter_map(code).filter(is_down) {
            send(KEY_RELEASE_EVENT, modifier)?;
        }
        send(KEY_PRESS_EVENT, v)?;
        send(KEY_RELEASE_EVENT, v)?;
        send(KEY_RELEASE_EVENT, control)?;
        connection.sync()?;
        Ok(())
    }
}
