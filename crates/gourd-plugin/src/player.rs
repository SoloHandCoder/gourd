use crate::rt::{act, ask};
use crate::{Block, Container, Entity, Hit, Item, Sign, Sound, Ticks};
use gourd_plugin_types::{Audience, ContainerRef, GameMode, ItemData, PlayerChange, PlayerInfo, Request, Slot, UiChange};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::fmt::Display;

/// Someone on the server.
///
/// A small handle you can copy and keep, also in a `HashMap` or saved data; it still works after the player left and came
/// back. While they are away, changes do nothing.
///
/// Everything an [`Entity`] can do works on players too: [`teleport`](Entity::teleport), [`position`](Entity::position),
/// [`heal`](Entity::heal), [`effect`](Entity::effect), ...
///
/// All text can use colour codes: `&a` green, `&c` red, `&e` yellow, `&b` aqua, `&6` gold, `&7` gray, `&f` white,
/// `&l` bold, `&o` italic, `&n` underlined, `&r` back to normal, `&#ff8800` any colour.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Player(pub(crate) Entity);

impl std::ops::Deref for Player {
    type Target = Entity;
    fn deref(&self) -> &Entity {
        &self.0
    }
}
/// The name.
impl Display for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.name())
    }
}
impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "Player({:032x})", self.0.0.uuid)
    }
}
impl From<&Player> for Player {
    fn from(p: &Player) -> Self {
        *p
    }
}

/// Everyone online.
pub fn players() -> Vec<Player> {
    ask::<Vec<_>>(Request::Players).into_iter().map(crate::rt::player_of).collect()
}
/// Finds an online player by name; upper and lower case don't matter.
pub fn find_player(name: &str) -> Option<Player> {
    ask::<Option<_>>(Request::FindPlayer(name.into())).map(crate::rt::player_of)
}

impl Player {
    /// Sends bytes to a mod of the client on a channel such as `"mymod:hello"`. Clients without the mod ignore it. How the
    /// content is written is up to the mod, see [`PacketWriter`](crate::PacketWriter).
    #[track_caller]
    pub fn send_payload(&self, channel: &str, data: &[u8]) {
        act(Request::SendPayload(self.0.0, channel.into(), data.into()));
    }
    /// Did the client say that it listens to this channel? Usually true from the start for mods that use it.
    pub fn has_channel(&self, channel: &str) -> bool {
        ask::<Vec<String>>(Request::PlayerChannels(self.0.0)).iter().any(|c| c == channel)
    }
    /// What the client calls itself: `vanilla`, `fabric`, ... It could lie.
    pub fn brand(&self) -> String {
        ask(Request::PlayerBrand(self.0.0))
    }
    #[track_caller]
    fn set(&self, c: PlayerChange) {
        act(Request::ChangePlayer(self.0.0, c));
    }
    #[track_caller]
    fn ui(&self, c: UiChange) {
        act(Request::Ui(self.0.0, c));
    }
    fn stats(&self) -> PlayerInfo {
        ask(Request::Player(self.0.0))
    }

    /// The account name. Also works after they left.
    pub fn name(&self) -> String {
        ask::<Option<String>>(Request::PlayerName(self.0.0.uuid)).unwrap_or_default()
    }
    /// The account id, 32 hexadecimal digits.
    pub fn uuid(&self) -> String {
        format!("{:032x}", self.0.0.uuid)
    }
    pub fn is_online(&self) -> bool {
        self.exists()
    }

    // ---- text ----

