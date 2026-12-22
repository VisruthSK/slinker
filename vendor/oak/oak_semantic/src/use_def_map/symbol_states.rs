//! The live bindings of every symbol in a scope, cheap to snapshot.
//!
//! Control flow snapshots the state at each branch, yet a branch usually binds
//! few symbols. States live in shared chunks, so a snapshot copies pointers, a
//! write copies one chunk, and a merge skips the chunks neither path wrote to.

use std::rc::Rc;

use oak_index_vec::Idx;

use super::Bindings;
use crate::semantic_index::SymbolId;

const CHUNK_LEN: usize = 32;

#[derive(Clone, Debug, Default)]
pub(super) struct SymbolStates {
    /// Every chunk is full except for the last one.
    chunks: Vec<Rc<Vec<Bindings>>>,
}

impl SymbolStates {
    pub(super) fn len(&self) -> usize {
        match self.chunks.last() {
            Some(last) => (self.chunks.len() - 1) * CHUNK_LEN + last.len(),
            None => 0,
        }
    }

    pub(super) fn push(&mut self, bindings: Bindings) {
        match self.chunks.last_mut() {
            Some(last) if last.len() < CHUNK_LEN => Rc::make_mut(last).push(bindings),
            _ => self.chunks.push(Rc::new(vec![bindings])),
        }
    }

    pub(super) fn get(&self, symbol: SymbolId) -> &Bindings {
        &self.chunks[symbol.index() / CHUNK_LEN][symbol.index() % CHUNK_LEN]
    }

    pub(super) fn get_mut(&mut self, symbol: SymbolId) -> &mut Bindings {
        &mut Rc::make_mut(&mut self.chunks[symbol.index() / CHUNK_LEN])[symbol.index() % CHUNK_LEN]
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (SymbolId, &Bindings)> {
        self.chunks
            .iter()
            .flat_map(|chunk| chunk.iter())
            .enumerate()
            .map(|(index, bindings)| (SymbolId::new(index), bindings))
    }

    /// Union each symbol's bindings with its bindings in `other`. A symbol that
    /// `other` doesn't have yet was unbound there.
    pub(super) fn merge(&mut self, other: &SymbolStates) {
        let unbound = Bindings::unbound();
        for (position, chunk) in self.chunks.iter_mut().enumerate() {
            let other = other.chunks.get(position);
            if other.is_some_and(|other| Rc::ptr_eq(chunk, other)) {
                continue;
            }
            for index in 0..chunk.len() {
                let other = other.and_then(|other| other.get(index)).unwrap_or(&unbound);
                if chunk[index] != *other {
                    Rc::make_mut(chunk)[index].merge(other);
                }
            }
        }
    }

    /// The symbols whose chunk may differ from the one in `earlier`, a previous
    /// snapshot of the same scope.
    pub(super) fn maybe_changed_since<'a>(
        &'a self,
        earlier: &'a SymbolStates,
    ) -> impl Iterator<Item = (SymbolId, &'a Bindings, Option<&'a Bindings>)> {
        self.chunks
            .iter()
            .enumerate()
            .map(|(position, chunk)| (position, chunk, earlier.chunks.get(position)))
            .filter(|(_, chunk, earlier)| {
                !earlier.is_some_and(|earlier| Rc::ptr_eq(chunk, earlier))
            })
            .flat_map(|(position, chunk, earlier)| {
                chunk.iter().enumerate().map(move |(index, bindings)| {
                    (
                        SymbolId::new(position * CHUNK_LEN + index),
                        bindings,
                        earlier.and_then(|earlier| earlier.get(index)),
                    )
                })
            })
    }
}
