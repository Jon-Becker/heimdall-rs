//! Infer storage fields and their accessing selectors from EVM runtime bytecode.
//!
//! The analysis walks reachable code without executing external calls or reading chain state.
//! A field describes an observed access pattern. Casts and hand-written assembly can be
//! indistinguishable from packed source declarations.

mod analysis;
mod fields;
mod interfaces;
mod memory;
mod value;
mod view;

use alloy::primitives::Address;
use heimdall_common::ether::{bytecode::get_bytecode_from_target, rpc::get_code};

pub use analysis::analyze;
pub use interfaces::{LayoutArgs, LayoutArgsBuilder, LayoutResult, StorageKind, StorageVariable};
pub use view::{FieldLayout, LayoutView, SlotEvidence, SlotRole};

/// Failure to load runtime bytecode for storage layout analysis.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A deployed address needs an RPC endpoint.
    #[error("an RPC URL is required for a contract address")]
    MissingRpc,
    /// The target could not be loaded.
    #[error("failed to load runtime bytecode")]
    Load(#[from] eyre::Report),
    /// No code was found at the target.
    #[error("empty runtime bytecode")]
    EmptyBytecode,
}

/// Load a file, raw bytecode or deployed contract and infer its persistent storage layout.
pub async fn layout(args: LayoutArgs) -> Result<LayoutResult, Error> {
    // Never reinterpret an address as 20 bytes of code after a failed RPC request.
    let code = if let Ok(address) = args.target.parse::<Address>() {
        if args.rpc_url.is_empty() {
            return Err(Error::MissingRpc)
        }
        get_code(address, &args.rpc_url).await?
    } else {
        get_bytecode_from_target(&args.target, &args.rpc_url, "").await?
    };
    if code.is_empty() {
        return Err(Error::EmptyBytecode)
    }
    Ok(analyze(&code))
}