    /// Sends a chat message only they see.
    pub fn message(&self, text: impl Display) {
        self.ui(UiChange::Message(text.to_string()));
    }
    /// Shows text above the hotbar for two seconds.
    pub fn action_bar(&self, text: impl Display) {
        self.ui(UiChange::ActionBar(text.to_string()));
    }
    /// Shows big text in the middle of the screen, with a smaller line below. Either can be `""`.
    pub fn title(&self, title: impl Display, subtitle: impl Display) {
        self.title_for(title, subtitle, crate::seconds(3.5));
    }
    /// Like [`title`](Self::title), and chooses how long it stays.
    pub fn title_for(&self, title: impl Display, subtitle: impl Display, stay: Ticks) {
        self.ui(UiChange::Title { title: title.to_string(), subtitle: subtitle.to_string(), fade_in: 10, stay: stay.0, fade_out: 20 });
    }
    pub fn clear_title(&self) {
        self.ui(UiChange::ClearTitle);
    }
    /// Shows a scoreboard at the right side of the screen, or updates it. At most 15 lines.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player, coins: i32) {
    /// player.sidebar("&6&lMy Server", [format!("&7Coins: &e{coins}"), "".into(), "&bexample.com".into()]);
    /// # }
    /// ```
    pub fn sidebar<T: Display>(&self, title: impl Display, lines: impl IntoIterator<Item = T>) {
        self.ui(UiChange::Sidebar { title: title.to_string(), lines: lines.into_iter().map(|l| l.to_string()).collect() });
    }
    pub fn clear_sidebar(&self) {
        self.ui(UiChange::ClearSidebar);
    }
    /// Text above and below the player list (Tab key). Use `\n` for more lines.
    pub fn tab_list(&self, header: impl Display, footer: impl Display) {
        self.ui(UiChange::TabHeader { header: header.to_string(), footer: footer.to_string() });
    }
    /// Changes the name everyone sees in the player list. `""` resets it.
    pub fn set_tab_name(&self, name: impl Display) {
        self.ui(UiChange::TabName(Some(name.to_string()).filter(|n| !n.is_empty())));
    }

    /// Plays a sound only they hear.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// player.sound("entity.player.levelup");
    /// player.sound(sound("block.note_block.pling").pitch(2.0));
    /// # }
    /// ```
    #[track_caller]
    pub fn sound(&self, sound: impl Into<Sound>) {
        let s = sound.into();
        act(Request::Sound { to: Audience::Player(self.0.0), name: s.name, volume: s.volume, pitch: s.pitch });
    }
    /// Shows particles only they see.
    #[track_caller]
    pub fn particles(&self, at: impl Into<crate::Pos>, what: impl Into<crate::Particles>) {
        act(Request::Particle(Audience::Player(self.0.0), self.world().0, at.into(), what.into().0));
    }

    // ---- state ----

