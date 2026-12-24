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
/// Text that a client mod shows in the language of the player. `key` is the name of the text in the mod, and `fallback` is shown
/// to everyone whose client doesn't know it. Put `%s` into it where the [`arg`](Text::arg)s belong.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) {
/// player.message(format!("&c{}", translated("mymod.too_old", "Please install version %s of MyMod").arg("&l2.1")));
/// # }
/// ```
pub fn translated(key: &str, fallback: &str) -> Text {
    text(fallback).with("translate", key)
}
impl Text {
    /// Fills the next `%s` of a [`translated`] text. It may have colours and be a [`Text`] itself.
    pub fn arg(mut self, a: impl Display) -> Self {
        let with = self.extras.entry("with").or_insert_with(|| serde_json::json!([]));
        if let Some(l) = with.as_array_mut() {
            l.push(a.to_string().into());
        }
        self
    }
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
        // The marks of texts inside of this one are escaped, so that the first E001 is ours.
        let mut json = serde_json::Value::Object(self.extras.clone()).to_string();
        for c in ['\u{E000}', '\u{E001}', '\u{E002}', '\u{E003}'] {
            json = json.replace(c, &format!("\\u{:04x}", c as u32));
        }
        write!(f, "\u{E000}{json}\u{E001}{}\u{E002}", self.text)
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
