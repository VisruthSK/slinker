use super::Span;
use crate::package::{Atom, DoubleBits};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Code {
    Null,
    Logical(Option<bool>),
    Integer(Option<i32>),
    Double(DoubleBits),
    Character(Option<Atom>),
    Name(Atom),
    Call(Arc<CodeCall>),
    Function(Arc<FunctionCode>),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CodeCall {
    pub function: Code,
    pub arguments: Vec<CodeArgument>,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CodeArgument {
    pub name: Option<Atom>,
    pub value: Option<Code>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FunctionCode {
    pub parameters: Vec<CodeParameter>,
    pub body: Code,
    pub span: Span,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct CodeParameter {
    pub name: Atom,
    pub default: Option<Code>,
}

impl Hash for CodeCall {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.span.hash(state);
    }
}

impl Hash for FunctionCode {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.span.hash(state);
    }
}

impl CodeArgument {
    pub fn unnamed(value: Code) -> Self {
        Self {
            name: None,
            value: Some(value),
        }
    }
}