    pub fn gamemode(&self) -> GameMode {
        self.stats().gamemode
    }
    pub fn set_gamemode(&self, mode: GameMode) {
        self.set(PlayerChange::Gamemode(mode));
    }
    /// 0 to 20.
    pub fn food(&self) -> i32 {
        self.stats().food
    }
    pub fn set_food(&self, food: i32) {
        self.set(PlayerChange::Food(food));
    }
    /// Hidden food reserve that is used up before the visible one.
    pub fn saturation(&self) -> f32 {
        self.stats().saturation
    }
    pub fn set_saturation(&self, v: f32) {
        self.set(PlayerChange::Saturation(v));
    }
    /// Full health and food, no effects.
    pub fn restore(&self) {
        self.set_health(self.max_health());
        self.set_food(20);
        self.set_saturation(5.0);
        self.clear_effects();
    }
    pub fn level(&self) -> i32 {
        self.stats().xp_level
    }
    pub fn set_level(&self, level: i32) {
        self.set(PlayerChange::XpLevel(level));
    }
    /// How full the experience bar is, 0.0 to 1.0.
    pub fn xp_progress(&self) -> f32 {
        self.stats().xp_progress
    }
    pub fn set_xp_progress(&self, p: f32) {
        self.set(PlayerChange::XpProgress(p));
    }
    /// Gives experience points.
    pub fn add_xp(&self, points: i32) {
        self.set(PlayerChange::AddXp(points));
    }
    pub fn is_sneaking(&self) -> bool {
        self.stats().sneaking
    }
    pub fn is_sprinting(&self) -> bool {
        self.stats().sprinting
    }
    pub fn is_flying(&self) -> bool {
        self.stats().flying
    }
    /// On the death screen?
    pub fn is_dead(&self) -> bool {
        self.stats().dead
    }
    /// Whose eyes they look through as a spectator, after clicking someone. `None` if it's their own.
    pub fn spectating(&self) -> Option<Entity> {
        ask::<Option<_>>(Request::Spectating(self.0.0)).map(Entity)
    }
    pub fn can_fly(&self) -> bool {
        self.stats().can_fly
    }
    /// Lets them fly by double-tapping jump, also in survival.
    pub fn allow_flight(&self, on: bool) {
        self.set(PlayerChange::AllowFlight(on));
    }
    /// Starts or stops flying right now.
    pub fn set_flying(&self, on: bool) {
        self.set(PlayerChange::Flying(on));
    }
    /// 1.0 is normal, 2.0 twice as fast.
    pub fn set_walk_speed(&self, times: f32) {
        self.set(PlayerChange::WalkSpeed(times));
    }
    /// 1.0 is normal, 2.0 twice as fast.
    pub fn set_fly_speed(&self, times: f32) {
        self.set(PlayerChange::FlySpeed(times));
    }
    pub fn walk_speed(&self) -> f32 {
        self.stats().walk_speed
    }
    pub fn fly_speed(&self) -> f32 {
        self.stats().fly_speed
    }
    /// Latency in milliseconds.
    pub fn ping(&self) -> i32 {
        self.stats().ping
    }
    /// Language of their game, such as `en_us`.
    pub fn language(&self) -> String {
        self.stats().language
    }
    /// Internet address without the port.
    pub fn address(&self) -> String {
        self.stats().address
    }
    /// Disconnects them.
    pub fn kick(&self, reason: impl Display) {
        self.set(PlayerChange::Kick(reason.to_string()));
    }
    /// Presses the respawn button for them.
    pub fn respawn(&self) {
        self.set(PlayerChange::Respawn);
    }
    /// Runs a command as this player, with their rights. No slash needed.
    pub fn run_command(&self, command: impl Display) {
        act(Request::RunCommand(Some(self.0.0), command.to_string()));
    }

    /// Has this player been here before today's visit? `false` for somebody who joined for the first time.
    pub fn played_before(&self) -> bool {
        ask(Request::PlayedBefore(self.0.0))
    }

    // ---- who sees whom ----

    fn hidden(&self, from: Option<Player>, hide: bool) {
        act(Request::HidePlayer { player: self.0.0, from: from.map(|p| p.0.0), hide });
    }
    /// Hides them from everyone, also from those who join later: they vanish from the world, the player list and Tab
    /// suggestions. It lasts until [`show`](Self::show), until they leave or until your plugin stops.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.command("vanish", |ctx| {
    ///     let me = ctx.player()?;
    ///     me.hide();
    ///     players().iter().filter(|p| p.is_op()).for_each(|p| me.show_to(p));
    ///     Ok(())
    /// }).op();
    /// # }
    /// ```
    pub fn hide(&self) {
        self.hidden(None, true);
    }
    /// Shows them to everyone again. If another plugin hides them too, they stay hidden.
    pub fn show(&self) {
        self.hidden(None, false);
    }
    /// Hides them from one other player.
    pub fn hide_from(&self, viewer: impl Into<Player>) {
        self.hidden(Some(viewer.into()), true);
    }
    /// Shows them to one other player, also while they are hidden from everyone else.
    pub fn show_to(&self, viewer: impl Into<Player>) {
        self.hidden(Some(viewer.into()), false);
    }
    /// `false` if a plugin hides the other one from this player. Walls and distance don't matter.
    pub fn can_see(&self, other: impl Into<Player>) -> bool {
        ask(Request::CanSee(self.0.0, other.into().0.0))
    }

    // ---- rights ----

    pub fn is_op(&self) -> bool {
        self.op_level() > 0
    }
    /// 0 for normal players, up to 4 for full operators.
    pub fn op_level(&self) -> i32 {
        self.stats().op_level
    }
    /// Operators have every permission. Others have those listed in `plugins/permissions.toml` or given with
    /// [`grant`](Self::grant). `shop.*` includes `shop.use`.
    pub fn has_permission(&self, permission: &str) -> bool {
        ask(Request::HasPermission(self.0.0, permission.into()))
    }
    /// Gives a permission for good.
    pub fn grant(&self, permission: &str) {
        self.set(PlayerChange::Permission(permission.into(), true));
    }
    /// Takes back a permission given with [`grant`](Self::grant).
    pub fn revoke(&self, permission: &str) {
        self.set(PlayerChange::Permission(permission.into(), false));
    }

