//! Traces a value back through names, assignments, parentheses, blocks and
//! branches to the expressions that could have produced it.

use std::cell::OnceCell;
use std::collections::HashSet;

use aether_syntax::AnyRExpression;
use aether_syntax::RBinaryExpression;
use aether_syntax::RRoot;
use aether_syntax::RSyntaxKind;
use biome_rowan::AstNode;
use biome_rowan::AstNodeList;
use biome_rowan::TextRange;
use rustc_hash::FxHashMap;

use crate::semantic_index::DefinitionKind;
use crate::semantic_index::SemanticIndex;
use crate::DefinitionId;
use crate::ScopeId;
use crate::UseId;

/// The expressions a value may come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origins {
    pub expressions: Vec<AnyRExpression>,
    /// The names whose value may come from outside this file, because no
    /// definition here is certain to reach them.
    pub free_names: Vec<String>,
    /// Whether `expressions` and `free_names` cover every path. False when a
    /// name is bound by a parameter, a loop or an import.
    pub is_complete: bool,
}

impl Default for Origins {
    fn default() -> Self {
        Self {
            expressions: Vec::new(),
            free_names: Vec::new(),
            is_complete: true,
        }
    }
}

pub struct ValueOrigins<'a> {
    root: &'a RRoot,
    index: &'a SemanticIndex,
    uses: OnceCell<FxHashMap<TextRange, (ScopeId, UseId)>>,
}

impl<'a> ValueOrigins<'a> {
    pub fn new(root: &'a RRoot, index: &'a SemanticIndex) -> Self {
        Self {
            root,
            index,
            uses: OnceCell::new(),
        }
    }

    fn use_at(&self, range: TextRange) -> Option<(ScopeId, UseId)> {
        let uses = self.uses.get_or_init(|| {
            let index = self.index;
            index
                .scope_ids()
                .flat_map(|scope| {
                    index
                        .uses(scope)
                        .iter()
                        .map(move |(use_id, use_site)| (use_site.range(), (scope, use_id)))
                })
                .collect()
        });
        uses.get(&range).copied()
    }

    /// Where the value of `expression` may come from.
    pub fn of(&self, expression: &AnyRExpression) -> Origins {
        let mut origins = Origins::default();
        self.trace(expression.clone(), &mut HashSet::new(), &mut origins);
        origins
    }

    /// Where the value a use reads may come from.
    pub fn of_use(&self, scope: ScopeId, use_id: UseId) -> Origins {
        let mut origins = Origins::default();
        self.trace_use(scope, use_id, &mut HashSet::new(), &mut origins);
        origins
    }

    fn trace(
        &self,
        expression: AnyRExpression,
        seen: &mut HashSet<(ScopeId, DefinitionId)>,
        origins: &mut Origins,
    ) {
        let expression = produced_by(expression);
        if let AnyRExpression::RIfStatement(statement) = &expression {
            let alternative = statement
                .else_clause()
                .and_then(|clause| clause.alternative().ok());
            for branch in [statement.consequence().ok(), alternative] {
                match branch {
                    Some(branch) => self.trace(branch, seen, origins),
                    None => origins.is_complete = false,
                }
            }
            return;
        }
        let AnyRExpression::RIdentifier(identifier) = &expression else {
            if !origins.expressions.contains(&expression) {
                origins.expressions.push(expression);
            }
            return;
        };
        let range = identifier.syntax().text_trimmed_range();
        let Some((scope, use_id)) = self.use_at(range) else {
            origins.is_complete = false;
            return;
        };
        self.trace_use(scope, use_id, seen, origins);
    }

    fn trace_use(
        &self,
        scope: ScopeId,
        use_id: UseId,
        seen: &mut HashSet<(ScopeId, DefinitionId)>,
        origins: &mut Origins,
    ) {
        if !self.index.use_is_bound(scope, use_id) {
            let symbol = self.index.uses(scope)[use_id].symbol();
            let name = self.index.symbols(scope).symbol(symbol).name();
            if !origins.free_names.iter().any(|free| free == name) {
                origins.free_names.push(name.to_owned());
            }
        }
        for (scope, definition) in self.index.reaching_definitions(scope, use_id) {
            if !seen.insert((scope, definition)) {
                continue;
            }
            match self.bound_value(self.index.definitions(scope)[definition].kind()) {
                Some(value) => self.trace(value, seen, origins),
                None => origins.is_complete = false,
            }
        }
    }

    fn bound_value(&self, definition: &DefinitionKind) -> Option<AnyRExpression> {
        let root = self.root.syntax();
        match definition {
            DefinitionKind::Assignment(assignment) | DefinitionKind::SuperAssignment(assignment) => {
                assigned_value(&assignment.to_node(root))
            },
            // `x %<>% f()` binds `f(x)`, which no expression in the source spells.
            DefinitionKind::Assign {
                node,
                value: Some(value),
                ..
            } if matches!(node.to_node(root), AnyRExpression::RCall(_)) => {
                Some(value.to_node(root))
            },
            _ => None,
        }
    }
}

/// The value operand of an assignment, whichever way its arrow points. `None`
/// for any other operator.
pub fn assigned_value(binary: &RBinaryExpression) -> Option<AnyRExpression> {
    match binary.operator().ok()?.kind() {
        RSyntaxKind::ASSIGN | RSyntaxKind::SUPER_ASSIGN | RSyntaxKind::EQUAL => {
            binary.right().ok()
        },
        RSyntaxKind::ASSIGN_RIGHT | RSyntaxKind::SUPER_ASSIGN_RIGHT => binary.left().ok(),
        _ => None,
    }
}

fn produced_by(mut expression: AnyRExpression) -> AnyRExpression {
    loop {
        let inner = match &expression {
            AnyRExpression::RParenthesizedExpression(parentheses) => parentheses.body().ok(),
            AnyRExpression::RBinaryExpression(binary) => assigned_value(binary),
            AnyRExpression::RBracedStatements(block) => block
                .statements()
                .iter()
                .last()
                .and_then(|statement| statement.as_r_expression_statement()?.expression().ok()),
            _ => None,
        };
        match inner {
            Some(inner) => expression = inner,
            None => return expression,
        }
    }
}
