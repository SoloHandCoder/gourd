//! Rain and thunder. TODO(survival)
use crate::server::Server;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weather {
    Clear,
    Rain,
    Thunder,
}
/// Changes the weather, for a number of ticks or a random time.
pub fn set(_s: &mut Server, _kind: Weather, _ticks: Option<i32>) {}