    // ---- items ----

    /// Puts an item in the inventory; what doesn't fit drops at their feet.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// player.give("bread");
    /// player.give(("arrow", 64));
    /// player.give(item("diamond_sword").name("&bFrostbite").enchant("sharpness", 5));
    /// # }
    /// ```
    #[track_caller]
    pub fn give(&self, item: impl Into<Item>) {
        act(Request::Give(self.0.0, item.into().0));
    }
    /// The item in the main hand; [empty](Item::is_empty) if there is none.
    pub fn held_item(&self) -> Item {
        self.item(Slot::Hand)
    }
    #[track_caller]
    pub fn set_held_item(&self, item: impl Into<Item>) {
        self.set_item(Slot::Hand, item);
    }
    #[track_caller]
    pub fn item(&self, slot: Slot) -> Item {
        Item(ask::<ItemData>(Request::GetSlot(self.0.0, slot)))
    }
    /// Replaces what is in a slot.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// player.set_item(Slot::Helmet, "golden_helmet");
    /// player.set_item(Slot::Hotbar(8), item("compass").name("&aMenu"));
    /// # }
    /// ```
    #[track_caller]
    pub fn set_item(&self, slot: Slot, item: impl Into<Item>) {
        act(Request::SetSlot(self.0.0, slot, item.into().0));
    }
    /// Everything they carry and wear, without empty slots.
    pub fn items(&self) -> Vec<(Slot, Item)> {
        ask::<Vec<(Slot, ItemData)>>(Request::Inventory(self.0.0)).into_iter().map(|(s, i)| (s, Item(i))).collect()
    }
    /// How many they have. Takes a name, a `#tag` like `#logs`, or an [`Item`] with a [tag](Item::tag).
    #[track_caller]
    pub fn count(&self, what: impl Into<ItemMatch>) -> i32 {
        let what = what.into();
        self.items().iter().filter(|(_, i)| what.matches(i)).map(|(_, i)| i.amount()).sum()
    }
    #[track_caller]
    pub fn has(&self, what: impl Into<ItemMatch>, amount: i32) -> bool {
        self.count(what) >= amount
    }
    /// Takes items away. If they don't have enough, takes nothing and returns `false`.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// if player.take("emerald", 5) {
    ///     player.give("diamond");
    /// } else {
    ///     player.message("&cYou need 5 emeralds.");
    /// }
    /// # }
    /// ```
    #[track_caller]
    pub fn take(&self, what: impl Into<ItemMatch>, amount: i32) -> bool {
        let what = what.into();
        let found: Vec<_> = self.items().into_iter().filter(|(_, i)| what.matches(i)).collect();
        if amount < 0 || found.iter().map(|(_, i)| i.amount()).sum::<i32>() < amount {
            return false;
        }
        let mut left = amount;
        for (slot, item) in found {
            let n = item.amount().min(left);
            if n == 0 {
                break;
            }
            left -= n;
            let rest = item.amount() - n;
            self.set_item(slot, if rest == 0 { Item::empty() } else { item.count(rest) });
        }
        true
    }
    /// Removes everything, armour included.
    pub fn clear_inventory(&self) {
        act(Request::ClearInventory(self.0.0));
    }
    /// The selected hotbar slot, 0 to 8.
    pub fn hotbar_slot(&self) -> u8 {
        self.stats().hotbar_slot
    }
    pub fn set_hotbar_slot(&self, slot: u8) {
        self.set(PlayerChange::HotbarSlot(slot));
    }
    /// Closes any open window.
    pub fn close_menu(&self) {
        act(Request::CloseMenu(self.0.0));
    }

