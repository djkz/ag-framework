//! A snapshot can explain an offer. Only the native adapter can mint a write.
use crate::{HasRows, Keyed, Resource, Subject, Wire};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// How far a permission goes. Own rows are always inside the whole workspace.
/// Stored as false, "own", ["uuid", ...] or true.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Reach {
    #[default]
    Nothing,
    Own,
    Owners(BTreeSet<uuid::Uuid>),
    Whole,
}
impl Reach {
    /// Whether this reach covers a row described by `(mine, owner)`.
    pub fn covers(&self, mine: bool, owner: Option<uuid::Uuid>) -> bool {
        match self {
            Self::Nothing => false,
            Self::Own => mine,
            Self::Owners(set) => mine || owner.is_some_and(|id| set.contains(&id)),
            Self::Whole => true,
        }
    }
    /// Whether this reach grants any authority at all (non-`Nothing`).
    pub fn any(&self) -> bool {
        !matches!(self, Self::Nothing)
    }
}
impl Serialize for Reach {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Nothing => s.serialize_bool(false),
            Self::Own => s.serialize_str("own"),
            Self::Owners(owners) => s.collect_seq(owners),
            Self::Whole => s.serialize_bool(true),
        }
    }
}
impl<'de> Deserialize<'de> for Reach {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Known;
        impl<'de> serde::de::Visitor<'de> for Known {
            type Value = Reach;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("true, false, \"own\", or a list of owner UUIDs")
            }
            fn visit_bool<E>(self, whole: bool) -> Result<Reach, E> {
                Ok(if whole { Reach::Whole } else { Reach::Nothing })
            }
            fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<Reach, E> {
                match text {
                    "own" => Ok(Reach::Own),
                    other => Err(E::invalid_value(serde::de::Unexpected::Str(other), &self)),
                }
            }
            fn visit_seq<S: serde::de::SeqAccess<'de>>(
                self,
                mut seq: S,
            ) -> Result<Reach, S::Error> {
                let mut owners = BTreeSet::new();
                while let Some(id) = seq.next_element::<uuid::Uuid>()? {
                    owners.insert(id);
                }
                Ok(Reach::Owners(owners))
            }
        }
        d.deserialize_any(Known)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Permissions<A: Ord>(BTreeMap<A, Reach>);
impl<'de, A: Deserialize<'de> + Ord> Deserialize<'de> for Permissions<A> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let mut map = BTreeMap::<A, Reach>::deserialize(d)?;
        map.retain(|_, r| *r != Reach::Nothing);
        Ok(Self(map))
    }
}
impl<A: Ord> Permissions<A> {
    pub fn from_map(mut map: BTreeMap<A, Reach>) -> Self {
        map.retain(|_, r| *r != Reach::Nothing);
        Self(map)
    }
    pub fn reach(&self, atom: A) -> Reach {
        self.0.get(&atom).cloned().unwrap_or_default()
    }
    /// At any reach. A screen may ask this, a write never does.
    pub fn holds(&self, atom: A) -> bool {
        self.0.get(&atom).is_some_and(Reach::any)
    }
}

/// What a command asks of the person. The rows it stands on say whose they are.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Policy<A: 'static> {
    /// Each permission covers every row the command stands on. A new row
    /// belongs to the person who creates it.
    Covers(&'static [A]),
    /// Each permission reaches the whole workspace, even for one's own row.
    Whole(&'static [A]),
}
impl<A: Copy + Ord> Policy<A> {
    pub fn allows(&self, grants: &Permissions<A>, mine: bool) -> bool {
        self.allows_owner(grants, mine, None)
    }
    pub fn allows_owner(
        &self,
        grants: &Permissions<A>,
        mine: bool,
        owner: Option<uuid::Uuid>,
    ) -> bool {
        self.allows_rows(grants, &[(mine, owner)])
    }
    pub fn allows_rows(
        &self,
        grants: &Permissions<A>,
        rows: &[(bool, Option<uuid::Uuid>)],
    ) -> bool {
        match *self {
            Self::Covers(atoms) => {
                !atoms.is_empty()
                    && atoms.iter().all(|&a| {
                        let reach = grants.reach(a);
                        if rows.is_empty() {
                            reach.any()
                        } else {
                            rows.iter().all(|&(mine, owner)| reach.covers(mine, owner))
                        }
                    })
            }
            Self::Whole(atoms) => {
                !atoms.is_empty() && atoms.iter().all(|&a| grants.reach(a) == Reach::Whole)
            }
        }
    }
    /// Could any row allow it? Decides whether to offer a way in.
    pub fn possible(&self, grants: &Permissions<A>) -> bool {
        self.allows_rows(grants, &[])
    }
}

/// What a command asks of the person: its policy, and the right to each step it takes.
#[derive(Serialize)]
pub(crate) struct Asked<A: 'static> {
    #[serde(flatten)]
    policy: Policy<A>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    steps: Vec<A>,
}
impl<A: Copy + Ord> Asked<A> {
    fn allows(&self, grants: &Permissions<A>, rows: &[(bool, Option<uuid::Uuid>)]) -> bool {
        let step_ok = |&a| {
            let reach = grants.reach(a);
            match self.policy {
                Policy::Covers(_) if rows.is_empty() => reach.any(),
                Policy::Covers(_) => rows.iter().all(|&(mine, owner)| reach.covers(mine, owner)),
                Policy::Whole(_) => reach == Reach::Whole,
            }
        };
        self.policy.allows_rows(grants, rows) && self.steps.iter().all(step_ok)
    }
    pub(crate) fn possible(&self, grants: &Permissions<A>) -> bool {
        self.allows(grants, &[])
    }
}

