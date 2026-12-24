//! Runs parsed commands: the parts of `/execute`, functions calling functions, `/return`.
//!
//! Work is kept on an explicit stack, last in first out, so that functions may call themselves until the game rule for
//! the length of a command sequence stops them.
use super::functions::Compiled;
use super::select::Origin;
use super::tree::{Parsed, Step};
use super::{Ctx, Source, fail};
use crate::server::Server;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// Who runs a command, as what and where.
#[derive(Clone)]
pub struct Stack {
    /// Gets the answers, and stays the same however `/execute` changes the rest.
    pub src: Source,
    pub at: Origin,
    /// `anchored eyes`
    pub eyes: bool,
    pub level: i32,
    /// Inside of functions nothing is answered.
    pub silent: bool,
    results: Option<Rc<Listener>>,
}
/// Hears about success and result of a command, for `store`.
struct Listener {
    tell: Box<dyn Fn(&mut Server, bool, i32)>,
    before: Option<Rc<Listener>>,
}
impl Stack {
    pub fn new(src: Source, at: Origin, level: i32) -> Self {
        Self { src, at, eyes: false, level, silent: false, results: None }
    }
    /// The same, with something that hears about the outcome.
    pub fn on_result(&self, tell: impl Fn(&mut Server, bool, i32) + 'static) -> Self {
        let results = Some(Rc::new(Listener { tell: Box::new(tell), before: self.results.clone() }));
        Self { results, ..self.clone() }
    }
}

/// What a handler wants to happen after it is done.
#[derive(Default)]
pub(super) enum Then {
    #[default]
    Nothing,
    Call(Vec<Arc<Compiled>>),
    /// Leaves the function.
    Return(bool, i32),
}

/// Who gets the value a function returns.
#[derive(Clone)]
enum Sink {
    Nobody,
    Listeners(Rc<Listener>),
    Sum(Rc<Cell<Option<i32>>>),
    /// The function around it returns the same.
    Outer(Rc<Frame>),
}
/// A running function, or a command outside of one.
struct Frame {
    /// How much work there was before it.
    base: usize,
    sink: Sink,
    /// Told what it returned: function name and who called it.
    report: Option<(String, Stack)>,
}

enum Work {
    Lines {
        function: Arc<Compiled>,
        next: usize,
        at: Stack,
        frame: Rc<Frame>,
    },
    Stages(Chain),
    /// Runs the last part of a command for one place after the other.
    Each(Chain),
    /// Keeps a place if the functions tested for it returned the right thing.
    Decide {
        sum: Rc<Cell<Option<i32>>>,
        want: bool,
        at: Stack,
        kept: Rc<RefCell<Vec<Stack>>>,
    },
    /// Goes on with the places that were kept.
    Kept(Chain, Rc<RefCell<Vec<Stack>>>),
    /// Several functions were called: passes on the sum of their results.
    Report(Rc<Cell<Option<i32>>>, Rc<Listener>),
    /// `return run` led to no result.
    NoResult(Rc<Frame>),
}
/// A command on its way: which part comes next, and for which places.
struct Chain {
    command: Arc<Parsed>,
    stage: usize,
    at: Vec<Stack>,
    /// Errors are not shown any more.
    forked: bool,
    /// Its result is that of the function.
    returns: bool,
    frame: Rc<Frame>,
}

fn tell(s: &mut Server, to: &Option<Rc<Listener>>, ok: bool, result: i32) {
    let mut next = to.as_ref();
    while let Some(l) = next {
        (l.tell)(s, ok, result);
        next = l.before.as_ref();
    }
}

/// Runs a command to its end, including all functions it calls.
pub(super) fn execute(s: &mut Server, command: Arc<Parsed>, at: Stack) {
    let frame = Rc::new(Frame { base: 0, sink: Sink::Nobody, report: None });
    Engine::default().run(s, Work::Stages(Chain { command, stage: 0, at: vec![at], forked: false, returns: false, frame }));
}
/// Runs functions one after the other.
pub(super) fn call(s: &mut Server, functions: Vec<Arc<Compiled>>, at: Stack) {
    let mut e = Engine::default();
    for f in functions {
        let frame = Rc::new(Frame { base: 0, sink: Sink::Nobody, report: None });
        e.run(s, Work::Lines { function: f, next: 0, at: at.clone(), frame });
    }
}

