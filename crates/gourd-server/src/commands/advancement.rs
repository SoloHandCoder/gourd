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
    let name = c.str("advancement");
    TREE.find(name).ok_or_else(|| tr!("argument.resource.not_found", super::functions::full(name), "minecraft:advancement"))
}
/// `what` is `one`, `many` or `criterion`, as in the keys of texts, `with` the text for each.
fn report(c: &Ctx, give: bool, targets: &[EntityId], changed: usize, what: &str, mut with: Vec<Text>) -> Outcome {
    let (many, who) = c.who(targets);
    let many = if many == "single" { "one" } else { "many" };
    with.push(who);
    let key = |end: &str| format!("commands.advancement.{}.{what}.to.{many}.{end}", if give { "grant" } else { "revoke" });
    if changed == 0 { Err(Text::translate(&key("failure"), with)) } else { c.done(Text::translate(&key("success"), with), changed) }
}

fn only(c: &mut Ctx, give: bool) -> Outcome {
    let (a, targets) = (advancement(c)?, c.targets("targets")?);
    let title = TREE.all[a].title();
    let name = c.str("criterion");
    if name.is_empty() {
        let changed = targets.iter().map(|id| change(c.s, *id, &[a], give, false)).sum();
        return report(c, give, &targets, changed, "one", vec![title]);
    }
    let Some(criterion) = TREE.all[a].criteria.iter().position(|k| k.name == name) else {
        return Err(tr!("commands.advancement.criterionNotFound", title, name));
    };
    let act = if give { grant } else { revoke };
    let changed = targets.iter().filter(|id| act(c.s, **id, a, criterion)).count();
    report(c, give, &targets, changed, "criterion", vec![name.into(), title])
}
fn many(c: &mut Ctx, give: bool, list: Vec<usize>, quiet: bool) -> Outcome {
    let targets = c.targets("targets")?;
    let changed = targets.iter().map(|id| change(c.s, *id, &list, give, quiet)).sum();
    report(c, give, &targets, changed, "many", vec![list.len().into()])
}
