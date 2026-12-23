//! Chat text that can be clicked or hovered.
use std::fmt::{self, Display};

/// Text with a click action or a tooltip. Make one with [`text()`].
///
/// Put it into any message, also in the middle of one with `format!`:
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) {
/// let button = text("&a[Go home]").command("/home").hover("&7Click to teleport");
/// player.message(format!("&eIt's getting dark. {button}"));
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct Text {
    text: String,
    extras: serde_json::Map<String, serde_json::Value>,
}
/// Starts a clickable or hoverable [`Text`].
pub fn text(s: impl Display) -> Text {
    Text { text: s.to_string(), extras: Default::default() }
}
impl Text {
    fn with(mut self, key: &str, v: impl Display) -> Self {
        self.extras.insert(key.into(), v.to_string().into());
        self
    }
    /// Runs a command as the player who clicks.
    pub fn command(self, c: impl Display) -> Self {
        self.with("command", c)
    }
    /// Puts text in the chat box of the player who clicks.
    pub fn suggest(self, s: impl Display) -> Self {
        self.with("suggest", s)
    }
    /// Opens a web page (`https://...`).
    pub fn url(self, u: impl Display) -> Self {
        self.with("url", u)
    }
    /// Copies text to the clipboard.
    pub fn copy(self, s: impl Display) -> Self {
        self.with("copy", s)
    }
    /// Shows a tooltip. Use `\n` for more lines.
    pub fn hover(self, s: impl Display) -> Self {
        self.with("hover", s)
    }
}
impl Display for Text {
    // Private-use characters mark the part; the server strips them from anything players type.
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "\u{E000}{}\u{E001}{}\u{E002}", serde_json::Value::Object(self.extras.clone()), self.text)
    }
}

/// Shows text exactly as it is, without treating `&a` and friends as colours. Use it for things players typed.
pub fn plain(s: impl Display) -> String {
    let mut out = String::new();
    for c in s.to_string().chars() {
        if c == '&' || c == '§' {
            out.push('\u{E003}');
        }
        out.push(c);
    }
    out
}