type Decision<M, C> = Result<C, <M as Resource>::Refusal>;

#[cfg(target_arch = "wasm32")]
use crate::Inputs as Load;
#[cfg(not(target_arch = "wasm32"))]
use crate::pg::{Admission, Error, Load};
#[cfg(not(target_arch = "wasm32"))]
use futures_util::future::BoxFuture;

#[doc(hidden)]
pub struct FactSet<F>(std::marker::PhantomData<F>);

// The rows a command stands on, taken from the resident model or from the
// compiled scoped lock. Never accept a serialized row from a command.
#[derive(Clone, Copy)]
pub(crate) struct RowKey {
    pub relation: &'static str,
    pub id: uuid::Uuid,
    #[cfg(not(target_arch = "wasm32"))]
    pub brand: crate::pg::Brand,
}
impl RowKey {
    fn of<M: HasRows<T>, T: Keyed<Key: Into<uuid::Uuid> + 'static>>(key: T::Key) -> Self {
        Self {
            relation: M::RELATION,
            id: key.into(),
            #[cfg(not(target_arch = "wasm32"))]
            brand: crate::pg::Brand::of::<T::Key>(),
        }
    }
}

enum Source<'b, M> {
    Resident(&'b M),
    #[cfg(not(target_arch = "wasm32"))]
    Locked(std::vec::IntoIter<serde_json::Value>),
}
/// Rows already read for this decision, and whose they are (`mine`, `owner`).
struct Stand<'b, M> {
    source: Source<'b, M>,
    rows: Vec<(bool, Option<uuid::Uuid>)>,
}
impl<'b, M> Stand<'b, M> {
    fn row<T: Wire + Keyed>(&mut self, key: T::Key) -> Result<std::borrow::Cow<'b, T>, String>
    where
        M: HasRows<T>,
    {
        use std::borrow::Cow;
        let row: Cow<'b, T> = match &mut self.source {
            Source::Resident(m) => Cow::Borrowed(m.locate(key).ok_or("Missing row")?.1),
            #[cfg(not(target_arch = "wasm32"))]
            Source::Locked(rows) => Cow::Owned(
                serde_json::from_value(rows.next().ok_or("Missing locked row")?)
                    .map_err(|_| "Invalid locked row")?,
            ),
        };
        if row.key() != key {
            return Err("Guard identity mismatch".into());
        }
        self.rows.push((row.mine(), row.owner()));
        Ok(row)
    }
    /// The second row can be gone. The action says what that means.
    fn other<T: Wire + Keyed>(
        &mut self,
        key: T::Key,
    ) -> Result<Option<std::borrow::Cow<'b, T>>, String>
    where
        M: HasRows<T>,
    {
        let gone = match &mut self.source {
            Source::Resident(m) => m.locate(key).is_none(),
            #[cfg(not(target_arch = "wasm32"))]
            Source::Locked(rows) => rows
                .as_slice()
                .first()
                .is_none_or(serde_json::Value::is_null),
        };
        if gone {
            Ok(None)
        } else {
            self.row(key).map(Some)
        }
    }
}

/// The closed transition graph of a row with a status. Declared once per row
/// type, checked statically at plan compile time and on every landing write.
pub trait Transitions: Keyed
where
    Self::Step: Copy + PartialEq + crate::fsm::Finite + serde::Serialize,
{
    type Standing: Copy + PartialEq + crate::fsm::Finite + serde::Serialize;
    /// Every `(from, to)` standing edge that `step` may perform.
    /// `None` as `from` creates a new row; `Some(s)` changes an existing row
    /// standing at `s` (including self-loops `(Some(s), s)`).
    fn transitions(step: Self::Step) -> &'static [(Option<Self::Standing>, Self::Standing)];
    fn standing(&self) -> Self::Standing;
}

