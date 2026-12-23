//! Plugin host. TODO(plugins)
use crate::events::Event;
use crate::server::Server;

#[derive(Default)]
pub struct Plugins {}

pub fn load_all(_s: &mut Server) {}
pub fn unload_all(_s: &mut Server) {}
pub fn tick(_s: &mut Server) {}
pub fn fire(_s: &mut Server, _e: &mut Event) {}
