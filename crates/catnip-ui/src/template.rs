//! Text templates in themes: `"{selected.title}  ·  {selected.subtitle}"`
//! (DESIGN.md, Theme engine, Values).
//!
//! A template is parsed once, when the theme loads, so a misspelt
//! variable is reported with the theme's other problems rather than drawn.
//! `{{` and `}}` stand for literal braces. What each variable depends on
//! decides when a widget showing it is redrawn.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// A value a template can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Var {
    SelectedTitle,
    SelectedSubtitle,
    /// The selected entry's OS id (`arch`), from os-release.
    SelectedOs,
    SelectedId,
    /// The entry the countdown boots.
    DefaultTitle,
    /// Seconds left on the countdown.
    Seconds,
    /// `HH:MM`, from the firmware clock.
    Time,
    /// `YYYY-MM-DD`, from the firmware clock.
    Date,
    EntriesCount,
    /// `on`, `off` or `unsupported`.
    SecureBoot,
    FirmwareVendor,
    CatnipVersion,
}

const VARS: &[(&str, Var)] = &[
    ("selected.title", Var::SelectedTitle),
    ("selected.subtitle", Var::SelectedSubtitle),
    ("selected.os", Var::SelectedOs),
    ("selected.id", Var::SelectedId),
    ("default.title", Var::DefaultTitle),
    ("seconds", Var::Seconds),
    ("time", Var::Time),
    ("date", Var::Date),
    ("entries.count", Var::EntriesCount),
    ("secureboot", Var::SecureBoot),
    ("firmware.vendor", Var::FirmwareVendor),
    ("catnip.version", Var::CatnipVersion),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Text(String),
    Var(Var),
}

/// What a template's text changes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Depends {
    pub selection: bool,
    pub countdown: bool,
    pub clock: bool,
}

impl Depends {
    /// Whether it ever changes once drawn.
    #[must_use]
    pub fn any(self) -> bool {
        self.selection || self.countdown || self.clock
    }
}

/// A parsed template.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Template {
    parts: Vec<Part>,
}

impl Template {
    /// Parses `text`. A misspelt variable or a lone brace is an error that
    /// names it; the caller reports it and uses [`Template::literal`].
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '{' if chars.peek() == Some(&'{') => {
                    chars.next();
                    literal.push('{');
                }
                '}' if chars.peek() == Some(&'}') => {
                    chars.next();
                    literal.push('}');
                }
                '{' => {
                    let mut name = String::new();
                    loop {
                        match chars.next() {
                            Some('}') => break,
                            Some(c) if name.len() < 64 => name.push(c),
                            Some(_) => return Err(format!("`{{{name}…` is not a variable")),
                            None => return Err(format!("`{{{name}` has no closing `}}` (write `{{{{` for a brace)")),
                        }
                    }
                    let name = name.trim();
                    let Some(&(_, var)) = VARS.iter().find(|(n, _)| *n == name) else {
                        let names: Vec<&str> = VARS.iter().map(|(n, _)| *n).collect();
                        let mut message = format!("unknown variable `{{{name}}}`");
                        match catnip_core::text::closest(name, names.iter().copied()) {
                            Some(near) => message.push_str(&format!("; did you mean `{{{near}}}`?")),
                            None => message.push_str(&format!("; there are {{{}}}", names.join("}, {"))),
                        }
                        return Err(message);
                    };
                    if !literal.is_empty() {
                        parts.push(Part::Text(core::mem::take(&mut literal)));
                    }
                    parts.push(Part::Var(var));
                }
                '}' => return Err("a lone `}` (write `}}` for a brace)".into()),
                c => literal.push(c),
            }
        }
        if !literal.is_empty() {
            parts.push(Part::Text(literal));
        }
        Ok(Self { parts })
    }

    /// Text shown as written, braces and all.
    #[must_use]
    pub fn literal(text: &str) -> Self {
        Self { parts: alloc::vec![Part::Text(text.into())] }
    }

    #[must_use]
    pub fn depends(&self) -> Depends {
        let mut d = Depends::default();
        for part in &self.parts {
            match part {
                Part::Var(Var::SelectedTitle | Var::SelectedSubtitle | Var::SelectedOs | Var::SelectedId) => {
                    d.selection = true;
                }
                Part::Var(Var::Seconds | Var::DefaultTitle) => d.countdown = true,
                Part::Var(Var::Time | Var::Date) => d.clock = true,
                _ => {}
            }
        }
        d
    }

    #[must_use]
    pub fn uses(&self, var: Var) -> bool {
        self.parts.contains(&Part::Var(var))
    }

    /// The text, with `value` giving each variable's.
    pub fn render(&self, mut value: impl FnMut(Var) -> String) -> String {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                Part::Var(var) => out.push_str(&value(*var)),
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    fn show(template: &Template) -> String {
        template.render(|var| match var {
            Var::SelectedTitle => "Arch Linux".into(),
            Var::Seconds => "5".into(),
            _ => "?".into(),
        })
    }

    #[test]
    fn variables_and_braces() {
        let t = Template::parse("{selected.title}  ·  {{ {seconds}s }}").unwrap();
        assert_eq!(show(&t), "Arch Linux  ·  { 5s }");
        assert_eq!(t.depends(), Depends { selection: true, countdown: true, clock: false });
        assert!(!Template::parse("Catnip {catnip.version}").unwrap().depends().any());
        assert!(Template::parse("{ time }").unwrap().depends().clock);
        assert_eq!(show(&Template::parse("").unwrap()), "");
    }

    #[test]
    fn mistakes_are_named() {
        assert_eq!(
            Template::parse("{selected.titel}").unwrap_err(),
            "unknown variable `{selected.titel}`; did you mean `{selected.title}`?"
        );
        assert!(Template::parse("{nothing.like.it.at.all}").unwrap_err().contains("there are {selected.title}"));
        assert!(Template::parse("{seconds").unwrap_err().contains("no closing"));
        assert!(Template::parse("a } b").unwrap_err().contains("lone `}`"));
        assert!(Template::parse(&alloc::format!("{{{}}}", "a".repeat(200))).unwrap_err().contains("is not a variable"));
        assert_eq!(show(&Template::literal("{seconds}")), "{seconds}".to_string());
    }
}