/// A row with a status. Its transition graph answers once for every command
/// that makes or changes it: on the page, under the lock, and on landing.
pub trait Steps<M: Resource>: Transitions
where
    Self::Step: Copy + PartialEq + crate::fsm::Finite + serde::Serialize + Into<M::Atom>,
{
    /// The row it belongs to.
    type Under: Keyed;
    /// Parent-level gate checked before any step on this row.
    fn open_under(_under: &Self::Under, _step: Self::Step) -> Result<(), M::Refusal> {
        Ok(())
    }
    /// Optional row-level gate checked alongside the transition table.
    fn open_row(&self, _step: Self::Step) -> Result<(), M::Refusal> {
        Ok(())
    }
    /// Refusal when an existing row's standing has no outgoing edge for a step.
    fn closed(standing: Self::Standing) -> M::Refusal;
    /// May this step be taken here? `at` is None for a row that is still to be
    /// made. `DENIED` takes the control away. Any other reason keeps an edit that
    /// is already open and says why it cannot be sent.
    fn open(at: Option<&Self>, under: &Self::Under, step: Self::Step) -> Result<(), M::Refusal> {
        Self::open_under(under, step)?;
        if let Some(row) = at {
            row.open_row(step)?;
        }
        let from = at.map(Self::standing);
        if Self::transitions(step).iter().any(|&(f, _)| f == from) {
            Ok(())
        } else {
            Err(match from {
                Some(standing) => Self::closed(standing),
                None => M::DENIED,
            })
        }
    }
}
/// What the facts behind a command say about a step, such as the terms agreed
/// with one customer.
pub trait Asks<M: Resource, T: Steps<M>>
where
    T::Step: Copy + PartialEq + crate::fsm::Finite + serde::Serialize + Into<M::Atom>,
{
    fn may(&self, under: &T::Under, step: T::Step) -> Result<(), M::Refusal>;
}

/// Compares the row as it was with the row as it was saved.
#[cfg(not(target_arch = "wasm32"))]
type Landing =
    Box<dyn FnOnce(Option<serde_json::Value>, serde_json::Value) -> Result<(), String> + Send>;

/// The rule over the rows it stands on. It may still need facts.
type Rule<'a, M, C> =
    dyn FnOnce(&mut Stand<'_, M>, Option<uuid::Uuid>) -> Result<Next<'a, M, C>, String> + Send + 'a;
enum Next<'a, M: Resource, C> {
    Done(Decision<M, C>),
    /// The row is not open to this step where it stands now.
    Closed(M::Refusal),
    /// Read only once the rows are held and the permission covers them.
    Facts(Box<dyn WithFacts<M, C> + 'a>),
}

// Keep each operation paired with its own concrete Facts until the shared
// decision has consumed them. Only the resulting Change needs type erasure.
trait WithFacts<M: Resource, C>: Send {
    fn local(self: Box<Self>, model: &M) -> Decision<M, C>;
    #[cfg(not(target_arch = "wasm32"))]
    fn locked<'b>(
        self: Box<Self>,
        db: &'b mut Admission<'_, '_>,
    ) -> BoxFuture<'b, Result<Decision<M, C>, Error>>
    where
        Self: 'b;
}
struct Facts<'a, T, F>(&'a T, F);
impl<M: Resource, T, C, F> WithFacts<M, C> for Facts<'_, T, F>
where
    T: Load<M, Change = C>,
    F: FnOnce(T::Facts) -> Decision<M, C> + Send,
{
    fn local(self: Box<Self>, model: &M) -> Decision<M, C> {
        (self.1)(self.0.resident(model))
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn locked<'b>(
        self: Box<Self>,
        db: &'b mut Admission<'_, '_>,
    ) -> BoxFuture<'b, Result<Decision<M, C>, Error>>
    where
        Self: 'b,
    {
        Box::pin(async move {
            let (facts, incomplete) = db.load::<M, T>(self.0).await?;
            let decision = (self.1)(facts);
            Ok(if incomplete {
                decision.and(Err(M::DENIED))
            } else {
                decision
            })
        })
    }
}
struct Mapped<'a, M: Resource, C, D>(Box<dyn WithFacts<M, C> + 'a>, fn(C) -> D);
impl<M: Resource, C, D> WithFacts<M, D> for Mapped<'_, M, C, D> {
    fn local(self: Box<Self>, model: &M) -> Decision<M, D> {
        self.0.local(model).map(self.1)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn locked<'b>(
        self: Box<Self>,
        db: &'b mut Admission<'_, '_>,
    ) -> BoxFuture<'b, Result<Decision<M, D>, Error>>
    where
        Self: 'b,
    {
        Box::pin(async move { Ok(self.0.locked(db).await?.map(self.1)) })
    }
}

