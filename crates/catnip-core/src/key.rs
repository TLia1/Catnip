//! Keys and key bindings (DESIGN.md, Input and the event loop, Default
//! keys). Every action can be rebound in `[keys]`; the arrows, Home, End,
//! Page Up/Down and Esc always do what they do. The Ctrl combinations are
//! the command-line editor's and cannot be bound.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// A key press, after the firmware layer has mapped `SimpleTextInput` keys
/// and scan codes onto one set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Char(char),
    /// Ctrl and a letter, `'a'` to `'z'`. Firmware without
    /// `SimpleTextInputEx`, and serial terminals, report these as the
    /// control codes 0x01–0x1A; [`Key::from_char`] maps those here too.
    Ctrl(char),
    /// Ctrl+←: one parameter left, in the editor.
    CtrlLeft,
    /// Ctrl+→: one parameter right, in the editor.
    CtrlRight,
    /// F1 to F12.
    Function(u8),
    /// A key Catnip has no use for (Insert, Pause, multimedia keys…).
    Other,
}

const NAMES: &[(&str, Key)] = &[
    ("Up", Key::Up),
    ("Down", Key::Down),
    ("Left", Key::Left),
    ("Right", Key::Right),
    ("Home", Key::Home),
    ("End", Key::End),
    ("PageUp", Key::PageUp),
    ("PgUp", Key::PageUp),
    ("PageDown", Key::PageDown),
    ("PgDn", Key::PageDown),
    ("Enter", Key::Enter),
    ("Return", Key::Enter),
    ("Esc", Key::Escape),
    ("Escape", Key::Escape),
    ("Tab", Key::Tab),
    ("Backspace", Key::Backspace),
    ("Delete", Key::Delete),
    ("Del", Key::Delete),
    ("Space", Key::Char(' ')),
];

impl Key {
    /// The key a firmware character stands for. Serial terminals send Enter
    /// as CR or LF and Backspace as BS or DEL; the other control codes are
    /// Ctrl and a letter (0x01 is Ctrl+A). Characters no key makes, such as
    /// NUL or the remaining C0 and C1 controls, are [`Key::Other`].
    #[must_use]
    pub fn from_char(c: char) -> Self {
        match c {
            '\r' | '\n' => Self::Enter,
            '\t' => Self::Tab,
            '\u{8}' | '\u{7f}' => Self::Backspace,
            '\u{1b}' => Self::Escape,
            '\u{1}'..='\u{1a}' => Self::Ctrl(char::from(b'a' + (c as u8 - 1))),
            c if c.is_control() => Self::Other,
            c => Self::Char(c),
        }
    }

    /// A key as `catnip.toml` names it: one character (`"e"`), a name
    /// (`"Tab"`, `"Space"`, `"PageDown"`), or `"F1"` to `"F12"`. Names
    /// ignore case.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let mut chars = name.chars();
        if let (Some(c), None) = (chars.next(), chars.next()) {
            return (!c.is_control() && c != ' ').then_some(Self::Char(c));
        }
        if let Some(&(_, key)) = NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
            return Some(key);
        }
        let number = name.strip_prefix(['F', 'f'])?;
        match number.parse::<u8>() {
            Ok(n @ 1..=12) if !number.starts_with('0') => Some(Self::Function(n)),
            _ => None,
        }
    }

    /// The name shown in hints: `E`, `Tab`, `F12`.
    #[must_use]
    pub fn name(self) -> String {
        match self {
            Self::Char(' ') => "Space".into(),
            Self::Char(c) => c.to_uppercase().collect(),
            Self::Function(n) => format!("F{n}"),
            Self::Ctrl(c) => format!("Ctrl+{}", c.to_ascii_uppercase()),
            Self::CtrlLeft => "Ctrl+Left".into(),
            Self::CtrlRight => "Ctrl+Right".into(),
            Self::Escape => "Esc".into(),
            Self::Other => "?".into(),
            key => NAMES.iter().find(|&&(_, k)| k == key).map_or("?", |(n, _)| n).into(),
        }
    }

    /// Whether pressing `pressed` triggers this binding. Letters match in
    /// either case, so Caps Lock never disables a binding.
    #[must_use]
    pub fn matches(self, pressed: Self) -> bool {
        match (self, pressed) {
            (Self::Char(a), Self::Char(b)) => a == b || (a.is_ascii() && a.eq_ignore_ascii_case(&b)),
            (a, b) => a == b,
        }
    }

    /// Keys that move around and back out; they cannot be rebound.
    #[must_use]
    pub fn is_navigation(self) -> bool {
        matches!(
            self,
            Self::Up
                | Self::Down
                | Self::Left
                | Self::Right
                | Self::Home
                | Self::End
                | Self::PageUp
                | Self::PageDown
                | Self::Escape
        )
    }
}

/// What a bound key does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Boot the selected entry.
    Boot,
    /// Edit the command line.
    Edit,
    /// Open the selected entry's snapshots (M6).
    Snapshots,
    /// Make the selected entry the default (M7).
    SetDefault,
    /// Open the log.
    Log,
    /// The help overlay.
    Help,
    /// The list of problems found in the configuration and entries.
    Problems,
}

impl Action {
    /// Every action, with its name in `[keys]`.
    pub const ALL: &[(&str, Action)] = &[
        ("boot", Action::Boot),
        ("edit", Action::Edit),
        ("snapshots", Action::Snapshots),
        ("set_default", Action::SetDefault),
        ("log", Action::Log),
        ("help", Action::Help),
        ("problems", Action::Problems),
    ];

