use crate::{At, Origin, Resource, Uuid};
// A page composes bound forms. The browser and inspector walk the same rows.
/// Command enum names exposed to Oracle and the transport plan.
///
/// Flattened sub-command variants must carry `#[serde(untagged)]` so wire JSON stays flat:
/// ```compile_fail
/// use serde::{Deserialize, Serialize};
/// #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
/// enum Sub { One }
/// #[derive(Clone, PartialEq, Eq, Serialize, Deserialize, c1::Actions)]
/// enum Root {
///     #[flatten]
///     Sub(Sub),
/// }
/// ```
pub trait Actions {
    const NAMES: &'static [&'static str] = &[];
    fn names() -> Vec<&'static str> {
        Self::NAMES.to_vec()
    }
    #[cfg(all(not(target_arch = "wasm32"), feature = "mcp"))]
    fn tools() -> Vec<crate::pg::Tool<Self>>
    where
        Self: Sized,
    {
        vec![]
    }
}
#[doc(hidden)]
pub trait Flatten<Sub>: From<Sub> {
    fn sub_mut(&mut self) -> Option<&mut Sub>;
}
pub trait ActionsFor<K>: Sized {
    fn bind(key: K) -> Vec<Self>;
}
pub trait Editable<C>: Sized {
    type Value: crate::input::Codec;
    fn text(&self) -> &str;
    fn decode(&self) -> Option<Self::Value> {
        crate::input::Draft::read(self.text()).emit()
    }
    fn edit(self) -> TextEdit<C, Self::Value>;
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct InputSchema {
    pub label: &'static str,
    pub value: &'static str,
    pub property: Option<&'static str>,
}

type TextField<C> = fn(&mut C) -> Option<&mut String>;

/// A draft may replace just the input, preserving the identity and version
/// bound by the model. The server still authorizes every proposed command.
/// T is the decoded value. Keep raw text in the command so a refused
/// input can be shown unchanged, including incomplete edits.
pub struct TextEdit<C, T = String> {
    value: std::marker::PhantomData<fn() -> T>,
    pub label: &'static str,
    pub(crate) property: &'static str,
    pub(crate) initial: C,
    pub(crate) field: TextField<C>,
}
impl<C, T: crate::input::Codec> TextEdit<C, T> {
    #[doc(hidden)]
    pub fn new(
        property: &'static str,
        label: &'static str,
        initial: C,
        field: TextField<C>,
    ) -> Self {
        Self {
            value: std::marker::PhantomData,
            property,
            label,
            initial,
            field,
        }
    }
    /// Stable command property shared by browser and native templates.
    pub fn property(&self) -> &'static str {
        self.property
    }
    pub(crate) fn schema(&self) -> InputSchema {
        InputSchema {
            label: self.label,
            value: std::any::type_name::<T>(),
            property: Some(self.property),
        }
    }
    pub fn form(self) -> Form<C> {
        Form {
            input: Some(self.schema()),
            commands: vec![self.initial],
            field: Binding::Text(self.field),
        }
    }
}