/// The first step that is not open here, if any.
fn steps_open<'a, M: Resource, C, B>(
    at: Option<&B>,
    under: &B::Under,
    steps: &[B::Step],
) -> Option<Next<'a, M, C>>
where
    B: Steps<M>,
    B::Step: Copy + PartialEq + crate::fsm::Finite + serde::Serialize + Into<M::Atom>,
{
    let reason = steps.iter().find_map(|&s| B::open(at, under, s).err())?;
    Some(match reason == M::DENIED {
        true => Next::Done(Err(reason)),
        false => Next::Closed(reason),
    })
}

// The native build checks the exact tuple, including the lock order. The
// browser has no SQL dependencies and gets the same typed closure.
#[doc(hidden)]
pub trait Checks<M, Rows> {}
#[cfg(not(target_arch = "wasm32"))]
impl<M: Resource, Rows, C: crate::pg::Persist<M, Steps: crate::pg::Statements<Inputs = Rows>>>
    Checks<M, Rows> for C
{
}
#[cfg(target_arch = "wasm32")]
impl<M, Rows, C> Checks<M, Rows> for C {}

/// A bound action describes an offer. Only the engine may run its transition.
pub struct Action<'a, M: Resource, C = <M as Resource>::Change> {
    pub(crate) label: &'static str,
    pub(crate) policy: Asked<M::Atom>,
    /// Empty for a new row. Locked in this order.
    rows: Vec<RowKey>,
    #[cfg(target_arch = "wasm32")]
    recover: Option<Box<dyn Fn() -> Option<C> + 'a>>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) landing: Option<Landing>,
    rule: Box<Rule<'a, M, C>>,
}
impl<'a, M: Resource, C: 'a> Action<'a, M, C> {
    fn over(
        rows: Vec<RowKey>,
        label: &'static str,
        policy: Policy<M::Atom>,
        rule: impl FnOnce(&mut Stand<'_, M>, Option<uuid::Uuid>) -> Result<Next<'a, M, C>, String>
        + Send
        + 'a,
    ) -> Self {
        Self {
            label,
            policy: Asked {
                policy,
                steps: vec![],
            },
            rows,
            #[cfg(target_arch = "wasm32")]
            recover: None,
            #[cfg(not(target_arch = "wasm32"))]
            landing: None,
            rule: Box::new(rule),
        }
    }
    /// What the command must have written, for a retry that no longer finds its
    /// row. Compared with the live rows, never used to write.
    pub fn recovers(self, #[allow(unused)] run: impl Fn() -> Option<C> + 'a) -> Self {
        #[cfg(target_arch = "wasm32")]
        return Self {
            recover: Some(Box::new(run)),
            ..self
        };
        #[cfg(not(target_arch = "wasm32"))]
        self
    }
    #[doc(hidden)]
    pub fn map<D: 'a>(self, wrap: fn(C) -> D) -> Action<'a, M, D> {
        let rule = self.rule;
        Action {
            label: self.label,
            policy: self.policy,
            rows: self.rows,
            #[cfg(target_arch = "wasm32")]
            recover: self
                .recover
                .map(|run| Box::new(move || run().map(wrap)) as Box<dyn Fn() -> _>),
            #[cfg(not(target_arch = "wasm32"))]
            landing: self.landing,
            rule: Box::new(move |stand, actor| {
                Ok(match rule(stand, actor)? {
                    Next::Done(result) => Next::Done(result.map(wrap)),
                    Next::Closed(reason) => Next::Closed(reason),
                    Next::Facts(more) => Next::Facts(Box::new(Mapped(more, wrap))),
                })
            }),
        }
    }

    /// Change or build on one row. The receipt can be another row type.
    ///
    /// A plan that requires inputs cannot bind an unchecked action.
    ///
    /// ```compile_fail,E0271
    /// use c1::{Action, Policy, Keyed, HasRows, Resource, Wire, pg::{Persist, Statements, FactSet}};
    /// fn unchecked<M, T, C>(key: T::Key, policy: Policy<M::Atom>, change: C)
    /// where M: Resource + HasRows<T>, T: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()>,
    ///   C: Persist<M, Row: Keyed<Step = ()>, Steps: Statements<Inputs=(FactSet<bool>,T)>> {
    ///     let _: Action<'_,M,C> = Action::on_row::<T>(key, "Update", policy, move |_| Ok(change));
    /// }
    /// ```
    pub fn on_row<T>(
        key: T::Key,
        label: &'static str,
        policy: Policy<M::Atom>,
        run: impl FnOnce(&T) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        T: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()>,
        M: HasRows<T>,
        C: Checks<M, (T,)> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        let keys = vec![RowKey::of::<M, T>(key)];
        Self::over(keys, label, policy, move |stand, _| {
            Ok(Next::Done(run(&*stand.row::<T>(key)?)))
        })
    }
    /// The caller is never a command field. Missing identity fails closed.
    pub fn on_row_as<T>(
        key: T::Key,
        label: &'static str,
        policy: Policy<M::Atom>,
        run: impl FnOnce(&T, uuid::Uuid) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        T: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()>,
        M: HasRows<T>,
        C: Checks<M, (T,)> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        let keys = vec![RowKey::of::<M, T>(key)];
        Self::over(keys, label, policy, move |stand, actor| {
            let row = stand.row::<T>(key)?;
            Ok(Next::Done(match actor {
                Some(actor) => run(&*row, actor),
                None => Err(M::DENIED),
            }))
        })
    }
    /// One row, and further facts the command's own input selects.
    pub fn on_row_with<T, I>(
        key: T::Key,
        label: &'static str,
        policy: Policy<M::Atom>,
        command: &'a I,
        run: impl FnOnce(&T, I::Facts) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        T: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()>,
        M: HasRows<T>,
        I: Load<M, Change = C>,
        C: Checks<M, (FactSet<I::Facts>, T)> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        let keys = vec![RowKey::of::<M, T>(key)];
        Self::over(keys, label, policy, move |stand, _| {
            let row = stand.row::<T>(key)?.into_owned();
            Ok(Next::Facts(Box::new(Facts(command, move |facts| {
                run(&row, facts)
            }))))
        })
    }

    /// Resolve both sides in declaration order before admitting a write.
    pub fn on_pair<A, B>(
        first: A::Key,
        second: Option<B::Key>,
        label: &'static str,
        policy: Policy<M::Atom>,
        run: impl FnOnce(&A, Option<&B>) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        A: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()>,
        B: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()>,
        M: HasRows<A> + HasRows<B>,
        C: Checks<M, (A, B)> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        let mut keys = vec![RowKey::of::<M, A>(first)];
        keys.extend(second.map(RowKey::of::<M, B>));
        Self::over(keys, label, policy, move |stand, _| {
            let a = stand.row::<A>(first)?;
            let Some(id) = second else {
                // An incomplete selection may explain a refusal, never issue a grant.
                return Ok(Next::Done(Err(run(&*a, None).err().unwrap_or(M::DENIED))));
            };
            Ok(Next::Done(match stand.other::<B>(id)? {
                Some(b) => run(&*a, Some(&*b)),
                None => Err(run(&*a, None).err().unwrap_or(M::DENIED)),
            }))
        })
    }
    /// Resolve both sides in declaration order, then load further facts when both are present.
    pub fn on_pair_with<A, B, I>(
        first: A::Key,
        second: Option<B::Key>,
        label: &'static str,
        policy: Policy<M::Atom>,
        command: &'a I,
        run: impl FnOnce(&A, Option<(&B, I::Facts)>) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        A: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()> + Send,
        B: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()> + Send,
        M: HasRows<A> + HasRows<B>,
        I: Load<M, Change = C>,
        C: Checks<M, (FactSet<I::Facts>, A, B)> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        let mut keys = vec![RowKey::of::<M, A>(first)];
        keys.extend(second.map(RowKey::of::<M, B>));
        Self::over(keys, label, policy, move |stand, _| {
            let a = stand.row::<A>(first)?.into_owned();
            let Some(id) = second else {
                return Ok(Next::Done(Err(run(&a, None).err().unwrap_or(M::DENIED))));
            };
            let Some(b) = stand.other::<B>(id)?.map(|b| b.into_owned()) else {
                return Ok(Next::Done(Err(run(&a, None).err().unwrap_or(M::DENIED))));
            };
            Ok(Next::Facts(Box::new(Facts(command, move |facts| {
                run(&a, Some((&b, facts)))
            }))))
        })
    }
    /// Change a row under another, with further facts. Without a second key it
    /// makes a new one.
    pub fn on_child_with<A, B, I>(
        parent: A::Key,
        row: Option<B::Key>,
        label: &'static str,
        policy: Policy<M::Atom>,
        command: &'a I,
        run: impl FnOnce(&A, Option<&B>, I::Facts) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        A: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()> + Send,
        B: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()> + Send,
        M: HasRows<A> + HasRows<B>,
        I: Load<M, Change = C>,
        C: Checks<M, (FactSet<I::Facts>, A, B)> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        let mut keys = vec![RowKey::of::<M, A>(parent)];
        keys.extend(row.map(RowKey::of::<M, B>));
        Self::over(keys, label, policy, move |stand, _| {
            let a = stand.row::<A>(parent)?.into_owned();
            let b = match row {
                Some(id) => stand.other::<B>(id)?.map(|b| b.into_owned()),
                None => None,
            };
            Ok(Next::Facts(Box::new(Facts(command, move |facts| {
                run(&a, b.as_ref(), facts)
            }))))
        })
    }
    /// Take steps on a row that has a status, or make a new one with them. The
    /// engine asks the row about each before the rule runs, the person for the
    /// right to each, and the facts. The other ways to stand on a row, and to make
    /// one, refuse a row with a status, so a step cannot be left out.
    ///
    /// ```compile_fail,E0271
    /// use c1::{Action, Policy, Keyed, HasRows, Resource, Wire, pg::{Persist, Statements}};
    /// fn left_out<M, T, C>(key: T::Key, policy: Policy<M::Atom>, change: C)
    /// where M: Resource + HasRows<T>, C: Persist<M, Row: Keyed<Step = ()>, Steps: Statements<Inputs=(T,)>>,
    ///   T: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = u8> {
    ///     let _: Action<'_,M,C> = Action::on_row::<T>(key, "Update", policy, move |_| Ok(change));
    /// }
    /// ```
    pub fn on_step_with<A, B, I>(
        parent: A::Key,
        row: B::Key,
        label: &'static str,
        policy: Policy<M::Atom>,
        command: &'a I,
        run: impl FnOnce(&A, B, I::Facts) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        A: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()> + Send,
        B: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static> + Steps<M, Under = A> + Send,
        B::Step:
            Copy + PartialEq + crate::fsm::Finite + serde::Serialize + Into<M::Atom> + Send + Sync,
        M: HasRows<A> + HasRows<B>,
        I: Load<M, Change = C, Facts: Asks<M, B>>,
        C: Checks<M, (FactSet<I::Facts>, A, B)> + crate::Effect<M, Row = B>,
    {
        let steps = command.steps();
        debug_assert!(
            !steps.is_empty() && steps.iter().all(|s| I::STEPS.contains(s)),
            "Operation::steps() must be a non-empty subset of Operation::STEPS"
        );
        let keys = vec![RowKey::of::<M, A>(parent), RowKey::of::<M, B>(row)];
        Self::over(keys, label, policy, move |stand, _| {
            let a = stand.row::<A>(parent)?.into_owned();
            let Some(b) = stand.other::<B>(row)? else {
                return Ok(Next::Done(Err(M::DENIED)));
            };
            let b = b.into_owned();
            Ok(
                steps_open::<M, C, B>(Some(&b), &a, steps).unwrap_or_else(|| {
                    Next::Facts(Box::new(Facts(command, move |facts: I::Facts| {
                        steps.iter().try_for_each(|&s| facts.may(&a, s))?;
                        run(&a, b, facts)
                    })))
                }),
            )
        })
        .taking::<B>(steps)
    }
    /// Make a new row that has a status, under another row.
    ///
    /// Standing on the parent alone does not say which step makes the row.
    ///
    /// ```compile_fail,E0271
    /// use c1::{Action, Policy, Keyed, HasRows, Resource, Wire, pg::{Persist, Statements}};
    /// fn left_out<M, T, C>(key: T::Key, policy: Policy<M::Atom>, change: C)
    /// where M: Resource + HasRows<T>, C: Persist<M, Row: Keyed<Step = u8>, Steps: Statements<Inputs=(T,)>>,
    ///   T: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()> {
    ///     let _: Action<'_,M,C> = Action::on_row::<T>(key, "Add", policy, move |_| Ok(change));
    /// }
    /// ```
    pub fn begin_with<A, B, I>(
        parent: A::Key,
        label: &'static str,
        policy: Policy<M::Atom>,
        command: &'a I,
        run: impl FnOnce(&A, I::Facts) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        A: Wire + Keyed<Key: Into<uuid::Uuid> + Send + 'static, Step = ()> + Send,
        B: Wire + Steps<M, Under = A>,
        B::Step:
            Copy + PartialEq + crate::fsm::Finite + serde::Serialize + Into<M::Atom> + Send + Sync,
        M: HasRows<A> + HasRows<B>,
        I: Load<M, Change = C, Facts: Asks<M, B>>,
        C: Checks<M, (FactSet<I::Facts>, A)> + crate::Effect<M, Row = B>,
    {
        let steps = command.steps();
        debug_assert!(
            !steps.is_empty() && steps.iter().all(|s| I::STEPS.contains(s)),
            "Operation::steps() must be a non-empty subset of Operation::STEPS"
        );
        let keys = vec![RowKey::of::<M, A>(parent)];
        Self::over(keys, label, policy, move |stand, _| {
            let a = stand.row::<A>(parent)?.into_owned();
            Ok(steps_open::<M, C, B>(None, &a, steps).unwrap_or_else(|| {
                Next::Facts(Box::new(Facts(command, move |facts: I::Facts| {
                    steps.iter().try_for_each(|&s| facts.may(&a, s))?;
                    run(&a, facts)
                })))
            }))
        })
        .taking::<B>(steps)
    }
    /// The person needs the right to each step, and the saved row must land on
    /// an exact `(was, now)` edge declared for one of those steps.
    fn taking<B>(mut self, steps: &'static [B::Step]) -> Self
    where
        B: Wire + Steps<M>,
        B::Step: Copy + PartialEq + crate::fsm::Finite + serde::Serialize + Into<M::Atom> + Sync,
    {
        self.policy.steps = steps.iter().map(|&s| s.into()).collect();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.landing = Some(Box::new(move |was, now| {
                let read = |v| serde_json::from_value::<B>(v).map_err(|e| e.to_string());
                let was = was.map(read).transpose()?.map(|row| row.standing());
                let now = read(now)?.standing();
                if steps
                    .iter()
                    .any(|&s| B::transitions(s).contains(&(was, now)))
                {
                    return Ok(());
                }
                let was = serde_json::to_string(&was).unwrap_or_default();
                let now = serde_json::to_string(&now).unwrap_or_default();
                let named = serde_json::to_string(steps).unwrap_or_default();
                Err(format!(
                    "leaves the row at {was} -> {now}, which is not declared for steps {named}"
                ))
            }));
        }
        self
    }
    pub fn create(
        label: &'static str,
        policy: Policy<M::Atom>,
        run: impl Fn() -> Decision<M, C> + Send + Copy + 'a,
    ) -> Self
    where
        C: Checks<M, ()> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        #[allow(unused_mut)]
        let mut action = Self::over(vec![], label, policy, move |_, _| Ok(Next::Done(run())));
        #[cfg(target_arch = "wasm32")]
        {
            action.recover = Some(Box::new(move || run().ok()));
        }
        action
    }
    /// Resolve workspace facts before creating a record with no parent.
    /// The statement plan must declare the same inputs.
    ///
    /// ```compile_fail,E0271
    /// use c1::{Action, Policy, Resource, pg::{Load, Persist, Statements}};
    /// fn omitted<M: Resource, T: Load<M, Change: Persist<M, Row: Keyed<Step = ()>, Steps: Statements<Inputs=()>>>>(
    ///     cmd: &T, policy: Policy<M::Atom>,
    /// ) {
    ///     let _: Action<'_,M,T::Change> = Action::create_with("Create", policy, cmd, |_| Err(M::DENIED));
    /// }
    /// ```
    pub fn create_with<T: Load<M, Change = C>>(
        label: &'static str,
        policy: Policy<M::Atom>,
        command: &'a T,
        run: impl FnOnce(T::Facts) -> Decision<M, C> + Send + 'a,
    ) -> Self
    where
        C: Checks<M, (FactSet<T::Facts>,)> + crate::Effect<M, Row: Keyed<Step = ()>>,
    {
        Self::over(vec![], label, policy, move |_, _| {
            Ok(Next::Facts(Box::new(Facts(command, run))))
        })
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn guards(&self) -> &[RowKey] {
        &self.rows
    }
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) async fn verified(
        self,
        permissions: &Permissions<M::Atom>,
        actor: uuid::Uuid,
        locked: Vec<serde_json::Value>,
        db: &mut Admission<'_, '_>,
    ) -> Result<Decision<M, C>, Error> {
        let mut stand = Stand {
            source: Source::<M>::Locked(locked.into_iter()),
            rows: Vec::new(),
        };
        let next = (self.rule)(&mut stand, Some(actor))?;
        // Whose rows they are is only known now. Nothing has been written.
        if !self.policy.allows(permissions, &stand.rows) {
            return Ok(Err(M::DENIED));
        }
        match next {
            Next::Done(result) => Ok(result),
            Next::Closed(reason) => Ok(Err(reason)),
            Next::Facts(more) => more.locked(db).await,
        }
    }
    /// Run the read-only admission check against a resident model.
    pub fn check(self, model: &M) -> Result<C, M::Refusal> {
        self.offered(model).0
    }
    pub(crate) fn propose(self, model: &M) -> Decision<M, C> {
        self.offered(model).0
    }
    /// With whether it was the row's status that refused.
    pub(crate) fn offered(self, model: &M) -> (Decision<M, C>, bool) {
        let denied = (Err(M::DENIED), false);
        if !self.policy.possible(model.permissions()) {
            return denied;
        }
        let mut stand = Stand {
            source: Source::Resident(model),
            rows: Vec::new(),
        };
        let Ok(next) = (self.rule)(&mut stand, model.actor_id()) else {
            return denied;
        };
        if !self.policy.allows(model.permissions(), &stand.rows) {
            return denied;
        }
        match next {
            Next::Done(result) => (result, false),
            Next::Closed(reason) => (Err(reason), true),
            Next::Facts(more) => (more.local(model), false),
        }
    }
    #[doc(hidden)]
    pub fn record(&self, relation: &str) -> Option<uuid::Uuid> {
        let row = self.rows.iter().find(|row| row.relation == relation)?;
        Some(row.id)
    }
    pub(crate) fn subject(&self) -> Subject {
        self.rows
            .first()
            .map_or(Subject::New, |row| Subject::Row(row.relation, row.id))
    }
    /// What a command that already committed must have written, without its rows.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn recover(self) -> Option<C> {
        self.recover.and_then(|run| run())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn a_permission_reaches_as_far_as_it_says() {
        let raw = json!({"read":true,"sell":false,"write":"own"});
        let grants: Permissions<String> = serde_json::from_value(raw).unwrap();
        // Absent and false are canonical equivalents, so PartialEq matches semantics.
        assert_eq!(json!(grants), json!({"read":true,"write":"own"}));
        let same: Permissions<String> =
            serde_json::from_value(json!({"read":true,"write":"own"})).unwrap();
        assert_eq!(grants, same);
        let grants = Permissions::from_map(BTreeMap::from([
            ("read", Reach::Whole),
            ("sell", Reach::Nothing),
            ("write", Reach::Own),
        ]));
        for (policy, own, other) in [
            (Policy::Covers(&["read"]), true, true),
            (Policy::Covers(&["read", "write"]), true, false),
            (Policy::Whole(&["read"]), true, true),
            (Policy::Whole(&["read", "write"]), false, false),
            (Policy::Covers(&["read", "sell"]), false, false),
            (Policy::Covers(&["read", "missing"]), false, false),
            (Policy::Covers(&[]), false, false),
        ] {
            assert_eq!(policy.allows(&grants, true), own);
            assert_eq!(policy.allows(&grants, false), other);
        }
        // An unknown answer is refused, never read as yes or no.
        for odd in [
            json!("all"),
            json!(1),
            json!(null),
            json!({}),
            json!(["not-a-uuid"]),
        ] {
            assert!(serde_json::from_value::<Permissions<String>>(json!({"read":odd})).is_err());
        }
        // Reach::Owners serializes as sorted UUID strings and covers mine || owner in set.
        let rep_a = uuid::Uuid::from_u128(1);
        let rep_b = uuid::Uuid::from_u128(2);
        let raw = json!({"read": [rep_b, rep_a], "edit": [rep_a]});
        let branch: Permissions<String> = serde_json::from_value(raw).unwrap();
        assert_eq!(
            json!(branch),
            json!({"read": [rep_a.to_string(), rep_b.to_string()], "edit": [rep_a.to_string()]})
        );
        let branch = Permissions::from_map(BTreeMap::from([
            ("read", Reach::Owners(BTreeSet::from([rep_a, rep_b]))),
            ("edit", Reach::Owners(BTreeSet::from([rep_a]))),
        ]));
        let covers = Policy::Covers(&["edit"]);
        let whole = Policy::Whole(&["edit"]);
        assert!(covers.possible(&branch));
        assert!(!whole.possible(&branch));
        assert!(covers.allows_owner(&branch, true, None));
        assert!(covers.allows_owner(&branch, false, Some(rep_a)));
        assert!(!covers.allows_owner(&branch, false, Some(rep_b)));
        assert!(!covers.allows_owner(&branch, false, None));
        assert!(!covers.allows_rows(&branch, &[(false, Some(rep_a)), (false, Some(rep_b))]));
        assert!(covers.allows_rows(&branch, &[(true, None), (false, Some(rep_a))]));
    }
}
