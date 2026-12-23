//! Data that survives restarts. It lives in `plugins/<name>/data.json`.
use crate::rt::{act, ask, from_json, mistake, request, to_json};
use gourd_plugin_types::Request;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Saves something for the whole server. For things that belong to a player use [`Player::save`](crate::Player::save).
/// ```no_run
/// # use gourd_plugin::*;
/// #[data]
/// struct Region {
///     name: String,
///     corners: (BlockPos, BlockPos),
/// }
///
/// fn add(region: Region) {
///     let mut all: Vec<Region> = load("regions").unwrap_or_default();
///     all.push(region);
///     save("regions", &all);
/// }
/// ```
#[track_caller]
pub fn save<T: Serialize + ?Sized>(key: &str, value: &T) {
    act(Request::Save(None, key.into(), Some(to_json(value))));
}
/// Loads something saved with [`save`]; `None` if there is nothing.
#[track_caller]
pub fn load<T: DeserializeOwned>(key: &str) -> Option<T> {
    parse(key, ask(Request::Load(None, key.into())))
}
pub fn delete(key: &str) {
    act(Request::Save(None, key.into(), None));
}
/// What [`Player::save`](crate::Player::save) stored under this key for every player, online or not, with their names. Good for
/// top lists.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(player: Player) {
/// let mut top: Vec<(String, i32)> = load_all_players("coins");
/// top.sort_by_key(|(_, coins)| -coins);
/// for (name, coins) in top.iter().take(10) {
///     player.message(format!("&e{name}: &f{coins}"));
/// }
/// # }
/// ```
#[track_caller]
pub fn load_all_players<T: DeserializeOwned>(key: &str) -> Vec<(String, T)> {
    let all: Vec<(u128, String, String)> = ask(Request::LoadAll(key.into()));
    all.into_iter().filter_map(|(_, name, json)| Some((name, parse(key, Some(json))?))).collect()
}

#[track_caller]
pub(crate) fn parse<T: DeserializeOwned>(key: &str, json: Option<String>) -> Option<T> {
    from_json(&json?).inspect_err(|e| mistake(&format!("the saved `{key}` has another form: {}", e.message()))).ok()
}

/// Sends something to every other plugin that listens with [`Setup::on_message`](crate::Setup::on_message).
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f(winner: Player) {
/// emit("round_over", &winner);
/// # }
/// ```
#[track_caller]
pub fn emit(name: &str, content: &(impl Serialize + ?Sized)) {
    act(Request::Emit(name.into(), to_json(content)));
}

/// Calls a service of another plugin and waits for the answer, see [`Setup::service`](crate::Setup::service).
#[track_caller]
pub fn call_service<T: DeserializeOwned>(name: &str, input: &(impl Serialize + ?Sized)) -> crate::Result<T> {
    let json: String = request(&Request::CallService(name.into(), to_json(input)))?;
    from_json(&json)
}
