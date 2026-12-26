use crate::{RowEdit, Wire};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
pub trait Keyed {
    type Key: Copy + Ord;
    /// What can happen to a row that has a status. An action on such a row
    /// names its step, and `Steps` says whether the row is open to it.
    type Step: Serialize + 'static;
    #[doc(hidden)]
    const CALCULATIONS: &'static [crate::Calculation] = &[];
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    fn step_graph() -> Option<crate::pg::StepGraph> {
        None
    }
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    fn fields() -> Vec<crate::pg::RowField> {
        vec![]
    }
    /// Columns a book may lack. Any other must come from the read view.
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    fn may_be_absent() -> &'static [&'static str] {
        &[]
    }
    fn key(&self) -> Self::Key;
    /// Whose row it is, for a view that says so. Rows without an owner belong
    /// to the workspace, and only a permission over all of it covers them.
    fn mine(&self) -> bool {
        false
    }
    /// The row's owner UUID, when the row struct declares `owner_id`.
    /// Enables `Reach::Owners` (sub-team / branch group) authorization.
    fn owner(&self) -> Option<uuid::Uuid> {
        None
    }
}

/// A row may contribute to a named group. Only row-local facts belong here.
pub trait Membership<T>: Ord + Copy {
    fn group(row: &T) -> Option<Self>;
}
impl<T> Membership<T> for () {
    fn group(_: &T) -> Option<()> {
        None
    }
}