/// Only the selected part of a command can change during a structured edit.
/// The browser and Oracle use the same projection. All other fields, including
/// the subject and revision, stay bound to the original command.
pub struct Fields<C, T> {
    pub(crate) same_record: Option<fn(&C, &C) -> bool>,
    pub(crate) initial: C,
    pub(crate) input: fn(&mut C) -> Option<&mut T>,
    property: Option<&'static str>,
    label: &'static str,
}
impl<C: 'static, T: 'static> Fields<C, T> {
    pub fn new(label: &'static str, mut initial: C, input: fn(&mut C) -> Option<&mut T>) -> Self {
        assert!(
            input(&mut initial).is_some(),
            "{label}: the editable input must match the initial command"
        );
        Self {
            label,
            same_record: None,
            initial,
            input,
            property: None,
        }
    }
    #[doc(hidden)]
    pub fn bound<M>(property: &'static str, initial: C, input: fn(&mut C) -> Option<&mut T>) -> Self
    where
        M: Resource<Command = C>,
        C: crate::Dispatch<M>,
    {
        let label = initial.action().label;
        Self {
            initial,
            input,
            same_record: None,
            label,
            property: Some(property),
        }
    }
    pub(crate) fn schema(&self) -> InputSchema {
        InputSchema {
            label: self.label,
            value: std::any::type_name::<T>(),
            property: self.property,
        }
    }
    /// Narrow the action's authorization subject to the record being edited.
    /// Compare stable identifiers only. Versions must remain free to change on refresh.
    pub fn same_record(mut self, matches: fn(&C, &C) -> bool) -> Self {
        self.same_record = Some(matches);
        self
    }
    pub fn form(self) -> Form<C> {
        let input = self.input;
        let same = self.same_record;
        Form {
            input: Some(self.schema()),
            commands: vec![self.initial],
            field: Binding::Fields(Box::new(move |left, right| {
                if same.is_some_and(|matches| !matches(left, right)) {
                    return false;
                }
                let (Some(a), Some(b)) = (input(left), input(right)) else {
                    return false;
                };
                std::mem::swap(a, b);
                true
            })),
        }
    }
}
/// One column of one row, with the value the user sees now.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub struct Value<C, E, T> {
    pub(crate) label: &'static str,
    pub(crate) fields: Fields<C, E>,
    pub(crate) now: fn(&mut E) -> Option<&mut T>,
}
impl<C: 'static, E: 'static, T> Value<C, E, T> {
    pub fn new(
        label: &'static str,
        fields: Fields<C, E>,
        now: fn(&mut E) -> Option<&mut T>,
    ) -> Self {
        Self { label, fields, now }
    }
    pub fn form(self) -> Form<C> {
        self.fields.form()
    }
}
type SwapInput<C> = Box<dyn Fn(&mut C, &mut C) -> bool + Send + Sync>;

impl<C: 'static, T: 'static> From<Fields<C, T>> for Form<C> {
    fn from(fields: Fields<C, T>) -> Self {
        fields.form()
    }
}
impl<C, T: crate::input::Codec> From<TextEdit<C, T>> for Form<C> {
    fn from(edit: TextEdit<C, T>) -> Self {
        edit.form()
    }
}
pub struct Form<C> {
    pub(crate) commands: Vec<C>,
    pub(crate) input: Option<InputSchema>,
    field: Binding<C>,
}
enum Binding<C> {
    Vacant,
    Exact,
    Text(TextField<C>),
    Fields(SwapInput<C>),
}
pub fn form_for<K, C: ActionsFor<K>>(key: K) -> Form<C> {
    Form::commands(C::bind(key))
}
impl<C> Form<C> {
    fn commands(commands: Vec<C>) -> Self {
        Self {
            commands,
            input: None,
            field: Binding::Exact,
        }
    }
    pub(crate) fn at(self, target: Uuid) -> Form<At<C>> {
        // Matching a supplied value happens on the resource before binding its target.
        let mut bound = Form::commands(
            self.commands
                .into_iter()
                .map(|command| At { target, command })
                .collect(),
        );
        bound.input = self.input;
        bound
    }
    pub fn single(command: C) -> Self {
        Self::commands(vec![command])
    }
    pub(crate) fn matches(&self, actual: &C) -> bool
    where
        C: Clone + Eq,
    {
        self.commands.iter().any(|bound| {
            if bound == actual {
                return true;
            }

            if std::mem::discriminant(bound) != std::mem::discriminant(actual) {
                return false;
            }
            let field = match &self.field {
                Binding::Vacant | Binding::Exact => return false,
                Binding::Fields(swap) => {
                    let mut candidate = bound.clone();
                    return swap(&mut candidate, &mut actual.clone()) && &candidate == actual;
                }
                Binding::Text(field) => field,
            };
            let mut candidate = bound.clone();
            let Some(out) = field(&mut candidate) else {
                return false;
            };
            let Some(value) = field(&mut actual.clone()).cloned() else {
                return false;
            };
            *out = value;
            &candidate == actual
        })
    }
}

#[cfg(test)]
#[test]
fn exact_confirmation_is_specific_to_the_reviewed_row_and_version() {
    let action = Form::single(("account", "first", 2));
    assert!(action.matches(&("account", "first", 2)));
    assert!(!action.matches(&("account", "second", 2)));
    assert!(!action.matches(&("account", "first", 3)));
}

