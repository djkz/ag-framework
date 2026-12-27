//! A command checks a typed change. Its effect names the resident row that
//! settles the edit. Only the generated dispatcher erases those distinctions.
use crate::{Action, Keyed, Observation, Resource};
#[cfg(not(target_arch = "wasm32"))]
use crate::{
    HasRows,
    pg::{Admission, Error, Persist, Statements, Write},
};
use serde::Serialize;
use uuid::Uuid;

pub trait Operation<M: Resource>: Sized {
    type Change: Effect<M>;
    /// Maximum set of steps this command may take on a stepped row. Required for
    /// every command targeting a `#[steps(...)]` row and verified statically.
    const STEPS: &'static [<<Self::Change as Effect<M>>::Row as Keyed>::Step] = &[];
    /// Active steps for this command instance (must be a subset of `Self::STEPS`).
    fn steps(&self) -> &'static [<<Self::Change as Effect<M>>::Row as Keyed>::Step] {
        Self::STEPS
    }
    /// Opt into Current when confirming a prefilled answer is itself an action.
    const SUBMIT: crate::form::Submit = crate::form::Submit::Changed;
    /// True when this command carries write-only secret material (e.g. SSN, FEIN,
    /// hosted session tokens) that must never be persisted to browser sessionStorage
    /// or stored unredacted in Postgres `receipts.command`.
    const SECRET: bool = false;
    /// Return a redacted copy safe for durable `receipts.command` storage and
    /// idempotent replay comparison. Defaults to cloning `self` unchanged.
    fn redact_for_storage(&self) -> Self
    where
        Self: Clone,
    {
        self.clone()
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn protocols() -> Result<Vec<crate::fsm::Report>, String> {
        Ok(vec![])
    }
    /// A paired input trace declares a calculated output to exercise on a page.
    /// The full suite must observe a changed output on the same committed edit.
    #[cfg(not(target_arch = "wasm32"))]
    fn trace_inputs() -> Result<Vec<crate::input::Trace>, String> {
        Ok(vec![])
    }
    fn bind(&self) -> Action<'_, M, Self::Change>;
    /// Which part of the row this edits, when one command serves several.
    fn part(&self) -> &'static str {
        ""
    }
    /// The edit that takes this one back.
    fn inverse(&self) -> Option<Self> {
        None
    }
    /// The record as it is now, and the same choice made over it.
    fn rebase(&self, _model: &M) -> Option<(Self, Self)> {
        None
    }
}

/// Additional facts for commands whose inputs depend on the submitted choice.
/// Only the model supplies local facts. The controller supplies locked facts.
pub trait Inputs<M: Resource>: Operation<M> + Sync {
    type Facts: Send + 'static;
    fn resident(&self, book: &M) -> Self::Facts;
}

/// The version a row has now. It tells a page that its save arrived. It says
/// nothing about what the person saw.
/// The row's current version, taken from the locked row to guard the SQL update
/// and tell the page which revision its save produced. Never sent by the client
/// as a substitute for [`Was`].
///
/// ```
/// use c1::{RowVersion, Was};
/// let row_version = 3;
/// let current_name = "North".to_owned();
/// let seen = Was("North".to_owned());
/// let name = seen.then(&current_name, "South".to_owned()).unwrap();
/// let version = RowVersion::of(row_version);
/// assert_eq!(version.next(3), Some(4));
/// assert_eq!(*name, "South");
/// ```
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct RowVersion(i32);
impl RowVersion {
    pub fn of(current: i32) -> Self {
        Self(current)
    }

    /// Raw integer revision counter.
    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Bind an update to a client-observed revision: returns `Some(self)`
    /// (for `.versioned()`) only when the locked row is still at `expected`.
    pub fn expect(self, expected: Self) -> Option<Self> {
        (self.0 == expected.0).then_some(self)
    }

    /// The version this edit creates, while the row is still the one it stood on.
    #[doc(hidden)]
    pub fn next(self, live: i32) -> Option<i32> {
        (self.0 == live).then_some(live + 1)
    }