    /// The verb shown in hints.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Edit => "edit",
            Self::Snapshots => "snapshots",
            Self::SetDefault => "set default",
            Self::Log => "log",
            Self::Help => "help",
            Self::Problems => "problems",
        }
    }
}

/// The keys bound to each action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bindings {
    keys: Vec<(Action, Vec<Key>)>,
}

impl Default for Bindings {
    fn default() -> Self {
        let c = Key::Char;
        Self {
            keys: vec![
                (Action::Boot, vec![Key::Enter]),
                (Action::Edit, vec![c('e')]),
                (Action::Snapshots, vec![c('s'), Key::Tab]),
                (Action::SetDefault, vec![c('d')]),
                (Action::Log, vec![c('l'), Key::Function(12)]),
                (Action::Help, vec![Key::Function(1), c('h')]),
                (Action::Problems, vec![c('p')]),
            ],
        }
    }
}

impl Bindings {
    /// The action `pressed` triggers, if any.
    #[must_use]
    pub fn action(&self, pressed: Key) -> Option<Action> {
        self.keys.iter().find(|(_, keys)| keys.iter().any(|k| k.matches(pressed))).map(|&(action, _)| action)
    }

    /// The keys bound to `action`, first one first.
    #[must_use]
    pub fn keys(&self, action: Action) -> &[Key] {
        self.keys.iter().find(|(a, _)| *a == action).map_or(&[], |(_, keys)| keys)
    }

    /// Binds `action` to exactly `keys`, replacing its defaults.
    pub fn set(&mut self, action: Action, keys: Vec<Key>) {
        match self.keys.iter_mut().find(|(a, _)| *a == action) {
            Some((_, old)) => *old = keys,
            None => self.keys.push((action, keys)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names() {
        assert_eq!(Key::parse("e"), Some(Key::Char('e')));
        assert_eq!(Key::parse("É"), Some(Key::Char('É')));
        assert_eq!(Key::parse("Tab"), Some(Key::Tab));
        assert_eq!(Key::parse("tab"), Some(Key::Tab));
        assert_eq!(Key::parse("SPACE"), Some(Key::Char(' ')));
        assert_eq!(Key::parse("pgdn"), Some(Key::PageDown));
        assert_eq!(Key::parse("F12"), Some(Key::Function(12)));
        assert_eq!(Key::parse("f1"), Some(Key::Function(1)));
        for bad in ["", " ", "F0", "F13", "F01", "Ctrl+E", "\u{7}", "Tabs"] {
            assert_eq!(Key::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn names_round_trip() {
        for key in [Key::Char('e'), Key::Char(' '), Key::Tab, Key::Function(12), Key::Escape, Key::PageDown, Key::Enter]
        {
            assert!(Key::parse(&key.name()).is_some_and(|k| k.matches(key)), "{key:?}");
        }
        assert_eq!(Key::Char('l').name(), "L");
    }

    #[test]
    fn firmware_characters() {
        assert_eq!(Key::from_char('\r'), Key::Enter);
        assert_eq!(Key::from_char('\n'), Key::Enter);
        assert_eq!(Key::from_char('\t'), Key::Tab);
        assert_eq!(Key::from_char('\u{8}'), Key::Backspace);
        assert_eq!(Key::from_char('\u{7f}'), Key::Backspace);
        assert_eq!(Key::from_char('\u{1b}'), Key::Escape);
        assert_eq!(Key::from_char('\u{1}'), Key::Ctrl('a'));
        assert_eq!(Key::from_char('\u{13}'), Key::Ctrl('s'));
        assert_eq!(Key::from_char('\u{1a}'), Key::Ctrl('z'));
        assert_eq!(Key::from_char('\0'), Key::Other);
        assert_eq!(Key::from_char('\u{9b}'), Key::Other);
        assert_eq!(Key::from_char('e'), Key::Char('e'));
        assert_eq!(Key::from_char(' '), Key::Char(' '));
        assert_eq!(Key::Ctrl('s').name(), "Ctrl+S");
        assert_eq!(Key::CtrlLeft.name(), "Ctrl+Left");
        // Ctrl keys are not letters: Ctrl+E never triggers `e`.
        assert!(!Key::Char('e').matches(Key::Ctrl('e')));
        assert_eq!(Bindings::default().action(Key::Ctrl('e')), None);
    }

    #[test]
    fn letters_ignore_case() {
        assert!(Key::Char('l').matches(Key::Char('L')));
        assert!(Key::Char('L').matches(Key::Char('l')));
        assert!(!Key::Char('l').matches(Key::Char('k')));
        assert!(!Key::Char('1').matches(Key::Char('!')));
    }

    #[test]
    fn default_bindings() {
        let b = Bindings::default();
        assert_eq!(b.action(Key::Enter), Some(Action::Boot));
        assert_eq!(b.action(Key::Char('L')), Some(Action::Log));
        assert_eq!(b.action(Key::Function(12)), Some(Action::Log));
        assert_eq!(b.action(Key::Tab), Some(Action::Snapshots));
        assert_eq!(b.action(Key::Down), None);
        assert_eq!(b.keys(Action::Log), [Key::Char('l'), Key::Function(12)]);
    }

    #[test]
    fn rebinding_replaces() {
        let mut b = Bindings::default();
        b.set(Action::Log, vec![Key::Char('x')]);
        assert_eq!(b.action(Key::Char('l')), None);
        assert_eq!(b.action(Key::Char('X')), Some(Action::Log));
    }
}