    /// Their ender chest.
    pub fn ender_chest(&self) -> Container {
        Container(ContainerRef::Ender(self.0.0))
    }
    /// The chest, furnace or other container they have open right now.
    pub fn opened_container(&self) -> Option<Container> {
        ask::<Option<_>>(Request::OpenedContainer(self.0.0)).map(Container)
    }
    /// Opens a container for them, from any distance. Everything they take or put in is real.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(server: &mut Setup) {
    /// server.command("ec", |ctx| {
    ///     let me = ctx.player()?;
    ///     me.open_container(me.ender_chest());
    ///     Ok(())
    /// });
    /// # }
    /// ```
    #[track_caller]
    pub fn open_container(&self, container: Container) {
        act(Request::ShowContainer(self.0.0, container.0));
    }
    /// Lets them write on a sign near them. What they wrote arrives in [`on_sign_edit`](crate::Setup::on_sign_edit).
    #[track_caller]
    pub fn edit_sign(&self, sign: &Sign) {
        act(Request::EditSign(self.0.0, sign.block.pos, sign.front));
    }

    // ---- looking ----

    /// The block they look at, up to `distance` blocks away.
    pub fn target_block(&self, distance: f64) -> Option<Block> {
        self.look(distance, false)?.block
    }
    /// The entity they look at, up to `distance` blocks away and not behind a block.
    pub fn target_entity(&self, distance: f64) -> Option<Entity> {
        self.look(distance, true)?.entity
    }
    /// What the line from their eyes hits first.
    pub fn look(&self, distance: f64, entities: bool) -> Option<Hit> {
        crate::world::raycast(self.world(), self.eye_position(), self.look_direction(), distance, entities, Some(self.0))
    }

    // ---- saved data ----

    /// Saves something for this player, also across restarts. Every plugin has its own data.
    ///
    /// Anything made with [`#[data]`](macro@crate::data) works, as do numbers, text, lists, maps and [`Location`](crate::Location).
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// let coins: i32 = player.load("coins").unwrap_or(0);
    /// player.save("coins", &(coins + 10));
    /// # }
    /// ```
    #[track_caller]
    pub fn save<T: Serialize + ?Sized>(&self, key: &str, value: &T) {
        act(Request::Save(Some(self.0.0.uuid), key.into(), Some(crate::rt::to_json(value))));
    }
    /// Loads something saved with [`save`](Self::save); `None` if there is nothing.
    #[track_caller]
    pub fn load<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        crate::storage::parse(key, ask(Request::Load(Some(self.0.0.uuid), key.into())))
    }
    pub fn delete(&self, key: &str) {
        act(Request::Save(Some(self.0.0.uuid), key.into(), None));
    }
    /// Starts a cooldown and returns `true`, or returns `false` if it is still running.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(player: Player) {
    /// if player.cooldown("fireball", seconds(5)) {
    ///     player.world().sound(player, "entity.blaze.shoot");
    /// } else {
    ///     player.action_bar("&cNot ready yet");
    /// }
    /// # }
    /// ```
    pub fn cooldown(&self, name: &str, time: Ticks) -> bool {
        crate::util::cooldown(*self, name, time)
    }
}

/// Which items [`Player::count`], [`has`](Player::has) and [`take`](Player::take) look for.
pub struct ItemMatch {
    pattern: String,
    tag: Option<String>,
}
impl ItemMatch {
    #[track_caller]
    pub(crate) fn matches(&self, i: &Item) -> bool {
        match &self.tag {
            Some(t) => i.has_tag(t),
            None => i.is(&self.pattern),
        }
    }
}
impl From<&str> for ItemMatch {
    fn from(s: &str) -> Self {
        Self { pattern: s.into(), tag: None }
    }
}
impl From<&String> for ItemMatch {
    fn from(s: &String) -> Self {
        s.as_str().into()
    }
}
/// Matches the [tag](Item::tag) if there is one, else the kind of item.
impl From<&Item> for ItemMatch {
    fn from(i: &Item) -> Self {
        Self { pattern: i.kind().into(), tag: i.0.tag.clone() }
    }
}
impl From<Item> for ItemMatch {
    fn from(i: Item) -> Self {
        (&i).into()
    }
}
