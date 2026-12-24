//! Checks names of blocks, items and so on once, so typing mistakes show up in the log instead of doing nothing.
use crate::rt::{ask, mistake, request};
use gourd_plugin_types::{NameKind, Request};
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    static CHECKED: RefCell<HashMap<(NameKind, String), bool>> = RefCell::default();
    static STATES: RefCell<HashMap<u16, &'static str>> = RefCell::default();
    static MATCHES: RefCell<HashMap<(u16, String), bool>> = RefCell::default();
}

/// Is this a known name? Complains the first time if not.
#[track_caller]
pub(crate) fn check(kind: NameKind, name: &str) -> bool {
    let key = (kind, name.to_owned());
    if let Some(ok) = CHECKED.with_borrow(|c| c.get(&key).copied()) {
        return ok;
    }
    let r = request::<()>(&Request::CheckName(kind, name.into()));
    let ok = r.is_ok();
    if let Err(e) = r {
        mistake(&e);
    }
    CHECKED.with_borrow_mut(|c| c.insert(key, ok));
    ok
}

/// Full text of a block state.
pub(crate) fn state(id: u16) -> &'static str {
    STATES.with_borrow_mut(|s| *s.entry(id).or_insert_with(|| Box::leak(ask::<String>(Request::StateName(id)).into_boxed_str())))
}

#[track_caller]
pub(crate) fn state_matches(id: u16, pattern: &str) -> bool {
    let key = (id, pattern.to_owned());
    if let Some(m) = MATCHES.with_borrow(|m| m.get(&key).copied()) {
        return m;
    }
    let m = ask(Request::StateMatches(id, pattern.into()));
    MATCHES.with_borrow_mut(|c| {
        if c.len() > 10_000 {
            c.clear();
        }
        c.insert(key, m)
    });
    m
}

/// All names of a kind, for example to pick a random block: `names(NameKind::Block)`.
pub fn names(kind: NameKind) -> Vec<String> {
    ask(Request::Names(kind))
}
/// Names of a game registry in the order of their numbers, as packets use them: `registry("item")`, `"block"`,
/// `"entity_type"`, `"sound_event"`, ... Empty if there is no such registry.
pub fn registry(name: &str) -> Vec<String> {
    crate::rt::io_as(&gourd_plugin_types::Io::Registry(name)).unwrap_or_default()
}
/// What is in a tag, in the order of the numbers: `tag("item", "planks")`. `registry("tag/item")` gives the names of all tags
/// of items.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() {
/// for wood in tag("block", "logs") {
///     log!("{wood} is a log");
/// }
/// # }
/// ```
pub fn tag(registry: &str, name: &str) -> Vec<String> {
    self::registry(&format!("tag/{registry}/{name}"))
}
/// Every state of every block, such as `oak_log[axis=y]`, in the order of the numbers that chunk packets use.
pub fn block_states() -> Vec<String> {
    crate::rt::io_as(&gourd_plugin_types::Io::BlockStates).unwrap_or_default()
}
/// The English texts of the game by their key, for texts that a client would translate itself: `multiplayer.player.joined` is
/// `%s joined the game`.
pub fn english_texts() -> std::collections::HashMap<String, String> {
    let all: Vec<(String, String)> = crate::rt::io_as(&gourd_plugin_types::Io::Texts).unwrap_or_default();
    all.into_iter().collect()
}
