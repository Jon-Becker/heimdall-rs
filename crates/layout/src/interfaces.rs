use crate::{FieldLayout, SlotEvidence};
use alloy::primitives::{Selector, B256, U256};
use clap::Parser;
use derive_builder::Builder;
use heimdall_config::parse_url_arg;
use serde::Serialize;
use std::{borrow::Borrow, collections::BTreeSet, fmt};

/// Arguments for storage layout inference.
#[derive(Debug, Clone, Parser, Builder)]
#[clap(override_usage = "heimdall layout <TARGET> [OPTIONS]")]
pub struct LayoutArgs {
    /// Runtime bytecode, a hex file, or a deployed contract address.
    pub target: String,

    /// RPC provider or MESC endpoint for a deployed contract.
    #[clap(long, short, value_parser = parse_url_arg, default_value = "", hide_default_value = true)]
    #[builder(default)]
    pub rpc_url: String,

    /// Emit machine-readable JSON.
    #[clap(long)]
    #[builder(default)]
    pub json: bool,

    /// Output directory, or 'print' to write to stdout.
    #[clap(long, short, default_value = "print")]
    #[builder(default = "String::from(\"print\")")]
    pub output: String,

    /// Optional filename prefix when writing to a directory.
    #[clap(long, short, default_value = "", hide_default_value = true)]
    #[builder(default)]
    pub name: String,
}

impl LayoutArgsBuilder {
    /// Create a builder using the command defaults.
    pub fn new() -> Self {
        Self::default()
    }
}

/// Shape of the access rooted at a persistent storage slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StorageKind {
    /// A whole word or a packed field.
    Scalar,
    /// A key and the root slot are hashed together.
    Mapping,
    /// Elements begin at the hash of the length slot.
    DynamicArray,
    /// Solidity bytes or string data with a short/long encoding flag.
    Bytes,
}

/// A storage field inferred from the reachable code.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct StorageVariable {
    /// Root storage slot, including all 32 bytes.
    pub slot: B256,
    /// Byte offset from the least significant end of the slot.
    pub offset: u8,
    /// Number of bytes occupied in the root slot.
    pub width: u8,
    /// Observed storage shape.
    pub kind: StorageKind,
    /// Known selectors reading the field.
    pub readers: BTreeSet<Selector>,
    /// Known selectors writing the field.
    pub writers: BTreeSet<Selector>,
    /// Bytecode offsets of the contributing SLOAD instructions.
    pub reads: BTreeSet<usize>,
    /// Bytecode offsets of the contributing SSTORE instructions.
    pub writes: BTreeSet<usize>,
}

/// Results ordered by slot and byte offset.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct LayoutResult {
    /// Inferred persistent storage fields.
    pub variables: Vec<StorageVariable>,
    /// Bytecode offsets where a storage key or jump target could not be resolved.
    pub unresolved: BTreeSet<usize>,
    /// Whether the traversal reached an analysis limit.
    pub truncated: bool,
}

impl fmt::Display for StorageKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(match self {
            Self::Scalar => "scalar",
            Self::Mapping => "mapping",
            Self::DynamicArray => "dynamic_array",
            Self::Bytes => "bytes",
        })
    }
}

impl StorageVariable {
    fn access(&self, selector: Option<&Selector>) -> &'static str {
        let read = selector.map_or(!self.reads.is_empty(), |s| self.readers.contains(s));
        let write = selector.map_or(!self.writes.is_empty(), |s| self.writers.contains(s));
        match (read, write) {
            (true, true) => "read/write",
            (true, false) => "read",
            (false, true) => "write",
            (false, false) => "-",
        }
    }
}

struct Table<'a, T>(&'a [T]);

impl<T: Borrow<StorageVariable>> fmt::Display for Table<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(last) = self.0.last() {
            let last = last.borrow();
            let slot_width = (U256::from_be_bytes(last.slot.0).bit_len().div_ceil(4) + 2).max(4);
            writeln!(
                f,
                "{:<slot_width$}  OFFSET  WIDTH  {:<13}  {:<10}  SELECTOR",
                "SLOT", "KIND", "ACCESS"
            )?;
            for variable in self.0 {
                let v = variable.borrow();
                let slot = format!("{:#x}", U256::from_be_bytes(v.slot.0));
                let mut selectors = v.readers.union(&v.writers);
                let first = selectors.next();
                for selector in std::iter::once(first).chain(selectors.map(Some)) {
                    write!(
                        f,
                        "{slot:<slot_width$}  {:>6}  {:>5}  {:<13}  {:<10}  ",
                        v.offset,
                        v.width,
                        v.kind,
                        v.access(selector)
                    )?;
                    match selector {
                        Some(s) => writeln!(f, "{s}")?,
                        None => writeln!(f, "?")?,
                    }
                }
            }
        } else {
            writeln!(f, "No persistent storage fields resolved.")?;
        }
        Ok(())
    }
}

fn write_diagnostics(
    f: &mut fmt::Formatter<'_>,
    unresolved: &BTreeSet<usize>,
    truncated: bool,
) -> fmt::Result {
    if !unresolved.is_empty() {
        write!(f, "Unresolved instructions")?;
        for pc in unresolved {
            write!(f, " {pc:#x}")?;
        }
        writeln!(f)?;
    }
    if truncated {
        writeln!(f, "Analysis truncated. Results may be incomplete.")?;
    }
    Ok(())
}

impl fmt::Display for LayoutResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Table(&self.variables).fmt(f)?;
        write_diagnostics(f, &self.unresolved, self.truncated)
    }
}

impl fmt::Display for FieldLayout<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.variables.is_empty() && !self.auxiliary.is_empty() {
            writeln!(f, "No likely declared fields.")?;
        } else {
            Table(&self.variables).fmt(f)?;
        }
        if !self.auxiliary.is_empty() {
            writeln!(f, "\nLikely auxiliary storage")?;
            Table(&self.auxiliary).fmt(f)?;
        }
        if !self.slot_roles.is_empty() {
            writeln!(f, "\nSlot roles")?;
            for role in &self.slot_roles {
                writeln!(f, "{}  {} ({})", role.slot, role.role, role.evidence)?;
            }
        }
        write_diagnostics(f, self.unresolved, self.truncated)
    }
}

impl fmt::Display for SlotEvidence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::KnownProxyWord => "known proxy word",
            Self::EachKnownWriterAlsoReads => "every known writer also reads",
            Self::SharesInitializerWriter => "shares a writer with Initializable",
            Self::SeparateWriter => "a writer has no observed read",
            Self::IncompleteEvidence => "incomplete evidence",
            Self::PossibleNamespacedStorage => "possible namespaced storage",
        })
    }
}
