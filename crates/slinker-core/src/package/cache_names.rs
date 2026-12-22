#[derive(Clone, Copy)]
pub(super) enum EntryKind {
    Index,
    Binding,
    Environment,
    Normalization,
    Dispatch,
}

impl EntryKind {
    fn suffix(self) -> &'static str {
        match self {
            Self::Index => ".index.slinker",
            Self::Binding => ".binding.slinker",
            Self::Environment => ".environment.slinker",
            Self::Normalization => ".syntax.slinker",
            Self::Dispatch => ".dispatch.slinker",
        }
    }

    pub(super) fn index_name(package: &str, key: &str) -> String {
        format!("{package}-{key}{}", Self::Index.suffix())
    }

    pub(super) fn member_name(self, package: &str, key: &str, member: &str) -> String {
        format!("{package}-{key}-{member}{}", self.suffix())
    }

    pub(super) fn normalization_name(key: &str) -> String {
        format!("normalized-{key}{}", Self::Normalization.suffix())
    }

    pub(super) fn dispatch_name(key: &str) -> String {
        format!("dispatch-{key}{}", Self::Dispatch.suffix())
    }
}
