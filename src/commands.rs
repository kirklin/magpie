//! What can be done with an entry, with the keys for it.

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, SharedString};
use lucide_icons::Icon;

use crate::store::{Detail, Kind};
use crate::strings::{Strings, fill};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Paste,
    Copy,
    PastePlain,
    PasteKeep,
    Open,
    Reveal,
    Enlarge,
    SwitchView,
    Append,
    Edit,
    Rename,
    Pin,
    SaveAs,
    ExcludeApp,
    Delete,
    ClearAll,
}

/// Carries out a command for the selected entry.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = magpie, no_json)]
pub struct Run(pub Command);

/// Pastes one of the first nine entries.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = magpie, no_json)]
pub struct QuickPaste(pub usize);

/// The commands of the action panel, in groups.
pub const GROUPS: [&[Command]; 4] = [
    &[
        Command::Paste,
        Command::Copy,
        Command::PastePlain,
        Command::PasteKeep,
    ],
    &[
        Command::Open,
        Command::Reveal,
        Command::Enlarge,
        Command::SwitchView,
        Command::Append,
        Command::Edit,
        Command::Rename,
        Command::Pin,
        Command::SaveAs,
    ],
    &[Command::ExcludeApp],
    &[Command::Delete, Command::ClearAll],
];

/// What the availability and the names of commands depend on.
pub struct Subject<'a> {
    pub detail: &'a Detail,
    /// The name of the application to paste into.
    pub target: Option<SharedString>,
    /// Whether the preview can show the entry in another way.
    pub has_views: bool,
    pub enlarged: bool,
}

impl Command {
    pub fn keys(self) -> Option<&'static str> {
        Some(match self {
            Self::Paste => "enter",
            Self::Copy => "secondary-enter",
            Self::PastePlain => "shift-enter",
            Self::PasteKeep => "alt-enter",
            Self::Open => "secondary-o",
            Self::Reveal => "shift-secondary-o",
            Self::Enlarge => "secondary-y",
            Self::SwitchView => "secondary-r",
            Self::Append => "alt-secondary-c",
            Self::Edit => "secondary-e",
            Self::Rename => "shift-secondary-e",
            Self::Pin => "secondary-.",
            Self::SaveAs => "secondary-s",
            Self::Delete => "secondary-backspace",
            Self::ClearAll => "shift-secondary-backspace",
            Self::ExcludeApp => return None,
        })
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Paste => Icon::ClipboardPaste,
            Self::Copy => Icon::Copy,
            Self::PastePlain => Icon::Type,
            Self::PasteKeep => Icon::ClipboardCheck,
            Self::Open => Icon::ExternalLink,
            Self::Reveal => Icon::FolderOpen,
            Self::Enlarge => Icon::Maximize2,
            Self::SwitchView => Icon::ArrowLeftRight,
            Self::Append => Icon::ListPlus,
            Self::Edit => Icon::Pencil,
            Self::Rename => Icon::TextCursorInput,
            Self::Pin => Icon::Pin,
            Self::SaveAs => Icon::Download,
            Self::ExcludeApp => Icon::EyeOff,
            Self::Delete => Icon::Trash2,
            Self::ClearAll => Icon::Eraser,
        }
    }

    pub fn is_dangerous(self) -> bool {
        matches!(self, Self::Delete | Self::ClearAll)
    }

    pub fn is_available(self, subject: &Subject) -> bool {
        let kind = subject.detail.kind;
        let is_text = !matches!(kind, Kind::Image | Kind::File);
        match self {
            Self::PastePlain => kind != Kind::Image,
            Self::Open => matches!(kind, Kind::Url | Kind::Email | Kind::File | Kind::Image),
            Self::Reveal => kind == Kind::File,
            Self::SwitchView => subject.has_views,
            Self::Append | Self::Edit => is_text,
            Self::SaveAs => kind != Kind::File,
            Self::ExcludeApp => subject.detail.app.is_some(),
            _ => true,
        }
    }

    pub fn label(self, subject: &Subject, strings: &Strings) -> SharedString {
        let label = match self {
            Self::Paste => match &subject.target {
                Some(target) => return fill(strings.paste_to, &[target]).into(),
                None => strings.paste,
            },
            Self::Copy => strings.copy,
            Self::PastePlain => strings.paste_plain,
            Self::PasteKeep => strings.paste_keep,
            Self::Open => match subject.detail.kind {
                Kind::Url => strings.open_link,
                Kind::Email => strings.write_email,
                _ => strings.open_file,
            },
            Self::Reveal => strings.reveal_file,
            Self::Enlarge => {
                if subject.enlarged {
                    strings.shrink
                } else {
                    strings.enlarge
                }
            }
            Self::SwitchView => strings.switch_view,
            Self::Append => strings.append,
            Self::Edit => strings.edit,
            Self::Rename => strings.rename,
            Self::Pin => match subject.detail.pinned {
                Some(_) => strings.unpin,
                None => strings.pin,
            },
            Self::SaveAs => strings.save_as,
            Self::ExcludeApp => {
                let app = subject.detail.app.as_ref().map(|app| app.name.as_ref());
                return fill(strings.exclude_app, &[app.unwrap_or_default()]).into();
            }
            Self::Delete => strings.delete,
            Self::ClearAll => strings.clear_all,
        };
        label.into()
    }
}

/// A key binding in which `secondary-` stands for ⌘ or Ctrl.
pub fn binding(keys: &str, action: impl Action, context: Option<&str>, cx: &App) -> KeyBinding {
    let context = context.map(|context| {
        KeyBindingContextPredicate::parse(context)
            .expect("the context is valid")
            .into()
    });
    KeyBinding::load(keys, Box::new(action), context, false, None, cx).expect("the keys are valid")
}

/// Binds the keys of every command in each of `contexts`.
pub fn bind_keys(contexts: &[&str], cx: &mut App) {
    let mut bindings = Vec::new();
    for context in contexts {
        for command in GROUPS.iter().copied().flatten() {
            if let Some(keys) = command.keys() {
                bindings.push(binding(keys, Run(*command), Some(context), cx));
            }
        }
        for index in 0..9 {
            let keys = format!("secondary-{}", index + 1);
            bindings.push(binding(&keys, QuickPaste(index), Some(context), cx));
        }
    }
    cx.bind_keys(bindings);
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn no_two_commands_share_a_key() {
        let mut seen = HashSet::new();
        for command in GROUPS.iter().copied().flatten() {
            if let Some(keys) = command.keys() {
                assert!(seen.insert(keys), "{keys} is taken twice");
            }
        }
    }
}
