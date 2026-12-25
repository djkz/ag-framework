// Derive transitions from Rust regions and check each synchronized block.
// A transition is atomic. An omitted event on a participating row refuses
// the whole event, while an independent coordinate retains its value.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap as Map, BTreeSet as Set, VecDeque};

type State = Map<String, String>;
type Path = Vec<String>;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Factor {
    key: String,
    states: Vec<String>,
    rows: Map<String, State>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Law {
    name: String,
    event: String,
    when: State,
    sets: State,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Forbidden {
    name: String,
    state: State,
}
#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Block {
    start: State,
    factors: Vec<Factor>,
    laws: Vec<Law>,
    forbidden: Vec<Forbidden>,
}
#[derive(Serialize, Deserialize)]
struct Node {
    state: State,
    path: Path,
    // BFS discovery index. Null means the whole event was refused.
    edges: Map<String, Option<usize>>,
}
#[derive(Serialize, Deserialize, Default)]
struct Receipt {
    nodes: Vec<Node>,
    states: usize,
    pairs: usize,
    accepted: usize,
}

impl Block {
    fn verify(&self) -> Result<Receipt, String> {
        let keys: Set<_> = self.factors.iter().map(|f| &f.key).collect();
        if keys.is_empty()
            || keys.len() != self.factors.len()
            || keys != self.start.keys().collect()
        {
            return Err("Invalid coordinates".into());
        }
        let mut events = Map::new();
        for f in &self.factors {
            let valid = |s| f.states.contains(s);
            if !valid(&self.start[&f.key])
                || f.states.iter().collect::<Set<_>>().len() != f.states.len()
            {
                return Err(format!("Invalid start or duplicate phase for {}", f.key));
            }
            for (event, row) in &f.rows {
                if row.is_empty() || row.iter().any(|(from, to)| !valid(from) || !valid(to)) {
                    return Err(format!("Invalid transition {}.{event}", f.key));
                }
                events
                    .entry(event)
                    .or_insert_with(Vec::new)
                    .push((&f.key, row));
            }
        }
        let valid = |(key, state): (&String, &String)| {
            self.factors
                .iter()
                .any(|f| &f.key == key && f.states.contains(state))
        };
        for rule in &self.laws {
            if !events.contains_key(&rule.event) {
                return Err(format!("Missing event {}", rule.event));
            }
            if !rule.when.iter().chain(&rule.sets).all(valid) {
                return Err(format!("Invalid law {}", rule.event));
            }
        }
        for rule in &self.forbidden {
            if rule.state.is_empty() || !rule.state.iter().all(valid) {
                return Err(format!("Invalid invariant {}", rule.name));
            }
        }
        for (event, owners) in &events {
            if owners.len() > 1 && !self.laws.iter().any(|l| &l.event == *event) {
                return Err(format!("Missing handoff law {event}"));
            }
        }
        let mut proof = Receipt::default();
        let mut seen = Map::from([(self.start.clone(), 0usize)]);
        let mut queue = VecDeque::from([(self.start.clone(), Path::new())]);
        let mut fired = Set::new();
        let mut reached = Set::new();
        while let Some((state, path)) = queue.pop_front() {
            for rule in &self.forbidden {
                if rule.state.iter().all(|(key, value)| &state[key] == value) {
                    let trace = if path.is_empty() {
                        "initial".into()
                    } else {
                        path.join(" → ")
                    };
                    return Err(format!(
                        "{} · Counterexample {trace} reached {state:?}",
                        rule.name
                    ));
                }
            }
            for (k, v) in &state {
                reached.insert((k.clone(), v.clone()));
            }
            let mut edges = Map::new();
            for (&event, owners) in &events {
                proof.pairs += 1;
                let mut next = state.clone();
                let allowed = owners.iter().all(|&(key, row)| {
                    let Some(to) = row.get(&state[key]) else {
                        return false;
                    };
                    next.insert(key.clone(), to.clone());
                    true
                });
                for law in self.laws.iter().filter(|l| &l.event == event) {
                    let required = law.when.iter().all(|(k, v)| &state[k] == v);
                    let mut expected = state.clone();
                    expected.extend(law.sets.clone());
                    if allowed != required || (allowed && next != expected) {
                        let mut trace = path.clone();
                        trace.push(event.clone());
                        let outcome = |ok, s: &State| {
                            if ok {
                                format!("{s:?}")
                            } else {
                                "refused".into()
                            }
                        };
                        return Err(format!(
                            "{} · Counterexample {} from {state:?} expected {}, got {}",
                            law.name,
                            trace.join(" → "),
                            outcome(required, &expected),
                            outcome(allowed, &next)
                        ));
                    }
                }
                if !allowed {
                    edges.insert(event.clone(), None);
                    continue;
                }
                proof.accepted += 1;
                fired.insert(event);
                let index = seen.len();
                let dest = *seen.entry(next.clone()).or_insert(index);
                edges.insert(event.clone(), Some(dest));
                if dest == index {
                    if seen.len() > 100_000 {
                        return Err(
                            "Exploration limit reached. Split independent coordinates".into()
                        );
                    }
                    let mut trace = path.clone();
                    trace.push(event.clone());
                    queue.push_back((next, trace));
                }
            }
            proof.nodes.push(Node { state, path, edges });
        }
        for event in events.keys() {
            if !fired.contains(event) {
                return Err(format!("Unreachable handoff {event}"));
            }
        }
        for f in &self.factors {
            for s in &f.states {
                if !reached.contains(&(f.key.clone(), s.clone())) {
                    return Err(format!("Unreachable phase {}.{s}", f.key));
                }
            }
        }
        proof.states = seen.len();
        Ok(proof)
    }
}

use super::{Finite, Parallel, Region, Step};
use std::marker::PhantomData;

// A phase type identifies a region, even when two regions spell a state alike.
fn key<S>() -> String {
    std::any::type_name::<S>().to_string()
}
pub trait Pattern {
    fn state(self) -> Result<State, String>;
}
impl Pattern for () {
    fn state(self) -> Result<State, String> {
        Ok(State::new())
    }
}
impl<A: Finite> Pattern for A {
    fn state(self) -> Result<State, String> {
        Ok(State::from([(key::<A>(), self.name().into())]))
    }
}
macro_rules! pattern {
    ($($region:ident:$index:tt),+) => {
        impl<$($region: Finite),+> Pattern for ($($region,)+) {
            fn state(self) -> Result<State, String> {
                let mut state = State::new();
                $(
                    if state.insert(key::<$region>(), self.$index.name().into()).is_some() {
                        return Err(format!("duplicate region {}", key::<$region>()));
                    }
                )+
                Ok(state)
            }
        }
    };
}
pattern!(A:0);
pattern!(A:0,B:1);
pattern!(A:0,B:1,C:2);
pattern!(A:0,B:1,C:2,D:3);

pub struct Proof<E> {
    name: &'static str,
    source: String,
    model: Block,
    errors: Vec<String>,
    event: PhantomData<E>,
}

#[derive(Serialize)]
pub struct Report {
    name: &'static str,
    pub(crate) source: String,
    states: usize,
    full_pairs: usize,
    pairs: usize,
    blocks: Vec<Checked>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    paths: Vec<CheckedPath>,
}

#[derive(Serialize)]
struct CheckedPath {
    input: &'static str,
    branch: &'static str,
    output: &'static str,
    steps: Vec<&'static str>,
}

impl Report {
    /// Walk every variant through the real constructor. These are finite paths,
    /// separate from the state/event pairs checked by the transition proof.
    pub fn check_paths<B: Finite, S: Finite>(
        mut self,
        build: fn(B) -> &'static [S],
        check: fn(&'static [S]) -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut seen = Vec::new();
        for &branch in B::ALL {
            let steps = build(branch);
            check(steps).map_err(|e| format!("{} · {} · {e}", self.name, branch.name()))?;
            seen.extend_from_slice(steps);
            self.paths.push(CheckedPath {
                input: std::any::type_name::<B>(),
                branch: branch.name(),
                output: std::any::type_name::<S>(),
                steps: steps.iter().map(|s| s.name()).collect(),
            });
        }
        for step in S::ALL {
            if !seen.contains(step) {
                return Err(format!("{} · No path reaches {}", self.name, step.name()));
            }
        }
        Ok(self)
    }
}
#[derive(Serialize)]
struct Checked {
    model: Block,
    proof: Receipt,
}

impl<E: Finite> Proof<E> {
    #[track_caller]
    pub fn new(name: &'static str, start: impl Parallel<E>) -> Self {
        let site = std::panic::Location::caller();
        let mut proof = Self {
            name,
            source: format!("{}:{}", site.file(), site.line()),
            model: Block::default(),
            errors: vec![],
            event: PhantomData,
        };
        start.describe(&mut proof);
        proof
    }
    pub(super) fn region<S: Region<E>>(&mut self, initial: S) {
        let key = key::<S>();
        let states = S::ALL.iter().map(|s| s.name().into()).collect();
        let mut rows = Map::new();
        for &event in E::ALL {
            let mut row = State::new();
            let mut skipped = 0;
            for &state in S::ALL {
                match state.react(event) {
                    Step::Ignore => skipped += 1,
                    Step::Refuse => (),
                    Step::To(to) => {
                        row.insert(state.name().into(), to.name().into());
                    }
                }
            }
            if skipped == S::ALL.len() {
                continue;
            }
            if skipped != 0 {
                self.errors.push(format!(
                    "{key}.{} must participate in every phase or ignore the event entirely",
                    event.name()
                ));
            }
            rows.insert(event.name().into(), row);
        }
        self.model.start.insert(key.clone(), initial.name().into());
        self.model.factors.push(Factor { key, states, rows });
    }
    /// Exactly when the precondition holds the event must succeed and change
    /// only the listed regions. All other reachable cases must refuse.
    pub fn law(mut self, name: &str, event: E, when: impl Pattern, sets: impl Pattern) -> Self {
        match (when.state(), sets.state()) {
            (Ok(when), Ok(sets)) => self.model.laws.push(Law {
                name: name.into(),
                event: event.name().into(),
                when,
                sets,
            }),
            (Err(e), _) => self.errors.push(format!("{name} · when · {e}")),
            (_, Err(e)) => self.errors.push(format!("{name} · sets · {e}")),
        }
        self
    }
    pub fn forbid(mut self, name: &str, pattern: impl Pattern) -> Self {
        match pattern.state() {
            Ok(state) => self.model.forbidden.push(Forbidden {
                name: name.into(),
                state,
            }),
            Err(e) => self.errors.push(format!("{name} · {e}")),
        }
        self
    }
    pub fn check(self) -> Result<Report, String> {
        self.run().map_err(|e| format!("{} · {e}", self.name))
    }
    fn run(&self) -> Result<Report, String> {
        if !self.errors.is_empty() {
            return Err(self.errors.join(", "));
        }
        let blocks = self.model.partition(E::ALL.iter().map(|e| e.name()))?;
        let mut report = Report {
            name: self.name,
            source: self.source.clone(),
            states: 1,
            full_pairs: 0,
            pairs: 0,
            blocks: vec![],
            paths: vec![],
        };
        for model in blocks {
            let proof = model.verify()?;
            report.states = report
                .states
                .checked_mul(proof.states)
                .ok_or("state count overflow")?;
            report.pairs += proof.pairs;
            report.blocks.push(Checked { model, proof });
        }
        report.full_pairs = report
            .states
            .checked_mul(E::ALL.len())
            .ok_or("pair count overflow")?;
        Ok(report)
    }
}

// Port of tools/graph/flows.mjs. An event, its law and any joint
// invariant must stay in one block. Unknown keys never disappear in projection.
impl Block {
    fn partition(&self, events: impl Iterator<Item = &'static str>) -> Result<Vec<Block>, String> {
        let mut groups: Vec<Set<String>> =
            self.start.keys().map(|k| Set::from([k.clone()])).collect();
        if groups.is_empty() || groups.len() != self.factors.len() {
            return Err("Missing or duplicate region".into());
        }
        let mut join = |mut keys: Set<String>| -> Result<(), String> {
            if keys.is_empty() || keys.iter().any(|k| !self.start.contains_key(k)) {
                return Err(format!("Invalid support {keys:?}"));
            }
            for i in (0..groups.len()).rev() {
                if !keys.is_disjoint(&groups[i]) {
                    keys.extend(groups.remove(i));
                }
            }
            groups.push(keys);
            Ok(())
        };
        let alphabet: Set<_> = events.collect();
        for law in &self.laws {
            if !alphabet.contains(law.event.as_str()) {
                return Err(format!("Missing event {}", law.event));
            }
        }
        for e in alphabet {
            let mut keys: Set<_> = self
                .factors
                .iter()
                .filter(|f| f.rows.contains_key(e))
                .map(|f| f.key.clone())
                .collect();
            if keys.is_empty() {
                return Err(format!("Unhandled event {e}"));
            }
            for l in self.laws.iter().filter(|l| l.event == e) {
                keys.extend(l.when.keys().chain(l.sets.keys()).cloned());
            }
            join(keys)?;
        }
        for rule in &self.forbidden {
            join(rule.state.keys().cloned().collect())?
        }
        Ok(groups
            .into_iter()
            .map(|keys| {
                let factors: Vec<_> = self
                    .factors
                    .iter()
                    .filter(|f| keys.contains(&f.key))
                    .cloned()
                    .collect();
                let laws = self
                    .laws
                    .iter()
                    .filter(|l| factors.iter().any(|f| f.rows.contains_key(&l.event)))
                    .cloned()
                    .collect();
                let forbidden = self
                    .forbidden
                    .iter()
                    .filter(|r| r.state.keys().all(|k| keys.contains(k)))
                    .cloned()
                    .collect();
                let start = keys
                    .into_iter()
                    .map(|k| (k.clone(), self.start[&k].clone()))
                    .collect();
                Block {
                    start,
                    factors,
                    laws,
                    forbidden,
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Clone, Copy, PartialEq, Eq, Finite)]
    enum Gate<const I: u8> {
        Closed,
        Open,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Finite)]
    enum Event {
        Enter,
        Exit,
    }
    use Event::*;
    impl<const I: u8> Region<Event> for Gate<I> {
        fn react(self, e: Event) -> Step<Self> {
            match (self, e) {
                (Self::Closed, Enter) => Step::To(Self::Open),
                (Self::Open, Exit) => Step::To(Self::Closed),
                _ => Step::Refuse,
            }
        }
    }
    #[test]
    fn refused_events_and_revisits_match_the_runtime() {
        let state = (Gate::<1>::Closed,);
        let report = Proof::<Event>::new("gate", state).check().unwrap();
        let nodes = &report.blocks[0].proof.nodes;
        assert_eq!(nodes.len(), 2);
        for node in nodes {
            let current = node.path.iter().fold(state, |s, e| {
                s.step(*Event::ALL.iter().find(|k| k.name() == e).unwrap())
                    .unwrap()
            });
            for &e in Event::ALL {
                let dest = node.edges[e.name()].map(|i| &nodes[i].state);
                assert_eq!(dest, current.step(e).map(|s| s.state().unwrap()).as_ref());
            }
        }
    }
    #[test]
    fn patterns_cover_subsets_of_a_parallel_state() {
        type A = Gate<1>;
        type B = Gate<2>;
        type C = Gate<3>;
        type D = Gate<4>;
        let closed = (A::Closed, B::Closed, C::Closed, D::Closed);
        let opened = closed.step(Enter).unwrap();
        let report = Proof::new("gates", closed)
            .law("open", Enter, (A::Closed,), opened)
            .law("close", Exit, (A::Open, B::Open, C::Open), closed)
            .forbid("out of sync", (A::Open, D::Closed))
            .check()
            .unwrap();
        assert_eq!(report.states, 2);
    }

    #[test]
    fn duplicate_regions_are_named_errors() {
        type A = Gate<1>;
        let error = Proof::new("gate", (A::Closed,))
            .law("open", Enter, (A::Closed, A::Open), A::Open)
            .law("close", Exit, A::Open, (A::Closed, A::Closed))
            .forbid("both phases", (A::Open, A::Closed))
            .check()
            .err()
            .unwrap();
        for label in ["open · when", "close · sets", "both phases"] {
            assert!(error.contains(label), "{error}");
        }
        assert!(error.contains(&key::<A>()), "{error}");
    }

    #[test]
    fn missing_laws_and_unexpected_acceptance_are_red() {
        type A = Gate<1>;
        type B = Gate<2>;
        let start = (A::Closed, B::Closed);
        let proof = || Proof::<Event>::new("pair", start);
        assert!(
            proof()
                .check()
                .err()
                .unwrap()
                .contains("Missing handoff law")
        );
        let wrong = proof().law("open", Enter, start, (A::Open, B::Open)).law(
            "both close",
            Exit,
            (A::Open, B::Open),
            A::Closed,
        );
        assert!(
            wrong
                .check()
                .err()
                .unwrap()
                .contains("both close · Counterexample Enter → Exit")
        );
        let forbidden = Proof::<Event>::new("guard", (A::Closed,)).forbid("never open", A::Open);
        assert!(
            forbidden
                .check()
                .err()
                .unwrap()
                .contains("never open · Counterexample Enter")
        );
    }
}
