//! `/advancement`: grants and revokes advancements, one, a branch, or all.
use super::{Commands, Ctx, Outcome};
use crate::entity::EntityId;
use crate::progress::{TREE, change, grant, revoke};
use gourd_protocol::Text;

pub fn register(c: &mut Commands) {
    let mut cmd = c.add("advancement", 2, "Gives or takes advancements");
    for (word, give) in [("grant", true), ("revoke", false)] {
        cmd = cmd
            .on(&format!("{word} <targets:players> only <advancement:id@advancements> [criterion:text]"), move |c| only(c, give))
            .on(&format!("{word} <targets:players> <range:from|until|through> <advancement:id@advancements>"), move |c| {
                let a = advancement(c)?;
                let from = c.word("range") != Some("until");
                let until = c.word("range") != Some("from");
                let mut list: Vec<usize> = if until { TREE.above(a).collect() } else { vec![] };
                list.push(a);
                if from {
                    list.extend(TREE.below(a).into_iter().filter(|b| *b != a));
                }
                many(c, give, list, false)
            })
            .on(&format!("{word} <targets:players> everything"), move |c| many(c, give, (0..TREE.all.len()).collect(), true));
    }
}

fn advancement(c: &Ctx) -> Result<usize, Text> {
    let name = c.str("advancement").ok_or("Expected an advancement")?;
    TREE.find(&name).ok_or_else(|| format!("Unknown advancement: minecraft:{name}").into())
}
/// `(verb, preposition)` as in "Granted ... to".
fn words(give: bool) -> (&'static str, &'static str) {
    if give { ("grant", "to") } else { ("revoke", "from") }
}
fn report(c: &Ctx, give: bool, targets: &[EntityId], changed: usize, one: bool, what: Text) -> Outcome {
    let (verb, to) = words(give);
    let names = c.names(targets);
    if changed == 0 {
        let why = match (give, one) {
            (true, true) => "already have it",
            (true, false) => "already have them",
            (false, true) => "don't have it",
            (false, false) => "don't have them",
        };
        return Err(Text::plain(format!("Couldn't {verb} ")).append(what).append(format!(" {to} {names} as they {why}").into()));
    }
    let verb = if give { "Granted" } else { "Revoked" };
    c.done(Text::plain(format!("{verb} ")).append(what).append(format!(" {to} {names}").into()))
}

fn only(c: &mut Ctx, give: bool) -> Outcome {
    let (a, targets) = (advancement(c)?, c.targets("targets")?);
    let title = TREE.all[a].title();
    let Some(name) = c.str("criterion") else {
        let changed = targets.iter().map(|id| change(c.s, *id, &[a], give, false)).sum();
        return report(c, give, &targets, changed, true, Text::plain("the advancement ").append(title));
    };
    let Some(criterion) = TREE.all[a].criteria.iter().position(|k| k.name == name) else {
        return Err(Text::plain("The advancement ").append(title).append(format!(" does not contain the criterion '{name}'").into()));
    };
    let act = if give { grant } else { revoke };
    let changed = targets.iter().filter(|id| act(c.s, **id, a, criterion)).count();
    report(c, give, &targets, changed, true, Text::plain(format!("criterion '{name}' of advancement ")).append(title))
}
fn many(c: &mut Ctx, give: bool, list: Vec<usize>, quiet: bool) -> Outcome {
    let targets = c.targets("targets")?;
    let changed = targets.iter().map(|id| change(c.s, *id, &list, give, quiet)).sum();
    report(c, give, &targets, changed, false, format!("{} advancements", list.len()).into())
}