#[derive(Default)]
struct Engine {
    work: Vec<Work>,
    done: i32,
}
impl Engine {
    fn run(&mut self, s: &mut Server, first: Work) {
        self.work.push(first);
        while let Some(w) = self.work.pop() {
            if self.done >= s.rules.max_command_sequence_length.max(1) {
                tracing::info!("Command execution stopped due to limit (executed {} commands)", self.done);
                self.work.clear();
                return;
            }
            self.step(s, w);
        }
    }
    fn step(&mut self, s: &mut Server, work: Work) {
        match work {
            Work::Lines { function, next, at, frame } => {
                let Some(command) = function.commands.get(next).cloned() else { return };
                let chain = Chain { command, stage: 0, at: vec![at.clone()], forked: false, returns: false, frame: frame.clone() };
                if next + 1 < function.commands.len() {
                    self.work.push(Work::Lines { function, next: next + 1, at, frame });
                }
                self.stages(s, chain);
            }
            Work::Stages(chain) => self.stages(s, chain),
            Work::Each(chain) => self.each(s, chain),
            Work::Decide { sum, want, at, kept } => {
                if sum.get().is_some_and(|n| n != 0) == want {
                    kept.borrow_mut().push(at);
                }
            }
            Work::Kept(chain, kept) => self.stages(s, Chain { at: kept.take(), ..chain }),
            Work::Report(sum, to) => {
                if let Some(n) = sum.get() {
                    tell(s, &Some(to), true, n);
                }
            }
            Work::NoResult(frame) => self.leave(s, &frame, false, 0),
        }
    }
    /// Ends a function: whatever it had left to do is dropped, its caller gets the value.
    fn leave(&mut self, s: &mut Server, frame: &Rc<Frame>, ok: bool, result: i32) {
        let mut frame = frame.clone();
        loop {
            self.work.truncate(frame.base);
            if let Some((name, caller)) = &frame.report {
                super::succeed(s, caller, tr!("commands.function.result", name, result), true);
            }
            match frame.sink.clone() {
                Sink::Nobody => return,
                Sink::Listeners(l) => return tell(s, &Some(l), ok, result),
                Sink::Sum(sum) => return sum.set(Some(sum.get().unwrap_or(0).wrapping_add(result))),
                Sink::Outer(f) => frame = f,
            }
        }
    }

