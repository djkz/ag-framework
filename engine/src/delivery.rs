//! Single-flight protocol. Pending is a value that can survive a page reload.
use super::*;

#[derive(Clone)]
pub enum Flight<C> {
    Idle,
    Sending(Intent<C>),
    Uncertain(Intent<C>),
}

impl<C: Clone> Flight<C> {
    pub fn begin(&mut self, command: C) -> Option<Intent<C>> {
        if !matches!(self, Self::Idle) {
            return None;
        }
        let intent = Intent {
            id: Uuid::new_v4(),
            command,
        };
        *self = Self::Sending(intent.clone());
        Some(intent)
    }
    pub fn retry(&mut self) -> Option<Intent<C>> {
        let Self::Uncertain(intent) = self else {
            return None;
        };
        let next = intent.clone();
        *self = Self::Sending(next.clone());
        Some(next)
    }
    pub fn resolve(&mut self, expected: Uuid, reply: Option<Uuid>) -> bool {
        let Self::Sending(intent) = self else {
            return false;
        };
        if intent.id != expected {
            return false;
        }
        if Some(expected) != reply {
            *self = Self::Uncertain(intent.clone());
            return false;
        }
        *self = Self::Idle;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_lost_reply_can_only_retry_the_original() {
        let mut f = Flight::Idle;
        let first = f.begin(1).unwrap();
        assert!(f.begin(2).is_none());
        assert!(!f.resolve(first.id, None));
        assert!(f.begin(3).is_none());
        let retry = f.retry().unwrap();
        assert_eq!((first.id, first.command), (retry.id, retry.command));
        assert!(!f.resolve(first.id, Some(Uuid::new_v4())));
        assert!(f.retry().is_some());
        assert!(f.resolve(first.id, Some(first.id)));
        let second = f.begin(2).unwrap();
        assert!(!f.resolve(first.id, Some(first.id)));
        assert!(f.resolve(second.id, Some(second.id)));
    }
}
