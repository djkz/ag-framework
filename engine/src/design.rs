use crate::{At, Origin, Resource, Uuid};
// A page composes bound forms. The browser and inspector walk the same rows.
pub trait Actions: Sized {
    #[cfg(all(feature = "mcp", not(target_arch = "wasm32")))]
    fn tools() -> Vec<crate::pg::Tool<Self>> {
        Vec::new()
    }
    const NAMES: &'static [&'static str];
}
/// Candidate commands for one input. The resource checks each candidate.
/// Deriving `Actions` groups variants by payload type. Implement this on the
/// command enum for a borrowed record when its state selects the payload.
#[diagnostic::on_unimplemented(
    message = "cannot bind `{Self}` commands from `{K}`",
    note = "form_for takes a command payload. If the available commands depend on state or version, look for an ActionsFor implementation on a borrowed record"
)]
pub trait ActionsFor<K>: Sized {
    fn bind(key: K) -> Vec<Self>;
}
pub struct Form<C>(pub(crate) Vec<C>);
/// Bind all candidates for this input. Use [`Form::single`] for one chosen command.
pub fn form_for<K, C: ActionsFor<K>>(key: K) -> Form<C> {
    Form(C::bind(key))
}
impl<C> Form<C> {
    pub(crate) fn at(self, target: Uuid) -> Form<At<C>> {
        Form(
            self.0
                .into_iter()
                .map(|command| At { target, command })
                .collect(),
        )
    }
    pub fn empty() -> Self {
        Self(vec![])
    }
    pub fn single(command: C) -> Self {
        Self(vec![command])
    }
}

pub struct Row<F> {
    pub record: bool,
    pub intro: Option<String>,
    pub title: String,
    pub details: Vec<String>,
    pub form: F,
}
impl<C> Row<Form<C>> {
    pub fn new(title: impl Into<String>, form: Form<C>) -> Self {
        Self {
            record: false,
            intro: None,
            title: title.into(),
            details: vec![],
            form,
        }
    }
    pub fn record(title: impl Into<String>, form: Form<C>) -> Self {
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
impl<C> Page<Form<C>> {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            intro: None,
            form: Form(vec![]),
            sections: vec![],
        }
    }
    pub fn intro(mut self, text: impl Into<String>) -> Self {
        self.intro = Some(text.into());
        self
    }
    pub fn form(mut self, form: Form<C>) -> Self {
        self.form = form;
        self
    }
    pub fn section(mut self, section: Section<Form<C>>) -> Self {
        self.sections.push(section);
        self
    }

    pub(crate) fn controls(&self) -> impl Iterator<Item = (&str, &C)> {
        let root = self.form.0.iter().map(|c| (self.title.as_str(), c));
        let rows = self.sections.iter().flat_map(|s| &s.rows);
        root.chain(rows.flat_map(|r| r.form.0.iter().map(|c| (r.title.as_str(), c))))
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
