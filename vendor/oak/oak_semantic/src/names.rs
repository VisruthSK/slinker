//! Names as R reads them. These replace the traits of the same name in
//! `oak_core`, which leave escapes in place.

use aether_syntax::AnyRSelector;
use aether_syntax::RArgumentNameClause;
use aether_syntax::RIdentifier;
use aether_syntax::RParameter;
use biome_rowan::AstNode;

use crate::literal::decode_name;
use crate::literal::string_value;

pub trait RIdentifierExt {
    /// The symbol this identifier denotes: `` `a\x62` `` is `ab`. `None` when R
    /// would reject the name, or when it depends on the encoding of the session.
    fn symbol_name(&self) -> Option<String>;

    /// [`Self::symbol_name`], or the source text when there is none.
    fn name_text(&self) -> String;
}

impl RIdentifierExt for RIdentifier {
    fn symbol_name(&self) -> Option<String> {
        let name = self.name_token().ok()?;
        let text = name.text_trimmed();
        match quoted(text) {
            Some(content) => decode_name(content),
            None => Some(text.to_string()),
        }
    }

    fn name_text(&self) -> String {
        self.symbol_name().unwrap_or_else(|| {
            let text = self.syntax().text_trimmed().to_string();
            quoted(&text).unwrap_or(&text).to_string()
        })
    }
}

pub trait AnyRSelectorExt {
    /// The name given by an identifier or a string. `None` for `...` and `..1`.
    fn identifier_text(&self) -> Option<String>;
}

impl AnyRSelectorExt for AnyRSelector {
    fn identifier_text(&self) -> Option<String> {
        match self {
            AnyRSelector::RIdentifier(node) => node.symbol_name(),
            AnyRSelector::RStringValue(node) => string_value(node),
            AnyRSelector::RDots(_)
            | AnyRSelector::RDotDotI(_)
            | AnyRSelector::RBogusSelector(_) => None,
        }
    }
}

fn quoted(text: &str) -> Option<&str> {
    text.strip_prefix('`')?.strip_suffix('`')
}

/// Whether `ident` is a tag naming an argument (`f(x = .)`) or a formal
/// parameter (`function(x) .`), the two positions R's `substitute` leaves
/// untouched. Each is the sole identifier child of its clause node, so the
/// parent kind identifies it.
pub(crate) fn is_protected_name(ident: &RIdentifier) -> bool {
    ident.syntax().parent().is_some_and(|parent| {
        RArgumentNameClause::can_cast(parent.kind()) || RParameter::can_cast(parent.kind())
    })
}
