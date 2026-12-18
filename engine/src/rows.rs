use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::collections::BTreeMap;
pub trait Keyed {
    type Key: Copy + Ord;
    fn key(&self) -> Self::Key;
}
#[derive(Clone, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Rows<T: Keyed> {
    rows: Vec<T>,
    #[serde(skip)]
    keys: BTreeMap<T::Key, usize>,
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
        Ok(Self { rows, keys })
    }
}
impl<T: Keyed> Rows<T> {
    pub fn get(&self, id: T::Key) -> Option<&T> {
        self.keys.get(&id).map(|i| &self.rows[*i])
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.rows.iter()
    }
}

impl<'a, T: Keyed> IntoIterator for &'a Rows<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.rows.iter()
    }
}
