use std::{path::Path, str::FromStr};

use ec4rs::property::{IndentSize, IndentStyle, TabWidth};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indent {
    Tabs,
    Spaces(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArgsStyle {
    Nixpkgs,
    OneLine,
}

impl FromStr for ArgsStyle {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "nixpkgs" => Ok(ArgsStyle::Nixpkgs),
            "oneline" => Ok(ArgsStyle::OneLine),
            other => Err(format!("unknown args style: {}", other)),
        }
    }
}

/// Formatter options. They are read from the `.editorconfig` that applies to
/// the file being formatted, see [`FormatterConfig::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatterConfig {
    /// `indent_style` / `indent_size` (falls back to `tab_width`).
    pub indent: Indent,
    /// `space-on-array-elements`: `[ 1 2 ]` instead of `[1 2]`.
    pub space_on_array_elements: bool,
    /// `max-inline-attrs`: an attrset with more entries than this is
    /// broken into multiple lines.
    pub max_inline_attrs: usize,
    /// `max-inline-list-items`: an array with more entries than this is broken into multiple lines
    pub max_inline_array_items: usize,
    /// `args-style` either `nixpkgs` or `one-line`
    pub args_style: ArgsStyle,
}

impl Default for FormatterConfig {
    fn default() -> Self {
        Self {
            indent: Indent::Spaces(2),
            space_on_array_elements: false,
            max_inline_attrs: 1,
            max_inline_array_items: 1,
            args_style: ArgsStyle::OneLine,
        }
    }
}

impl FormatterConfig {
    /// Reads the options for `file` from the `.editorconfig` files around it.
    /// Anything missing or invalid keeps its default.
    pub fn new(file: impl AsRef<Path>) -> Self {
        let mut config = Self::default();
        let Ok(props) = ec4rs::properties_of(file) else {
            return config;
        };

        let size = match props.get::<IndentSize>() {
            Ok(IndentSize::Value(n)) => Some(n),
            _ => match props.get::<TabWidth>() {
                Ok(TabWidth::Value(n)) => Some(n),
                _ => None,
            },
        };
        config.indent = match props.get::<IndentStyle>() {
            Ok(IndentStyle::Tabs) => Indent::Tabs,
            _ => match size {
                Some(n) if n > 0 => Indent::Spaces(n),
                _ => config.indent,
            },
        };

        custom(
            &props,
            "space-on-array-elements",
            &mut config.space_on_array_elements,
        );
        custom(&props, "max-inline-attrs", &mut config.max_inline_attrs);
        custom(
            &props,
            "max-inline-list-items",
            &mut config.max_inline_array_items,
        );
        custom(&props, "args-style", &mut config.args_style);

        config
    }
}

fn custom<T: FromStr>(props: &ec4rs::Properties, key: &str, target: &mut T) {
    let Some(raw) = props.get_raw_for_key(key).into_option() else {
        return;
    };
    match raw.parse() {
        Ok(value) => *target = value,
        Err(_) => eprintln!("warning: ignoring invalid value `{raw}` for `{key}` in .editorconfig"),
    }
}