pub struct Row<F> {
    pub record: bool,
    pub intro: Option<String>,
    pub title: String,
    pub details: Vec<String>,
    pub form: F,
}
impl<C> Row<Form<C>> {
    pub fn new(title: impl Into<String>, form: impl Into<Form<C>>) -> Self {
        Self {
            record: false,
            intro: None,
            title: title.into(),
            details: vec![],
            form: form.into(),
        }
    }
    pub fn record(title: impl Into<String>, form: impl Into<Form<C>>) -> Self {
        Self {
            record: true,
            ..Self::new(title, form)
        }
    }
    pub fn at<M: Resource<Command = C>>(self, source: Origin<'_, M>) -> Row<Form<At<C>>> {
        self.map_form(|form| form.at(source.0.target))
    }
    pub fn detail(mut self, value: impl Into<String>) -> Self {
        self.details.push(value.into());
        self
    }
}
pub struct Section<F> {
    pub title: String,
    pub rows: Vec<Row<F>>,
    pub empty: Option<String>,
    pub summary: Option<String>,
}
impl<F> Section<F> {
    pub fn new(title: impl Into<String>, rows: impl IntoIterator<Item = Row<F>>) -> Self {
        Self {
            title: title.into(),
            rows: rows.into_iter().collect(),
            empty: None,
            summary: None,
        }
    }
    pub fn summary(mut self, text: impl Into<String>) -> Self {
        self.summary = Some(text.into());
        self
    }
    pub fn empty(mut self, text: impl Into<String>) -> Self {
        self.empty = Some(text.into());
        self
    }
}

pub struct Page<F> {
    pub title: String,
    pub intro: Option<String>,
    pub form: F,
    pub sections: Vec<Section<F>>,
}

#[test]
#[should_panic(expected = "Page::form already set")]
fn page_cannot_replace_an_earlier_form() {
    Page::new("Inventory")
        .form(Form::single("Create"))
        .form(Form::single("Import"));
}

impl<C> Page<Form<C>> {
    /// Adapt a custom screen's bindings for the stock renderer and Oracle.
    pub fn from_bindings(
        title: &str,
        bindings: impl IntoIterator<Item = (String, Form<C>)>,
    ) -> Self {
        Self::new(title).section(Section::new(
            title,
            bindings
                .into_iter()
                .map(|(name, form)| Row::record(name, form)),
        ))
    }

    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            intro: None,
            form: Form {
                commands: vec![],
                input: None,
                field: Binding::Vacant,
            },
            sections: vec![],
        }
    }
    pub fn intro(mut self, text: impl Into<String>) -> Self {
        self.intro = Some(text.into());
        self
    }
    /// Set the page's single form. Register other controls in rows or use `from_bindings`.
    #[track_caller]
    pub fn form(mut self, form: impl Into<Form<C>>) -> Self {
        assert!(
            matches!(self.form.field, Binding::Vacant),
            "Page::form already set. Use Page::from_bindings or Section rows for multiple forms."
        );
        self.form = form.into();
        self
    }
    pub fn section(mut self, section: Section<Form<C>>) -> Self {
        self.sections.push(section);
        self
    }

    pub(crate) fn forms(&self) -> impl Iterator<Item = (&str, &Form<C>)> {
        std::iter::once((self.title.as_str(), &self.form)).chain(
            self.sections
                .iter()
                .flat_map(|s| s.rows.iter())
                .map(|row| (row.title.as_str(), &row.form)),
        )
    }
}

impl<F> Row<F> {
    fn map_form<G>(self, f: impl FnOnce(F) -> G) -> Row<G> {
        Row {
            record: self.record,
            intro: self.intro,
            title: self.title,
            details: self.details,
            form: f(self.form),
        }
    }
}

impl<F> Page<F> {
    pub(crate) fn map_forms<G>(self, f: impl Fn(F) -> G) -> Page<G> {
        Page {
            title: self.title,
            intro: self.intro,
            form: f(self.form),
            sections: self
                .sections
                .into_iter()
                .map(|s| Section {
                    title: s.title,
                    empty: s.empty,
                    summary: s.summary,
                    rows: s.rows.into_iter().map(|row| row.map_form(&f)).collect(),
                })
                .collect(),
        }
    }
}
