use super::context::OakParseContext;
use crate::syntax::facts::{CallSite, CalleeKind};

pub(super) fn is_base_call(context: &OakParseContext, call: &CallSite) -> bool {
    if call.callee_kind != CalleeKind::DefinitelyExternal {
        return false;
    }
    match call.qualified_package() {
        Some("base") => true,
        Some(_) => false,
        None => context.resolves_to_base(&call.callee),
    }
}
