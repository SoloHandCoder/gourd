//! Tabs in the launcher.
use crate::Result;
use gourd_plugin_types::{TabInput, TabView, Widget};
use std::collections::HashMap;
use std::fmt::Display;

/// What is in a tab of the launcher, see [`Setup::launcher_tab`](crate::Setup::launcher_tab). Everything appears in the order in
/// which you add it. Colours such as `&a` work in texts.
#[derive(Default)]
pub struct Tab {
    widgets: Vec<Widget>,
    used: Option<String>,
    values: HashMap<String, String>,
    /// The name of the current row, and how often each id was wanted.
    row: String,
    taken: HashMap<String, u32>,
}

impl Tab {
    /// A big heading.
    pub fn title(&mut self, text: impl Display) {
        self.widgets.push(Widget::Title(text.to_string()));
    }
    pub fn text(&mut self, text: impl Display) {
        self.widgets.push(Widget::Text(text.to_string()));
    }
    /// A thin line between two parts.
    pub fn line(&mut self) {
        self.widgets.push(Widget::Line);
    }
    /// True once, after the owner clicked it.
    #[must_use = "a button does nothing by itself; write `if tab.button(...) { ... }`"]
    pub fn button(&mut self, label: impl Display) -> bool {
        let (id, label) = self.id(label);
        let clicked = self.used.as_ref() == Some(&id);
        self.widgets.push(Widget::Button { id, label });
        clicked
    }
    /// A field to type into. Returns what is in it. After a click on a button `value` is in it again,
    /// unless the tab returned an error.
    pub fn field(&mut self, label: impl Display, value: impl Display) -> String {
        let (id, label) = self.id(label);
        let value = self.values.get(&id).cloned().unwrap_or_else(|| value.to_string());
        self.widgets.push(Widget::Field { id, label, value: value.clone() });
        value
    }
    /// On or off. Returns the new state when the owner changes it.
    #[must_use = "remember the new state, or the switch jumps back"]
    pub fn switch(&mut self, label: impl Display, on: bool) -> Option<bool> {
        let (id, label) = self.id(label);
        let new = self.changed(&id).map(|v| v == "true");
        self.widgets.push(Widget::Switch { id, label, on: new.unwrap_or(on) });
        new
    }
    /// One of several. Returns the new one when the owner changes it.
    #[must_use = "remember the new choice, or it jumps back"]
    pub fn choice(&mut self, label: impl Display, options: impl IntoIterator<Item = impl Display>, current: impl Display) -> Option<String> {
        let (id, label) = self.id(label);
        let options: Vec<String> = options.into_iter().map(|o| o.to_string()).collect();
        let new = self.changed(&id).filter(|v| options.contains(v));
        self.widgets.push(Widget::Choice { id, label, options, value: new.clone().unwrap_or_else(|| current.to_string()) });
        new
    }
    /// A bar that is filled from 0.0 to 1.0.
    pub fn bar(&mut self, label: impl Display, part: f64) {
        let part = if part.is_finite() { part.clamp(0.0, 1.0) as f32 } else { 0.0 };
        self.widgets.push(Widget::Bar { label: label.to_string(), part });
    }
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(tab: &mut Tab) {
    /// tab.table(["Player", "Coins"], load_all_players::<i32>("coins").into_iter().map(|(name, coins)| [name, coins.to_string()]));
    /// # }
    /// ```
    pub fn table<C: Display>(&mut self, head: impl IntoIterator<Item = impl Display>, rows: impl IntoIterator<Item = impl IntoIterator<Item = C>>) {
        let head = head.into_iter().map(|c| c.to_string()).collect();
        let rows = rows.into_iter().map(|r| r.into_iter().map(|c| c.to_string()).collect()).collect();
        self.widgets.push(Widget::Table { head, rows });
    }
    /// Things next to each other, with a name in front. The name must be different in every row, so that a click reaches the
    /// right one even if the list changes at that moment.
    /// ```no_run
    /// # use gourd_plugin::*;
    /// # fn f(tab: &mut Tab) {
    /// for player in players() {
    ///     tab.row(player.name(), |row| {
    ///         if row.button("Heal") {
    ///             player.heal(20);
    ///         }
    ///     });
    /// }
    /// # }
    /// ```
    pub fn row<R>(&mut self, name: impl Display, content: impl FnOnce(&mut Tab) -> R) -> R {
        let name = name.to_string();
        let before = std::mem::take(&mut self.widgets);
        let inner = format!("{}{name}\n", self.row);
        let outer = std::mem::replace(&mut self.row, inner);
        if !name.is_empty() {
            self.text(name);
        }
        let result = content(self);
        self.row = outer;
        let row = std::mem::replace(&mut self.widgets, before);
        self.widgets.push(Widget::Row(row));
        result
    }

    /// The label also is what makes it known, with a number if there are several.
    fn id(&mut self, label: impl Display) -> (String, String) {
        let label = label.to_string();
        let mut id = format!("{}{label}", self.row);
        let n = self.taken.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            id += &format!("\n#{n}");
        }
        (id, label)
    }
    fn changed(&self, id: &String) -> Option<String> {
        self.values.get(id).filter(|_| self.used.as_ref() == Some(id)).cloned()
    }
}

