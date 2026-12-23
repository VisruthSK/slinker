#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Behavior {
    Passive,
    SetsClass,
    SessionEffect,
}

pub(super) struct AuditedFunctions {
    passive: &'static [&'static str],
    sets_class: &'static [&'static str],
    session_effects: &'static [&'static str],
}

impl AuditedFunctions {
    pub(super) fn for_r(version: &str) -> Option<Self> {
        let mut parts = version.split('.');
        match (parts.next(), parts.next()) {
            (Some("4"), Some("6")) => Some(Self {
                passive: PASSIVE,
                sets_class: SETS_CLASS,
                session_effects: SESSION_EFFECTS,
            }),
            _ => None,
        }
    }

    pub(super) fn behavior(&self, name: &str) -> Option<Behavior> {
        if self.passive.contains(&name) {
            Some(Behavior::Passive)
        } else if self.sets_class.contains(&name) {
            Some(Behavior::SetsClass)
        } else if self.session_effects.contains(&name) {
            Some(Behavior::SessionEffect)
        } else {
            None
        }
    }
}

const SETS_CLASS: &[&str] = &[];
const SESSION_EFFECTS: &[&str] = &[];
const PASSIVE: &[&str] = &[];
