use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::collections::BTreeMap;
use std::sync::Arc;
pub trait Keyed {
    type Key: Copy + Ord;
    fn key(&self) -> Self::Key;
}
#[derive(Clone)]
pub struct Rows<T: Keyed>(Arc<Index<T>>);
struct Index<T: Keyed> {
    rows: Vec<T>,
    keys: BTreeMap<T::Key, usize>,
}
impl<T: Keyed + PartialEq> PartialEq for Rows<T> {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.rows == other.0.rows
    }
}
impl<T: Keyed + Serialize> Serialize for Rows<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.rows.serialize(serializer)
    }
}
impl<'de, T: Deserialize<'de> + Keyed> Deserialize<'de> for Rows<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rows = Vec::<T>::deserialize(deserializer)?;
        let keys = rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.key(), index))
            .collect::<BTreeMap<_, _>>();
        if keys.len() != rows.len() {
            return Err(D::Error::custom(format!(
                "Duplicate {} identity",
                std::any::type_name::<T>()
            )));
        }
        Ok(Self(Arc::new(Index { rows, keys })))
    }
}
impl<T: Keyed> Rows<T> {
    pub fn get(&self, id: T::Key) -> Option<&T> {
        self.0.keys.get(&id).map(|i| &self.0.rows[*i])
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.0.rows.iter()
    }
}

impl<'a, T: Keyed> IntoIterator for &'a Rows<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.rows.iter()
    }
}