    #[doc(hidden)]
    pub fn written(self) -> i32 {
        self.0 + 1
    }

    /// The version that led to this one.
    #[doc(hidden)]
    pub fn before(written: i32) -> Self {
        Self(written - 1)
    }

    #[doc(hidden)]
    pub fn observe(self, live: i32, matches: bool) -> Observation {
        crate::revision(self.0, live, matches)
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl crate::pg::Storage for RowVersion {
    type Stored = i32;
    fn to_stored(&self) -> Result<i32, crate::pg::Error> {
        Ok(self.0)
    }
}

/// The value a person saw when their edit began. The request carries it beside
/// the new one, so only a change of that same value can refuse the edit.
///
/// ```
/// use c1::Was;
/// let seen = Was("Corn");
/// assert_eq!(*seen.then(&"Corn", "Rice").unwrap(), "Rice");
/// // Someone else changed it meanwhile. Asking for the old value back is an edit too.
/// assert!(seen.then(&"Wheat", "Rice").is_none());
/// assert!(seen.then(&"Wheat", "Corn").is_none());
/// // A form with several values left this one alone, so theirs stays.
/// assert_eq!(*seen.then_or_theirs(&"Wheat", "Corn").unwrap(), "Wheat");
/// assert!(seen.then_or_theirs(&"Wheat", "Rice").is_none());
///
/// #[derive(serde::Deserialize)]
/// struct Request { acres: Was<Option<i32>> }
/// assert!(serde_json::from_str::<Request>(r#"{"acres":null}"#).unwrap().acres == Was(None));
/// assert!(serde_json::from_str::<Request>("{}").is_err());
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[cfg_attr(not(target_arch = "wasm32"), derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct Was<T>(pub T);
// A request that leaves it out is unreadable, even for a value that can be empty.
impl<'de, T: serde::de::DeserializeOwned> serde::Deserialize<'de> for Was<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let sent = serde_json::Value::deserialize(d)?;
        serde_json::from_value(sent)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}
impl<T: Clone + PartialEq> Was<T> {
    /// What to save over the value the row has now. None: it changed meanwhile.
    pub fn then(&self, now: &T, next: T) -> Option<Checked<T>> {
        (*now == self.0).then_some(Checked {
            value: next,
            theirs: false,
        })
    }
    /// The same for one of several values in a form. One the person left alone
    /// keeps what the row has now.
    pub fn then_or_theirs(&self, now: &T, next: T) -> Option<Checked<T>> {
        match next == self.0 {
            true => Some(Checked {
                value: now.clone(),
                theirs: true,
            }),
            false => self.then(now, next),
        }
    }
}

/// A new value for a column, compared with what the person saw. Only [`Was`]
/// makes one.
///
/// ```compile_fail,E0451
/// let unseen = c1::Checked { value: "Rice", theirs: false };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checked<T> {
    value: T,
    theirs: bool,
}
impl<T: Serialize> Serialize for Checked<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.value.serialize(s)
    }
}
impl<T: PartialEq> Checked<T> {
    /// The row holds this edit. A value the person left alone can be anything.
    #[doc(hidden)]
    pub fn landed(&self, live: &T) -> bool {
        self.theirs || self.value == *live
    }
}
impl<T> std::ops::Deref for Checked<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl<T: crate::pg::Storage> crate::pg::Storage for Checked<T> {
    type Stored = T::Stored;
    const NULLABLE: bool = T::NULLABLE;
    const SEEN: bool = true;
    fn document() -> Option<serde_json::Value> {
        T::document()
    }
    fn to_stored(&self) -> Result<Self::Stored, crate::pg::Error> {
        self.value.to_stored()
    }
    fn to_pg(&self) -> Result<crate::pg::PgValue, crate::pg::Error> {
        self.value.to_pg()
    }
}

