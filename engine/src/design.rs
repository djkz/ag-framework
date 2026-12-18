//! A page composes bound forms. The browser and inspector walk the same rows.
pub trait Actions {
    const NAMES: &'static [&'static str];
}
pub trait ActionsFor<K>: Sized {
    fn bind(key: K) -> Vec<Self>;
}
pub struct Form<C>(pub(crate) Vec<C>);
pub fn form_for<K, C: ActionsFor<K>>(key: K) -> Form<C> {
    Form(C::bind(key))
}
impl<C> Form<C> {
    pub fn single(command: C) -> Self {
        Self(vec![command])
    }
}

pub struct Row<F> {
    pub record: bool,
    pub title: String,
    pub details: Vec<String>,
    pub form: F,
}
impl<C> Row<Form<C>> {
    pub fn new(title: impl Into<String>, form: Form<C>) -> Self {
        Self {
            record: false,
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
