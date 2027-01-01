//! Separate likely auxiliary storage without changing the access analysis.

use crate::{LayoutResult, StorageKind, StorageVariable};
use alloy::primitives::{b256, B256};
use clap::ValueEnum;
use serde::Serialize;
use std::collections::BTreeSet;

// ERC-1967 proxy words and the legacy OpenZeppelin ERC1967Upgrade rollback flag.
const IMPLEMENTATION: B256 =
    b256!("360894a13ba1a3210667c828492db98dca3e2076cc3735a920a3ca505d382bbc");
const ADMIN: B256 = b256!("b53127684a568b3173ae13b9f8a6016e243e63b6e8ee1178d6a717850b5d6103");
const BEACON: B256 = b256!("a3f0ad74e5423aebfd80d3ef4346578335a9a72aeaee59ff6cb3582b35133d50");
const ROLLBACK: B256 = b256!("4910fdfa16fed3260ed0e7147f7cc6da11a60208b5b9406d12a635614ffd9143");

// OpenZeppelin uses the same guard key for a bare lock and an ERC-7201 struct.
const GUARD: B256 = b256!("9b779b17422d0df92223018b32b4d1fa46e071723d6817e2486d003becc55f00");
const INITIALIZABLE: B256 =
    b256!("f0c57e16840df040f15088dc2f81fe391c3923bec73e23a9662efc9c229c6a00");

/// Presentation of the inferred storage layout.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
pub enum LayoutView {
    /// Show all observed persistent storage accesses together.
    #[default]
    Observed,
    /// Separate likely auxiliary proxy and guard storage from likely declared fields.
    Fields,
}

/// A lossless partition of the observations in a [`LayoutResult`].
#[derive(Debug, Serialize)]
pub struct FieldLayout<'a> {
    /// Likely declared fields, including ambiguous observations.
    pub variables: Vec<&'a StorageVariable>,
    /// Likely auxiliary storage, with the original selectors and instruction offsets.
    pub auxiliary: Vec<&'a StorageVariable>,
    /// Recognized words and the evidence for keeping or separating them.
    pub slot_roles: Vec<SlotRole>,
    /// Unresolved instruction offsets from the original analysis.
    pub unresolved: &'a BTreeSet<usize>,
    /// Whether the original analysis reached a limit.
    pub truncated: bool,
}

/// Interpretation of a particular byte range at a known storage key.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct SlotRole {
    /// Full storage key.
    pub slot: B256,
    /// Offset from the least significant end in bytes.
    pub offset: u8,
    /// Width in bytes.
    pub width: u8,
    /// Qualified name of the recognized use.
    pub role: &'static str,
    /// Reason for the classification.
    pub evidence: SlotEvidence,
    /// Whether this observation appears in [`FieldLayout::auxiliary`].
    pub likely_auxiliary: bool,
}

/// Evidence used to classify a recognized storage word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotEvidence {
    /// A proxy word with a compatible width.
    KnownProxyWord,
    /// All known writers read the guard, consistent with a lock.
    EachKnownWriterAlsoReads,
    /// A write-only selector also writes the OpenZeppelin initialization namespace.
    SharesInitializerWriter,
    /// A selector writes the guard without reading it.
    SeparateWriter,
    /// Analysis was truncated or lacks known readers or writers.
    IncompleteEvidence,
    /// Another observed slot could be an ERC-7201 root.
    PossibleNamespacedStorage,
}

impl LayoutResult {
    /// Borrow the observations as likely fields and auxiliary storage, in their original order.
    /// Bytecode alone cannot establish whether a fixed key has a source declaration.
    pub fn fields(&self) -> FieldLayout<'_> {
        let mut fields = FieldLayout {
            variables: Vec::with_capacity(self.variables.len()),
            auxiliary: Vec::new(),
            slot_roles: Vec::new(),
            unresolved: &self.unresolved,
            truncated: self.truncated,
        };
        for field in &self.variables {
            if let Some(role) = self.slot_role(field) {
                let auxiliary = role.likely_auxiliary;
                fields.slot_roles.push(role);
                if auxiliary {
                    fields.auxiliary.push(field);
                    continue;
                }
            }
            fields.variables.push(field);
        }
        fields
    }

    fn slot_role(&self, field: &StorageVariable) -> Option<SlotRole> {
        use SlotEvidence::*;
        if field.kind != StorageKind::Scalar || field.offset != 0 {
            return None;
        }
        let (role, evidence) = match (field.slot, field.width) {
            (IMPLEMENTATION, 20 | 32) => ("erc1967.implementation", KnownProxyWord),
            (ADMIN, 20 | 32) => ("erc1967.admin", KnownProxyWord),
            (BEACON, 20 | 32) => ("erc1967.beacon", KnownProxyWord),
            (ROLLBACK, 1 | 32) => ("openzeppelin.rollback", KnownProxyWord),
            (GUARD, 32) => ("openzeppelin.reentrancy_guard", self.guard_evidence(field)),
            _ => return None,
        };
        Some(SlotRole {
            slot: field.slot,
            offset: field.offset,
            width: field.width,
            role,
            evidence,
            likely_auxiliary: matches!(evidence, KnownProxyWord | EachKnownWriterAlsoReads),
        })
    }

    fn guard_evidence(&self, guard: &StorageVariable) -> SlotEvidence {
        use SlotEvidence::*;
        // An initializer can set the guard without first checking it. A shared selector
        // with Initializable is stronger evidence, but either case warrants keeping it.
        if !guard.writers.is_subset(&guard.readers) {
            let initializes = self.variables.iter().filter(|v| v.slot == INITIALIZABLE).any(|v| {
                v.writers.intersection(&guard.writers).any(|s| !guard.readers.contains(s))
            });
            return if initializes { SharesInitializerWriter } else { SeparateWriter };
        }
        if self.truncated || guard.readers.is_empty() || guard.writers.is_empty() {
            return IncompleteEvidence;
        }
        // ERC-7201 roots are aligned to 256 words. Only use a high, aligned key as a
        // reason to keep an ambiguous guard. Alignment alone never removes a field.
        if self
            .variables
            .iter()
            .any(|v| v.slot != GUARD && v.slot[31] == 0 && v.slot[..16] != [0; 16])
        {
            return PossibleNamespacedStorage;
        }
        EachKnownWriterAlsoReads
    }
}