pub trait Effect<M: Resource>: Send + Sync + 'static {
    type Row: Keyed<Key: From<Uuid> + Into<Uuid>>;
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(hidden)]
    const RECEIPT_CHECK: Option<crate::pg::ReceiptCheck> = None;
    /// Every value it saves was compared with what the person saw. An open form
    /// then goes on when anything else in the row changes.
    #[doc(hidden)]
    const COMPARES: bool = false;
    fn observe(&self, model: &M, receipt: <Self::Row as Keyed>::Key) -> Observation;
    /// The model once this change commits. None waits for the server.
    fn predict(&self, _model: &M) -> Option<M> {
        None
    }
    /// The row version this change writes. The receipt and every reply carry it,
    /// because only the server knows which version it really followed.
    fn writes(&self) -> Option<i32> {
        None
    }
    /// The server wrote this version. Another edit of the row can have come first.
    #[doc(hidden)]
    fn wrote(&mut self, _version: i32) {}
    /// The model already includes that version of the row, or has lost the row.
    fn reached(&self, _model: &M, _version: i32) -> bool {
        true
    }
}

/// Implemented by the command enum. Each arm retains its input and output
/// types until the last possible moment.
pub trait Dispatch<M: Resource>: Sized {
    type Change: Send + Sync + 'static;
    fn action(&self) -> Action<'_, M, Self::Change>;
    fn observe(change: &Self::Change, model: &M, receipt: Uuid) -> Observation;
    fn predict(change: &Self::Change, model: &M) -> Option<M>;
    fn name(&self) -> &'static str;
    fn part(&self) -> &'static str;
    /// The row it changes, among those it stands on. Two on one page are two edits.
    fn record(&self) -> Option<Uuid>;
    fn inverse(&self) -> Option<Self>;
    fn rebase(&self, model: &M) -> Option<(Self, Self)>;
    fn writes(change: &Self::Change) -> Option<i32>;
    fn wrote(change: &mut Self::Change, version: i32);
    fn reached(change: &Self::Change, model: &M, version: i32) -> bool;
    fn submission(&self) -> crate::form::Submit;
    fn compares(&self) -> bool;
    /// True when this command carries write-only secrets and must skip sessionStorage.
    fn is_secret(&self) -> bool {
        false
    }
    /// Return a storage-safe redacted copy for `receipts.command` and replay comparison.
    fn redact_for_storage(&self) -> Self
    where
        Self: Clone,
    {
        self.clone()
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn contracts() -> Vec<Contract>;
    #[cfg(not(target_arch = "wasm32"))]
    fn form_field(&mut self, _name: &str) -> Option<&mut String> {
        None
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn probe_input(&self, _model: &M) -> Result<Option<crate::input::Evidence>, String> {
        Ok(None)
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn persist(
        change: Self::Change,
        grant: Admission<'_, '_>,
    ) -> impl Future<Output = Result<Write<M::Refusal>, Error>> + Send;
}

/// A structured editor changes only this part of the command.
#[derive(Serialize)]
pub struct DraftBinding {
    #[serde(skip_serializing_if = "<[crate::form::Property]>::is_empty")]
    pub fields: &'static [crate::form::Property],
    pub property: &'static str,
    pub value: &'static str,
}
#[derive(Serialize)]
pub struct Contract {
    pub action: &'static str,
    pub submit: crate::form::Submit,
    pub input: &'static str,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    pub(crate) change_id: std::any::TypeId,
    #[cfg(not(target_arch = "wasm32"))]
    pub conditional: bool,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inputs: Option<&'static str>,
    pub change: &'static str,
    pub receipt: &'static str,
    pub result: &'static str,
    pub relation: &'static str,
    /// Its rows have a status, so a command that makes or changes one names a step.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) stepped: bool,
    /// Steps declared on this command when targeting a stepped row.
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    /// Reads the row back once it is saved, to see where it stands.
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    pub(crate) landed: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_check: Option<crate::pg::ReceiptCheck>,
    pub field: Option<Field>,
    pub draft: Option<DraftBinding>,
    #[serde(skip)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) trace_inputs: fn() -> Result<Vec<crate::input::Trace>, String>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) traces: Vec<crate::input::Trace>,
    #[serde(skip)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) protocols: fn() -> Result<Vec<crate::fsm::Report>, String>,
    #[serde(skip)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) generated_probes: Option<usize>,
    #[serde(skip)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) declarations: fn() -> Vec<crate::pg::Declaration>,
    #[serde(skip)]
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) guards: fn() -> Vec<crate::pg::Guard>,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) statements: Vec<crate::pg::Compiled>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) holds: crate::pg::Holds,
}
#[derive(Serialize)]
pub struct Field {
    pub name: &'static str,
    pub label: &'static str,
    #[cfg(not(target_arch = "wasm32"))]
    pub examples: usize,
    #[cfg(not(target_arch = "wasm32"))]
    pub storage: &'static str,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    pub(crate) verify: fn() -> Result<(), String>,
    pub codec: &'static str,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    pub(crate) accepts: fn(&tokio_postgres::types::Type) -> bool,
}
#[cfg(not(target_arch = "wasm32"))]
impl Contract {
    pub(crate) fn verify_probes(
        &self,
        declarations: &[crate::pg::Declaration],
    ) -> Result<(), String> {
        if declarations.iter().any(|(_, _, s)| s.probe()) != self.inputs.is_some() {
            return Err(format!(
                "{}: lock and exists steps require @inputs and vice versa",
                self.action
            ));
        }
        if let Some(count) = self.generated_probes {
            if declarations.len() < count {
                return Err(format!(
                    "{}: expected at least {count} generated probe declarations, found {}",
                    self.action,
                    declarations.len()
                ));
            }
            for (i, (step, _, stmt)) in declarations.iter().enumerate() {
                if i < count && !stmt.probe() {
                    return Err(format!(
                        "{}.{step}: generated probe prefix requires a probe statement",
                        self.action
                    ));
                }
                if i >= count && stmt.probe() {
                    return Err(format!(
                        "{}.{step}: c1::facts! tail must be write-only (cannot declare probe after generated prefix)",
                        self.action
                    ));
                }
            }
        }
        Ok(())
    }
    pub(crate) fn verify_input(&self) -> Result<bool, String> {
        self.verify_probes(&(self.declarations)())?;
        let Some(field) = &self.field else {
            return Ok(false);
        };
        (field.verify)().map_err(|e| format!("{}.{} · {e}", self.action, field.name))?;
        Ok(field.examples != 0)
    }