    /// Goes through the parts of `/execute` until the actual command, or a function that has to run first.
    fn stages(&mut self, s: &mut Server, mut chain: Chain) {
        let command = chain.command.clone();
        while let Some(stage) = command.stages.get(chain.stage) {
            chain.stage += 1;
            match &stage.step {
                Step::Return => chain.returns = true,
                Step::Map { fork, map } => {
                    self.done += 1;
                    chain.forked |= fork;
                    let mut out = vec![];
                    for at in std::mem::take(&mut chain.at) {
                        let mut c = Ctx { s, src: at.src, at: at.clone(), args: &stage.args, then: Then::Nothing };
                        if let Err(e) = map(&mut c, &mut out) {
                            tell(s, &at.results, false, 0);
                            if !chain.forked {
                                fail(s, &at, e);
                                return self.none_left(s, &chain);
                            }
                        }
                        let limit = s.rules.max_command_forks.max(0) as usize;
                        if out.len() > limit {
                            return fail(s, &at, tr!("command.forkLimit", limit));
                        }
                    }
                    chain.at = out;
                }
                Step::Function(want) => {
                    chain.forked = true;
                    let kept = Rc::new(RefCell::new(vec![]));
                    let places = std::mem::take(&mut chain.at);
                    self.work.push(Work::Kept(chain, kept.clone()));
                    // the last one pushed runs first
                    for at in places.into_iter().rev() {
                        let mut c = Ctx { s, src: at.src, at: at.clone(), args: &stage.args, then: Then::Nothing };
                        let Ok(functions) = c.functions("name", None) else { continue };
                        let sum = Rc::new(Cell::new(None));
                        let inner = Stack { silent: true, level: at.level.min(2), results: None, ..at.clone() };
                        self.work.push(Work::Decide { sum: sum.clone(), want: *want, at, kept: kept.clone() });
                        for f in functions.into_iter().rev() {
                            self.push_call(f, inner.clone(), Sink::Sum(sum.clone()), None, None);
                        }
                    }
                    return;
                }
            }
            if chain.at.is_empty() {
                return self.none_left(s, &chain);
            }
        }
        if chain.at.is_empty() {
            return self.none_left(s, &chain);
        }
        if chain.returns {
            chain.at.truncate(1);
        }
        chain.at.reverse();
        self.each(s, chain);
    }
    fn none_left(&mut self, s: &mut Server, chain: &Chain) {
        if chain.returns {
            self.leave(s, &chain.frame, false, 0);
        }
    }
    fn push_call(&mut self, function: Arc<Compiled>, at: Stack, sink: Sink, report: Option<(String, Stack)>, base: Option<usize>) {
        // calls count too, or functions that do nothing but call each other would never end
        self.done += 1;
        let frame = Rc::new(Frame { base: base.unwrap_or(self.work.len()), sink, report });
        self.work.push(Work::Lines { function, next: 0, at, frame });
    }

    /// Runs the actual command for the last place in the list, and again until one of them calls a function.
    fn each(&mut self, s: &mut Server, mut chain: Chain) {
        let command = chain.command.clone();
        while let Some(at) = chain.at.pop() {
            self.done += 1;
            if self.done > s.rules.max_command_sequence_length.max(1) {
                return;
            }
            let mut c = Ctx { s, src: at.src, at: at.clone(), args: &command.args, then: Then::Nothing };
            let outcome = (command.run)(&mut c);
            let then = std::mem::take(&mut c.then);
            let (ok, result) = (outcome.is_ok(), *outcome.as_ref().unwrap_or(&0));
            if let Err(e) = outcome {
                if !chain.forked {
                    fail(s, &at, e);
                }
            } else if let Then::Call(functions) = then {
                // the calls themselves are counted
                self.done -= 1;
                let (frame, returns) = (chain.frame.clone(), chain.returns);
                if !chain.at.is_empty() {
                    self.work.push(Work::Each(chain));
                }
                return self.functions(functions, at, frame, returns);
            } else if let Then::Return(ok, result) = then {
                tell(s, &at.results, ok, result);
                return self.leave(s, &chain.frame, ok, result);
            }
            tell(s, &at.results, ok, result);
            if chain.returns {
                return self.leave(s, &chain.frame, ok, result);
            }
        }
    }
    fn functions(&mut self, functions: Vec<Arc<Compiled>>, at: Stack, frame: Rc<Frame>, returns: bool) {
        let inner = Stack { silent: true, level: at.level.min(2), results: None, ..at.clone() };
        // set if the function ends the one around it as well: how much work there was before that
        let mut direct = None;
        let sink = match &at.results {
            _ if returns => {
                self.work.push(Work::NoResult(frame.clone()));
                // without this, functions that return each other's results would make a chain as long as they are deep
                direct = frame.report.is_none().then_some(frame.base);
                if direct.is_some() { frame.sink.clone() } else { Sink::Outer(frame) }
            }
            None => Sink::Nobody,
            Some(l) if functions.len() == 1 => Sink::Listeners(l.clone()),
            Some(l) => {
                let sum = Rc::new(Cell::new(None));
                self.work.push(Work::Report(sum.clone(), l.clone()));
                Sink::Sum(sum)
            }
        };
        for f in functions.into_iter().rev() {
            let report = (!at.silent).then(|| (f.id.clone(), at.clone()));
            self.push_call(f, inner.clone(), sink.clone(), report, direct);
        }
    }
}
