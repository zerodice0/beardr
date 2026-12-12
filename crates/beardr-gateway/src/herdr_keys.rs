//! Reads the host's herdr key bindings and reduces them to the few actions beardr can run.
//!
//! herdr resolves its own configuration. This module only mirrors the parts that matter for
//! the touch/keyboard shortcut bridge and refuses to guess: any binding that herdr would
//! disable, or whose winner cannot be told from the configuration alone, is left out.
//! Command strings, descriptions and paths from the file never leave this module.

use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

use nix::fcntl::OFlag;
use serde_json::{json, Value};

const MAX_CONFIG_BYTES: u64 = 256 * 1024;
const DEFAULT_PREFIX: &str = "ctrl+b";

/// Where the configuration of the herdr server on this host lives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Location {
    File(PathBuf),
    /// herdr would use its built-in defaults (the variable points at nothing).
    Absent,
    /// The path depends on the working directory of the herdr server.
    Unknown,
}

/// Mirrors herdr 0.9's lookup: `HERDR_CONFIG_PATH`, then `$XDG_CONFIG_HOME/herdr/config.toml`,
/// then `$HOME/.config/herdr/config.toml`. Relative values depend on the server's working
/// directory, which the gateway cannot see.
pub fn locate(env: impl Fn(&str) -> Option<OsString>, home: &Path) -> Location {
    let absolute = |path: PathBuf| {
        if path.is_absolute() {
            Location::File(path)
        } else {
            Location::Unknown
        }
    };
    if let Some(path) = env("HERDR_CONFIG_PATH") {
        return if path.is_empty() {
            Location::Absent
        } else {
            absolute(path.into())
        };
    }
    match env("XDG_CONFIG_HOME") {
        Some(dir) => absolute(PathBuf::from(dir).join("herdr/config.toml")),
        None => Location::File(home.join(".config/herdr/config.toml")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Config,
    Defaults,
    Unavailable,
}

impl Source {
    fn name(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Defaults => "defaults",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Reads the file without trusting it: regular file owned by this user, bounded size, UTF-8.
/// `Ok(None)` means there is no file, which herdr treats as "use defaults".
fn read_config(path: &Path) -> io::Result<Option<String>> {
    let flags = (OFlag::O_NONBLOCK | OFlag::O_NOCTTY | OFlag::O_CLOEXEC).bits();
    let file = match File::options().read(true).custom_flags(flags).open(path) {
        Ok(file) => file,
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(None)
        }
        Err(err) => return Err(err),
    };
    let meta = file.metadata()?;
    if !meta.is_file()
        || meta.uid() != nix::unistd::geteuid().as_raw()
        || meta.len() > MAX_CONFIG_BYTES
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CONFIG_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|_| io::ErrorKind::InvalidData.into())
}

/// Blocking; call from `spawn_blocking`.
pub fn load(location: &Location) -> Value {
    let (text, source) = match location {
        Location::Unknown => return unavailable(),
        Location::Absent => (None, Source::Defaults),
        Location::File(path) => match read_config(path) {
            Ok(Some(text)) => (Some(text), Source::Config),
            Ok(None) => (None, Source::Defaults),
            Err(_) => return unavailable(),
        },
    };
    match resolve(text.as_deref()) {
        Some(keys) => keys.to_json(source),
        None => unavailable(),
    }
}

pub fn unavailable() -> Value {
    json!({"source": Source::Unavailable.name(), "prefix": null, "commands": [], "unsupported": []})
}

const CTRL: u8 = 1;
const ALT: u8 = 2;
const SHIFT: u8 = 4;
const SUPER: u8 = 8;
const MOD_NAMES: [(&str, u8); 4] = [
    ("ctrl", CTRL),
    ("alt", ALT),
    ("shift", SHIFT),
    ("super", SUPER),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct Chord {
    prefix: bool,
    mods: u8,
    key: String,
}

impl Chord {
    fn mod_names(&self) -> Vec<&'static str> {
        MOD_NAMES
            .iter()
            .filter(|(_, bit)| self.mods & bit != 0)
            .map(|(name, _)| *name)
            .collect()
    }

    fn reserved_by(&self, prefix: &Chord) -> bool {
        self.mods == prefix.mods && self.key == prefix.key
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Prefix,
    Action,
    Indexed,
}

const NAMED_KEYS: [&str; 8] = [
    "left",
    "right",
    "up",
    "down",
    "enter",
    "tab",
    "esc",
    "backspace",
];
const PRINTABLE_NAMES: [&str; 6] = ["space", "minus", "comma", "ampersand", "plus", "backtick"];

/// Returns the normalized key name and whether it would type a character.
fn key_name(key: &str) -> Option<(String, bool)> {
    let mut chars = key.chars();
    let first = chars.next()?;
    if chars.next().is_none() {
        let name = match first {
            '-' => "minus",
            ',' => "comma",
            '&' => "ampersand",
            '+' => "plus",
            '`' => "backtick",
            other => return Some((other.to_string(), true)),
        };
        return Some((name.to_owned(), true));
    }
    if PRINTABLE_NAMES.contains(&key) {
        return Some((key.to_owned(), true));
    }
    let function = key.strip_prefix('f').is_some_and(|n| {
        n.bytes().all(|b| b.is_ascii_digit())
            && n.parse::<u8>().is_ok_and(|n| (1..=24).contains(&n))
            && !n.starts_with('0')
    });
    (NAMED_KEYS.contains(&key) || function).then(|| (key.to_owned(), false))
}

/// Parses one binding. Indexed actions expand `1..9` into nine chords.
fn parse(text: &str, kind: Kind) -> Option<Vec<Chord>> {
    if text.is_empty() || text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let (head, key) = if text == "+" {
        ("", "+")
    } else if let Some(head) = text.strip_suffix("++") {
        (head, "+")
    } else {
        text.rsplit_once('+').unwrap_or(("", text))
    };
    if head.is_empty() && text.len() > key.len() {
        return None;
    }
    // herdr treats an uppercase letter as Shift+letter, but names like Left are case-insensitive.
    let mut prefix = false;
    let mut mods = 0;
    for token in head.split('+').filter(|_| !head.is_empty()) {
        if token == "prefix" && kind != Kind::Prefix && !prefix && mods == 0 {
            prefix = true;
        } else {
            mods |= MOD_NAMES
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(token))?
                .1;
        }
    }
    if key.len() == 1 && key.as_bytes()[0].is_ascii_uppercase() {
        mods |= SHIFT;
    }
    let normalized = key.to_ascii_lowercase();
    let key = normalized.as_str();
    let keys: Vec<(String, bool)> = if key == "1..9" {
        if kind != Kind::Indexed {
            return None;
        }
        (1..=9).map(|n| (n.to_string(), true)).collect()
    } else {
        vec![key_name(key)?]
    };
    // herdr refuses a direct binding that would swallow typing.
    if kind != Kind::Prefix
        && !prefix
        && mods & (CTRL | ALT | SUPER) == 0
        && keys.iter().any(|(_, typing)| *typing)
    {
        return None;
    }
    Some(
        keys.into_iter()
            .map(|(key, _)| Chord { prefix, mods, key })
            .collect(),
    )
}

#[derive(Clone, Copy)]
struct Action {
    name: &'static str,
    /// Actions that share an id are the same thing under two names.
    id: &'static str,
    command: Option<&'static str>,
    defaults: &'static [&'static str],
    indexed: bool,
}

const fn action(
    name: &'static str,
    command: Option<&'static str>,
    defaults: &'static [&'static str],
) -> Action {
    Action {
        name,
        id: name,
        command,
        defaults,
        indexed: false,
    }
}