    pub fn of<M, T>(action: &'static str, field: Option<Field>, draft: Option<DraftBinding>) -> Self
    where
        M: Resource + HasRows<<T::Change as Effect<M>>::Row>,
        T: Operation<M>,
        T::Change: Persist<M>,
    {
        use std::any::type_name;
        let stepped = std::any::TypeId::of::<<<T::Change as Effect<M>>::Row as Keyed>::Step>()
            != std::any::TypeId::of::<()>();
        let steps = if stepped {
            T::STEPS
                .iter()
                .map(|step| {
                    serde_json::to_value(step)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                        .unwrap_or_default()
                })
                .collect()
        } else {
            vec![]
        };
        Self {
            action,
            submit: T::SUBMIT,
            input: type_name::<T>(),
            change_id: std::any::TypeId::of::<T::Change>(),
            conditional: <T::Change as Persist<M>>::ON_MISS.is_some(),
            inputs: <T::Change as Persist<M>>::Steps::inputs(),
            change: type_name::<T::Change>(),
            receipt: type_name::<<<T::Change as Effect<M>>::Row as Keyed>::Key>(),
            result: type_name::<<T::Change as Effect<M>>::Row>(),
            relation: <M as HasRows<<T::Change as Effect<M>>::Row>>::RELATION,
            stepped,
            steps,
            landed: None,
            receipt_check: <T::Change as Effect<M>>::RECEIPT_CHECK,
            field,
            draft,
            protocols: T::protocols,
            trace_inputs: T::trace_inputs,
            traces: vec![],
            guards: <T::Change as Persist<M>>::Steps::guards,
            generated_probes: <T::Change as Persist<M>>::Steps::GENERATED_PROBES,
            declarations: <T::Change as Persist<M>>::Steps::declarations,
            statements: vec![],
            holds: Default::default(),
        }
    }
}