pub struct Rows<T: Keyed, I: Membership<T> = ()>(Arc<Index<T, I>>);
const BLOCK: usize = 64;
struct Index<T: Keyed, I: Membership<T>> {
    rows: Vec<Arc<[T]>>,
    keys: Arc<BTreeMap<T::Key, usize>>,
    counts: BTreeMap<I, usize>,
}
impl<T: Keyed, I: Membership<T>> Clone for Rows<T, I> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T: Keyed + PartialEq, I: Membership<T>> PartialEq for Rows<T, I> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
            || (self.0.rows == other.0.rows
                && self.0.counts == other.0.counts
                && self.0.keys == other.0.keys)
    }
}
impl<T: Keyed + Serialize, I: Membership<T>> Serialize for Rows<T, I> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.iter())
    }
}
impl<'de, T: Deserialize<'de> + Keyed, I: Membership<T>> Deserialize<'de> for Rows<T, I> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rows = Vec::<T>::deserialize(deserializer)?;
        let mut counts = BTreeMap::new();
        for row in &rows {
            if let Some(group) = I::group(row) {
                *counts.entry(group).or_default() += 1
            }
        }
        Self::build(rows, counts).ok_or_else(|| {
            D::Error::custom(format!("Duplicate {} identity", std::any::type_name::<T>()))
        })
    }
}
impl<T: Keyed, I: Membership<T>> Rows<T, I> {
    fn build(rows: Vec<T>, counts: BTreeMap<I, usize>) -> Option<Self> {
        let keys: BTreeMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.key(), i))
            .collect();
        (keys.len() == rows.len()).then(|| {
            let mut source = rows.into_iter();
            let mut blocks = Vec::with_capacity(source.len().div_ceil(BLOCK));
            while source.len() != 0 {
                blocks.push(Arc::from(source.by_ref().take(BLOCK).collect::<Vec<_>>()));
            }
            Self(Arc::new(Index {
                rows: blocks,
                keys: Arc::new(keys),
                counts,
            }))
        })
    }
    #[doc(hidden)]
    pub fn locate(&self, key: T::Key) -> Option<(usize, &T)> {
        let i = *self.0.keys.get(&key)?;
        Some((i, &self.0.rows[i / BLOCK][i % BLOCK]))
    }
    pub fn get(&self, key: T::Key) -> Option<&T> {
        self.locate(key).map(|(_, row)| row)
    }
    /// Same position, same key. Other blocks and the index stay shared.
    #[doc(hidden)]
    pub fn put(&mut self, row: T) -> Option<()>
    where
        T: Clone,
    {
        let (at, old) = self.locate(row.key())?;
        let mut counts = self.0.counts.clone();
        if let Some(group) = I::group(old) {
            let count = counts.get_mut(&group)?;
            *count -= 1;
            if *count == 0 {
                counts.remove(&group);
            }
        }
        if let Some(group) = I::group(&row) {
            *counts.entry(group).or_default() += 1;
        }
        let mut rows = self.0.rows.clone();
        Arc::make_mut(&mut rows[at / BLOCK])[at % BLOCK] = row;
        *self = Self(Arc::new(Index {
            rows,
            keys: self.0.keys.clone(),
            counts,
        }));
        Some(())
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.into_iter()
    }
    /// The caller has established a complete collection, including the
    /// widening permission for an owned relation. A personal read cannot.
    #[doc(hidden)]
    pub fn check_count<C: Keyed, J: Membership<C>>(
        &self,
        children: &Rows<C, J>,
        parent: fn(&C) -> T::Key,
        includes: fn(&C) -> bool,
        expected: fn(&T) -> u32,
    ) -> Result<(), &'static str> {
        let mut counts = BTreeMap::new();
        for child in children {
            let key = parent(child);
            if self.get(key).is_none() {
                return Err("Incomplete reference");
            }
            if includes(child) {
                *counts.entry(key).or_insert(0usize) += 1;
            }
        }
        for row in self {
            if counts.get(&row.key()).copied().unwrap_or(0) != expected(row) as usize {
                return Err("Incomplete collection count");
            }
        }
        Ok(())
    }
    pub fn count(&self, group: I) -> usize {
        self.0.counts.get(&group).copied().unwrap_or(0)
    }
}
impl<'a, T: Keyed, I: Membership<T>> IntoIterator for &'a Rows<T, I> {
    type Item = &'a T;
    type IntoIter =
        std::iter::FlatMap<std::slice::Iter<'a, Arc<[T]>>, &'a [T], fn(&'a Arc<[T]>) -> &'a [T]>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.rows.iter().flat_map(AsRef::as_ref)
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Keyed, I: Membership<T>> Rows<T, I> {
    #[doc(hidden)]
    pub fn position(&self, key: uuid::Uuid) -> Option<usize>
    where
        T::Key: serde::de::DeserializeOwned,
    {
        let key = serde_json::from_value(serde_json::json!(key)).ok()?;
        self.0.keys.get(&key).copied()
    }
}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Keyed + PartialEq + Serialize, I: Membership<T>> Rows<T, I>
where
    T::Key: Serialize,
{
    /// Use the existing identity index. A changed relative order among unchanged
    /// records needs a new snapshot, since a patch only positions touched rows.
    #[doc(hidden)]
    pub fn diff(
        &self,
        next: &Self,
        target: Option<uuid::Uuid>,
        relation: &str,
        edits: &mut Vec<RowEdit>,
    ) -> Option<()> {
        if Arc::ptr_eq(&self.0, &next.0) {
            return Some(());
        }
        let mut put = vec![];
        let mut remove = vec![];
        let aligned = self.0.keys.len() == next.0.keys.len()
            && self.iter().zip(next).all(|(a, b)| a.key() == b.key());
        if aligned {
            for (i, (a, b)) in self.iter().zip(next).enumerate() {
                if a != b {
                    put.push((i, serde_json::to_value(b).ok()?))
                }
            }
        } else {
            for key in self.0.keys.keys().filter(|k| !next.0.keys.contains_key(k)) {
                remove.push(serde_json::to_value(key).ok()?.as_str()?.to_owned());
            }
            let mut last = None;
            for (i, b) in next.iter().enumerate() {
                if self.get(b.key()) == Some(b) {
                    let at = self.0.keys[&b.key()];
                    if last.is_some_and(|previous| previous >= at) {
                        return None;
                    }
                    last = Some(at);
                } else {
                    put.push((i, serde_json::to_value(b).ok()?));
                }
            }
        }
        if !put.is_empty() || !remove.is_empty() {
            edits.push(RowEdit {
                target,
                relation: relation.to_owned(),
                remove,
                put,
            });
        }
        Some(())
    }
}

impl RowEdit {
    /// Generated bindings pass the appropriate typed collection. Stage all
    /// replacements against one base, then publish the new index atomically.
    #[doc(hidden)]
    pub fn update<T: Keyed + Wire, I: Membership<T>>(self, rows: &mut Rows<T, I>) -> Option<()>
    where
        T::Key: serde::de::DeserializeOwned,
    {
        let mut touched = BTreeSet::new();
        let mut counts = rows.0.counts.clone();
        let mut put = Vec::with_capacity(self.put.len());
        for value in self.remove {
            let key = serde_json::from_value(serde_json::Value::String(value)).ok()?;
            rows.get(key)?;
            if !touched.insert(key) {
                return None;
            }
        }
        for (position, value) in self.put {
            let row = serde_json::from_value::<T>(value).ok()?;
            if !touched.insert(row.key()) {
                return None;
            }
            put.push((position, row));
        }
        for key in &touched {
            if let Some(group) = rows.get(*key).and_then(I::group) {
                let count = counts.get_mut(&group)?;
                *count = count.checked_sub(1)?;
                if *count == 0 {
                    counts.remove(&group);
                }
            }
        }
        for (_, row) in &put {
            if let Some(group) = I::group(row) {
                *counts.entry(group).or_default() += 1;
            }
        }
        // Stable positions preserve the existing key index. Insertions and
        // moves rebuild positions but retain all untouched group contributions.
        if touched.len() == put.len()
            && put
                .iter()
                .all(|(i, r)| rows.0.keys.get(&r.key()) == Some(i))
        {
            let mut next = rows.0.rows.clone();
            for (at, row) in put {
                Arc::make_mut(&mut next[at / BLOCK])[at % BLOCK] = row;
            }
            *rows = Rows(Arc::new(Index {
                rows: next,
                keys: rows.0.keys.clone(),
                counts,
            }));
            return Some(());
        }
        let mut retained = rows
            .iter()
            .filter(|row| !touched.contains(&row.key()))
            .cloned();
        let mut next = Vec::with_capacity(rows.0.keys.len() + put.len());
        for (position, row) in put {
            if position < next.len() {
                return None;
            }
            while next.len() < position {
                next.push(retained.next()?);
            }
            next.push(row);
        }
        next.extend(retained);
        *rows = Rows::build(next, counts)?;
        Some(())
    }
}