const fn indexed(name: &'static str, defaults: &'static [&'static str]) -> Action {
    Action {
        name,
        id: name,
        command: None,
        defaults,
        indexed: true,
    }
}

/// Every `[keys]` action of herdr 0.9.x with its built-in binding (`herdr --default-config`).
/// Navigate-mode movement keys are separate (they only apply inside that mode).
const ACTIONS: &[Action] = &[
    action("help", None, &["prefix+?"]),
    action("settings", None, &["prefix+s"]),
    action("detach", None, &["prefix+q"]),
    action("reload_config", None, &["prefix+shift+r"]),
    action("open_notification_target", None, &["prefix+o"]),
    action("workspace_picker", None, &["prefix+w"]),
    action("goto", Some("goto"), &["prefix+g"]),
    action("new_workspace", None, &["prefix+shift+n"]),
    action("new_worktree", None, &["prefix+shift+g"]),
    action("open_worktree", None, &[]),
    action("remove_worktree", None, &[]),
    action("rename_workspace", None, &["prefix+shift+w"]),
    action("close_workspace", None, &["prefix+shift+d"]),
    action("previous_workspace", None, &[]),
    action("next_workspace", None, &[]),
    action("previous_agent", None, &[]),
    action("next_agent", None, &[]),
    indexed("focus_agent", &[]),
    action("remote_image_paste", None, &["ctrl+v"]),
    action("new_tab", Some("new-tab"), &["prefix+c"]),
    action("rename_tab", None, &["prefix+shift+t"]),
    action("previous_tab", Some("tab-prev"), &["prefix+p"]),
    action("next_tab", Some("tab-next"), &["prefix+n"]),
    action("move_tab_previous", None, &[]),
    action("move_tab_next", None, &[]),
    indexed("switch_tab", &["prefix+1..9"]),
    indexed("switch_workspace", &[]),
    action("close_tab", None, &["prefix+shift+x"]),
    action("rename_pane", None, &["prefix+shift+p"]),
    action("edit_scrollback", None, &["prefix+e"]),
    action("clear_pane", None, &[]),
    action("focus_pane_left", Some("pane-left"), &["prefix+h"]),
    action("focus_pane_down", Some("pane-down"), &["prefix+j"]),
    action("focus_pane_up", Some("pane-up"), &["prefix+k"]),
    action("focus_pane_right", Some("pane-right"), &["prefix+l"]),
    action("cycle_pane_next", None, &["prefix+tab"]),
    action("cycle_pane_previous", None, &["prefix+shift+tab"]),
    action("last_pane", None, &[]),
    action("split_vertical", Some("split-right"), &["prefix+v"]),
    action("split_horizontal", Some("split-down"), &["prefix+minus"]),
    action("close_pane", None, &["prefix+x"]),
    action("zoom", None, &["prefix+z"]),
    Action {
        name: "fullscreen",
        id: "zoom",
        command: None,
        defaults: &[],
        indexed: false,
    },
    action("resize_mode", None, &["prefix+r"]),
    action("resize_pane_left", None, &[]),
    action("resize_pane_down", None, &[]),
    action("resize_pane_up", None, &[]),
    action("resize_pane_right", None, &[]),
    action("toggle_sidebar", None, &["prefix+b"]),
];

/// The order commands are reported in.
const COMMAND_ORDER: [&str; 10] = [
    "new-tab",
    "split-right",
    "split-down",
    "tab-prev",
    "tab-next",
    "pane-left",
    "pane-down",
    "pane-up",
    "pane-right",
    "goto",
];

struct Bound {
    chord: Chord,
    id: &'static str,
    command: Option<&'static str>,
    explicit: bool,
}

pub struct Keys {
    prefix: Chord,
    commands: Vec<(&'static str, Chord)>,
}

/// `None` means the configuration cannot be interpreted with confidence.
fn resolve(text: Option<&str>) -> Option<Keys> {
    let root: toml::Table = match text {
        Some(text) => text.parse().ok()?,
        None => toml::Table::new(),
    };
    let empty = toml::Table::new();
    let keys = match root.get("keys") {
        None => &empty,
        Some(toml::Value::Table(table)) => table,
        Some(_) => return None,
    };

    let prefix = match strings(keys.get("prefix"))? {
        None => parse(DEFAULT_PREFIX, Kind::Prefix)?.pop()?,
        // Several prefixes cannot be expressed in one answer, and an empty or invalid one
        // makes herdr fall back in ways that differ between start and reload.
        Some(values) => match values.as_slice() {
            [one] => parse(one, Kind::Prefix)?.pop()?,
            _ => return None,
        },
    };

    let mut bound = Vec::new();
    for action in ACTIONS {
        let (values, explicit) = match strings(keys.get(action.name))? {
            Some(values) => (values, true),
            None => (action.defaults.to_vec(), false),
        };
        let kind = if action.indexed {
            Kind::Indexed
        } else {
            Kind::Action
        };
        for value in values {
            for chord in parse(value, kind).into_iter().flatten() {
                bound.push(Bound {
                    chord,
                    id: action.id,
                    command: action.command,
                    explicit,
                });
            }
        }
    }
    match keys.get("command") {
        None => (),
        Some(toml::Value::Array(items)) => {
            for item in items {
                // Only the key is read; the command and its description stay private.
                let Some(table) = item.as_table() else {
                    continue;
                };
                for value in strings(table.get("key"))?.unwrap_or_default() {
                    for chord in parse(value, Kind::Action).into_iter().flatten() {
                        bound.push(Bound {
                            chord,
                            id: "command",
                            command: None,
                            explicit: true,
                        });
                    }
                }
            }
        }
        Some(_) => return None,
    }

    let mut commands: Vec<(&'static str, Chord)> = Vec::new();
    for entry in &bound {
        let Some(command) = entry.command else {
            continue;
        };
        // The prefix key also reserves itself inside prefix mode, where it sends a literal.
        let reserved = if entry.chord.prefix {
            entry.chord.reserved_by(&prefix)
        } else {
            entry.chord == prefix
        };
        let blocked = bound.iter().any(|other| {
            if other.id == entry.id || other.chord != entry.chord {
                return false;
            }
            if entry.explicit {
                // Custom commands lose against built-in actions; two explicit actions on one
                // key leave a winner we cannot name.
                other.explicit && other.id != "command"
            } else {
                // A built-in default gives way to anything the user bound.
                other.explicit || other.command.is_some()
            }
        });
        let duplicate = commands
            .iter()
            .any(|(name, chord)| *name == command && *chord == entry.chord);
        if !reserved && !blocked && !duplicate {
            commands.push((command, entry.chord.clone()));
        }
    }
    commands.sort_by_key(|(name, _)| COMMAND_ORDER.iter().position(|c| c == name));
    Some(Keys { prefix, commands })
}

/// `None`: absent. `Some(values)`: a string or an array of strings, empty strings dropped.
/// A value of any other type is a configuration error in herdr, reported as the outer `None`.
fn strings(value: Option<&toml::Value>) -> Option<Option<Vec<&str>>> {
    match value {
        None => Some(None),
        Some(toml::Value::String(text)) => Some(Some(
            Some(text.as_str())
                .filter(|t| !t.is_empty())
                .into_iter()
                .collect(),
        )),
        Some(toml::Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str())
            .collect::<Option<Vec<_>>>()
            .map(|all| Some(all.into_iter().filter(|text| !text.is_empty()).collect())),
        Some(_) => None,
    }
}

impl Keys {
    fn to_json(&self, source: Source) -> Value {
        let commands: Vec<Value> = self
            .commands
            .iter()
            .map(|(command, chord)| {
                json!({"command": command, "prefix": chord.prefix, "mods": chord.mod_names(), "key": chord.key})
            })
            .collect();
        json!({
            "source": source.name(),
            "prefix": {"mods": self.prefix.mod_names(), "key": self.prefix.key},
            "commands": commands,
            "unsupported": [],
        })
    }
}

#[cfg(test)]
mod tests;
