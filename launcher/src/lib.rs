//! Installs, updates and runs the Gourd server. The window and the terminal are two faces of the same steps.
pub mod config;
pub mod install;
pub mod plugins;
pub mod process;
pub mod release;
pub mod server;
pub mod settings;
pub mod tabs;
pub mod terminal;
pub mod upgrade;
pub mod usage;
pub mod window;

/// An error and its causes as sentences for the user.
pub fn plain(e: &anyhow::Error) -> String {
    e.chain().map(ToString::to_string).collect::<Vec<_>>().join(" ")
}