/// If something was used, the function runs twice: once to do it, and once to show how it is now.
pub(crate) fn show(f: &mut Box<dyn FnMut(&mut Tab) -> Result>, input: TabInput) -> TabView {
    let mut values: HashMap<String, String> = input.values.into_iter().collect();
    let mut error = None;
    if let Some(used) = input.used {
        let button = !values.contains_key(&used);
        let mut tab = Tab { used: Some(used.clone()), values: values.clone(), ..Default::default() };
        error = f(&mut tab).err().map(|e| e.message().to_owned());
        if !button {
            values.remove(&used);
        } else if error.is_none() {
            values.clear();
        }
    }
    let mut tab = Tab { values, ..Default::default() };
    let again = f(&mut tab).err().map(|e| e.message().to_owned());
    TabView { widgets: tab.widgets, error: error.or(again) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[test]
    fn a_tab_tells_what_was_done() {
        let names = Rc::new(RefCell::new(vec!["Al".to_string(), "Bo".into(), "Cy".into()]));
        let (list, open) = (names.clone(), Cell::new(false));
        let mut f: Box<dyn FnMut(&mut Tab) -> Result> = Box::new(move |tab| {
            if let Some(on) = tab.switch("Open", open.get()) {
                open.set(on);
            }
            let new = tab.field("Name", "");
            if tab.button("Add") {
                if new.is_empty() {
                    return Err("Type a name".into());
                }
                list.borrow_mut().push(new);
            }
            let all = list.borrow().clone();
            for name in all {
                if tab.row(&name, |row| row.button("Remove")) {
                    list.borrow_mut().retain(|n| *n != name);
                }
            }
            Ok(())
        });
        let text = |s: &str| s.to_string();
        let mut act = |used: Option<&str>, values: &[(&str, &str)]| {
            show(&mut f, TabInput { used: used.map(text), values: values.iter().map(|(k, v)| (text(k), text(v))).collect() })
        };
        // the row of Al is gone already when the click on Bo arrives
        names.borrow_mut().remove(0);
        let view = act(Some("Bo\nRemove"), &[]);
        assert_eq!(*names.borrow(), ["Cy"]);
        assert_eq!(view.widgets.len(), 4);
        let row = vec![Widget::Text(text("Cy")), Widget::Button { id: text("Cy\nRemove"), label: text("Remove") }];
        assert_eq!(view.widgets[3], Widget::Row(row));

        assert_eq!(act(Some("Add"), &[]).error.as_deref(), Some("Type a name"));
        // typing alone does nothing, and stays
        let field = |value: &str| Widget::Field { id: text("Name"), label: text("Name"), value: text(value) };
        assert_eq!(act(None, &[("Name", "Di")]).widgets[1], field("Di"));
        assert_eq!(names.borrow().len(), 1);
        let view = act(Some("Add"), &[("Name", "Di")]);
        assert_eq!((view.error, &view.widgets[1]), (None, &field("")));
        assert_eq!(*names.borrow(), ["Cy", "Di"]);

        let on = |on| Widget::Switch { id: text("Open"), label: text("Open"), on };
        assert_eq!(act(Some("Open"), &[("Open", "true")]).widgets[0], on(true));
        assert_eq!(act(None, &[]).widgets[0], on(true));
    }
}
