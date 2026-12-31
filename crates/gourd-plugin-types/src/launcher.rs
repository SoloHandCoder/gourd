//! What plugins show in a tab of the launcher.
use serde::{Deserialize, Serialize};

/// One thing in a tab. What can be used has an `id` that stays the same while the tab changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Widget {
    Title(String),
    Text(String),
    Line,
    Button {
        id: String,
        label: String,
    },
    Field {
        id: String,
        label: String,
        value: String,
    },
    Switch {
        id: String,
        label: String,
        on: bool,
    },
    Choice {
        id: String,
        label: String,
        options: Vec<String>,
        value: String,
    },
    /// From 0 to 1.
    Bar {
        label: String,
        part: f32,
    },
    Table {
        head: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    /// Next to each other.
    Row(Vec<Widget>),
}

/// What the owner does in a tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabInput {
    /// The button, switch or choice that was used just now.
    pub used: Option<String>,
    /// What is in the fields, switches and choices the owner changed, by id. A switch is "true" or "false".
    pub values: Vec<(String, String)>,
}

/// The content of a tab.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TabView {
    pub widgets: Vec<Widget>,
    pub error: Option<String>,
}
