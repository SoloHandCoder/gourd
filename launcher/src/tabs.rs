//! What the launcher and the server tell each other about tabs of plugins. See `plugins/launcher.rs` of the server.
use serde::{Deserialize, Serialize};
use std::hash::{BuildHasher, RandomState};

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Widget {
    Title(String),
    Text(String),
    Line,
    Button { id: String, label: String },
    Field { id: String, label: String, value: String },
    Switch { id: String, label: String, on: bool },
    Choice { id: String, label: String, options: Vec<String>, value: String },
    Bar { label: String, part: f32 },
    Table { head: Vec<String>, rows: Vec<Vec<String>> },
    Row(Vec<Widget>),
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Input {
    pub used: Option<String>,
    pub values: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct View {
    /// Those of a newer server that this launcher doesn't know are left out.
    #[serde(deserialize_with = "known")]
    pub widgets: Vec<Widget>,
    #[serde(default)]
    pub error: Option<String>,
}
fn known<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Widget>, D::Error> {
    let all = Vec::<serde_json::Value>::deserialize(d)?;
    Ok(all.into_iter().filter_map(|w| serde_json::from_value(w).ok()).collect())
}

/// A plugin that runs.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Running {
    pub name: String,
    pub version: String,
    pub file: String,
    pub tabs: Vec<(u32, String)>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Order<'a> {
    Show { plugin: &'a str, tab: u32, input: &'a Input },
}
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum News {
    Plugins(Vec<Running>),
    Tab { plugin: String, tab: u32, view: View },
}

/// A word nobody can guess. The standard library gets the start for it from the system.
pub fn secret() -> String {
    (0..4).map(|i| format!("{:016x}", RandomState::new().hash_one(i))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_things_are_left_out() {
        let news =
            r#"{"tab":{"plugin":"A","tab":3,"view":{"widgets":[{"title":"Hi"},{"hologram":{"x":1}},"line",{"row":[{"text":"a"}]}],"error":null}}}"#;
        let News::Tab { view, .. } = serde_json::from_str(news).unwrap() else { panic!() };
        assert_eq!(view.widgets, [Widget::Title("Hi".into()), Widget::Line, Widget::Row(vec![Widget::Text("a".into())])]);
    }
    #[test]
    fn secrets_differ() {
        assert!(secret().len() == 64 && secret() != secret());
    }
}
