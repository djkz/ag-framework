//! A value that is its own control. No form, no mode, no Save.
use super::replica::{Replica, Submitted};
use super::*;

pub struct ValueEditor<M: Screen, E: 'static, T: 'static> {
    app: Replica<M>,
    value: StoredValue<crate::Value<M::Command, E, T>>,
    editable: bool,
}
impl<M: Screen, E, T> Copy for ValueEditor<M, E, T> {}
impl<M: Screen, E, T> Clone for ValueEditor<M, E, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M: Screen> Controls<M> {
    /// Shown to everyone who can read the row. Editable only when offered.
    #[cfg_attr(feature = "check-mounts", track_caller)]
    pub fn value<E: 'static, T: 'static>(
        self,
        value: crate::Value<M::Command, E, T>,
    ) -> ValueEditor<M, E, T> {
        let bound = self.bind(
            Some(value.fields.schema()),
            None,
            value.fields.initial.clone(),
        );
        ValueEditor {
            app: self.0,
            editable: bound.is_some(),
            value: StoredValue::new(value),
        }
    }
}

impl<M: Screen, E, T: Clone + PartialEq> ValueEditor<M, E, T> {
    pub fn editable(self) -> bool {
        self.editable
    }
    pub fn label(self) -> &'static str {
        self.value.with_value(|v| v.label)
    }
    fn initial(self) -> M::Command {
        self.value.with_value(|v| v.fields.initial.clone())
    }
    fn slot(self, command: &mut M::Command) -> &mut T {
        self.value.with_value(|v| {
            (v.fields.input)(command)
                .and_then(v.now)
                .expect("a value belongs to its command")
        })
    }
    /// The value on screen: confirmed, or already saved here.
    pub fn get(self) -> T {
        self.slot(&mut self.initial()).clone()
    }
    fn command(self, now: T) -> M::Command {
        let mut command = self.over();
        *self.slot(&mut command) = now;
        command
    }
    fn owns(self, command: &M::Command) -> bool {
        self.value
            .with_value(|v| crate::outbox::same_slot::<M, _>(command, &v.fields.initial))
    }
    /// Typing holds the value first seen. A newer one must not be overwritten.
    fn over(self) -> M::Command {
        self.app
            .typing
            .with_untracked(|t| t.iter().find(|t| self.owns(&t.0)).map(|t| t.0.clone()))
            .unwrap_or_else(|| self.initial())
    }
    fn refusal(self, command: &M::Command) -> Option<M::Refusal> {
        self.app.model.with_untracked(|m| match m {
            Some(Resident::One(desk)) => command.action().propose(&desk.model).err(),
            _ => None,
        })
    }
    /// Save now. The same rule runs here first, then under the lock.
    pub fn commit(self, now: T) {
        if now == self.get() {
            self.revert();
            return;
        }
        let command = self.command(now);
        let Some(target) = self.app.target else {
            return;
        };
        // Text the rule refuses stays, with its hint. Nothing is sent.
        if self.refusal(&command).is_some_and(|r| !M::overtaken(&r)) {
            return;
        }
        if !matches!(self.app.submit(At { target, command }, true), Submitted::No) {
            self.revert();
        }
    }
    /// Drop unsaved text.
    pub fn revert(self) {
        if self
            .app
            .typing
            .with_untracked(|t| t.iter().any(|t| self.owns(&t.0)))
        {
            self.app.typing.update(|t| t.retain(|t| !self.owns(&t.0)));
        }
    }
}

impl<M: Screen, E, T: Clone + PartialEq + crate::Text> ValueEditor<M, E, T> {
    fn typed(self) -> Option<String> {
        self.app
            .typing
            .with(|t| t.iter().find(|t| self.owns(&t.0)).map(|t| t.1.clone()))
    }
    pub fn text(self) -> String {
        self.typed().unwrap_or_else(|| self.get().show())
    }
    pub fn input(self, text: String) {
        let over = self.over();
        self.app.typing.update(|t| {
            t.retain(|t| !self.owns(&t.0));
            t.push((over, text));
        });
    }
    /// Why the current text cannot be saved, while it is being typed.
    pub fn hint(self) -> Option<&'static str> {
        let text = self.typed()?;
        match T::read(&text) {
            Err(hint) => Some(hint),
            Ok(now) => self
                .refusal(&self.command(now))
                .filter(|r| !M::overtaken(r))
                .map(|r| M::refusal(&r)),
        }
    }
    /// Leaving the field saves it. Invalid text stays, with its hint.
    pub fn leave(self) {
        // Removing the row blurs its input after this value is gone.
        if self.value.is_disposed() {
            return;
        }
        if let Some(text) = self
            .app
            .typing
            .with_untracked(|t| t.iter().find(|t| self.owns(&t.0)).map(|t| t.1.clone()))
            && let Ok(now) = T::read(&text)
        {
            self.commit(now);
        }
    }
}
