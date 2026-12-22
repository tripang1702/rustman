#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JobKind {
    Request,
    Parse,
    Format,
    Runner,
    Introspection,
}

impl JobKind {
    pub(crate) const COUNT: usize = 5;

    pub(crate) const fn index(self) -> usize {
        match self {
            JobKind::Request => 0,
            JobKind::Parse => 1,
            JobKind::Format => 2,
            JobKind::Runner => 3,
            JobKind::Introspection => 4,
        }
    }
}
