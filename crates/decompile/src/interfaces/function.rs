use std::collections::BTreeSet;

use hashbrown::{HashMap, HashSet};

use alloy::primitives::U256;
use heimdall_common::ether::signatures::ResolvedFunction;
use heimdall_vm::core::{opcodes::WrappedOpcode, types::byte_size_to_type};

use crate::core::{
    analyze::AnalyzerType,
    ir::{RenderTarget, Statement},
    types::SolidityType,
};

/// The [`AnalyzedFunction`] struct represents a function that has been analyzed by the decompiler.
#[derive(Clone, Debug)]
pub(crate) struct AnalyzedFunction {
    /// the function's 4byte selector
    pub selector: String,

    /// argument structure:
    ///   - key : slot operations of the argument.
    ///   - value : tuple of ({slot: U256, mask: usize}, potential_types)
    pub arguments: HashMap<usize, CalldataFrame>,

    /// A calldata load was observed, including reads that are not aligned ABI heads.
    pub has_calldata_loads: bool,

    /// memory structure:
    ///   - key : slot of the argument. I.E: slot 0 is CALLDATALOAD(4).
    ///   - value : tuple of ({value: U256, operation: WrappedOpcode})
    pub memory: HashMap<U256, StorageFrame>,

    /// returns the return type for the function.
    pub returns: Option<SolidityType>,

    /// Structured statements produced by analysis before source rendering.
    pub statements: Vec<Statement>,

    /// Rendered function logic. This is populated at the postprocessing boundary.
    pub logic: Vec<String>,

    /// holds all found event selectors found
    pub events: BTreeSet<U256>,

    /// holds all found custom error selectors found
    pub errors: BTreeSet<U256>,

    /// stores the matched resolved function for this Functon
    pub resolved_function: Option<ResolvedFunction>,

    /// stores decompiler notices
    pub notices: Vec<String>,

    /// modifiers
    pub pure: bool,
    pub view: bool,
    pub payable: bool,

    /// whether this is the fallback function for the contract
    pub fallback: bool,

    /// the analyzer type used to analyze this function
    pub analyzer_type: AnalyzerType,

    /// the underlying storage variable, if this is a public getter
    pub maybe_getter_for: Option<String>,

    /// optional constant value for this function
    pub constant_value: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct StorageFrame {
    pub operation: WrappedOpcode,
    pub value: U256,
}

#[derive(Clone, Debug)]
pub(crate) struct CalldataFrame {
    pub arg_op: String,
    pub mask_size: usize,
    pub heuristics: HashSet<TypeHeuristic>,
    /// Dynamic shape established by calldata length/bounds checks.
    pub dynamic_type: Option<SolidityType>,
    /// Exact parameter type from a compatible resolved signature, after head-word normalization.
    pub resolved_type: Option<SolidityType>,
}

impl CalldataFrame {
    /// Get the potential types for the given argument
    pub(crate) fn potential_types(&self) -> Vec<SolidityType> {
        if let Some(ty) = &self.resolved_type {
            return vec![ty.clone()];
        }
        if let Some(ty) = &self.dynamic_type {
            return match ty {
                SolidityType::Bytes => vec![SolidityType::Bytes, SolidityType::String],
                ty => vec![ty.clone()],
            };
        }
        // get all potential types that can fit in self.mask_size
        byte_size_to_type(self.mask_size).1.iter().map(|ty| SolidityType::parse(ty)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Hash, Eq)]
pub(crate) enum TypeHeuristic {
    Numeric,
    /// A signed cleanup or cast observed at this bit width; does not narrow the input itself.
    Signed(u16),
    Bytes,
    Boolean,
}

impl AnalyzedFunction {
    pub(crate) fn new(selector: &str, fallback: bool) -> Self {
        AnalyzedFunction {
            selector: if fallback { "00000000".to_string() } else { selector.to_string() },
            arguments: HashMap::new(),
            has_calldata_loads: false,
            memory: HashMap::new(),
            returns: None,
            statements: Vec::new(),
            logic: Vec::new(),
            events: BTreeSet::new(),
            errors: BTreeSet::new(),
            resolved_function: None,
            notices: Vec::new(),
            pure: true,
            view: true,
            payable: true,
            analyzer_type: AnalyzerType::Abi,
            fallback,
            maybe_getter_for: None,
            constant_value: None,
        }
    }

    /// Add a structured statement to this function's intermediate representation.
    pub(crate) fn push_statement(&mut self, statement: Statement) {
        self.statements.push(statement);
    }

    /// Render the intermediate representation for legacy textual postprocessors and output.
    pub(crate) fn render_statements(&mut self) {
        if !self.statements.is_empty() {
            self.statements = self.statements.drain(..).map(Statement::simplify).collect();
            let target = match self.analyzer_type {
                AnalyzerType::Yul => RenderTarget::Yul,
                AnalyzerType::Solidity | AnalyzerType::Abi => RenderTarget::Solidity,
            };
            self.logic = self
                .statements
                .iter()
                .flat_map(|statement| statement.render_lines(target))
                .filter(|line| !line.is_empty())
                .collect();
        }
    }

    /// Whether this is a constant or not
    pub(crate) fn is_constant(&self) -> bool {
        self.pure && self.arguments.is_empty() && !self.has_calldata_loads
    }

    /// Gets the inputs for a range of memory
    pub(crate) fn get_memory_range(&self, _offset: U256, _size: U256) -> Vec<StorageFrame> {
        let mut memory_slice: Vec<StorageFrame> = Vec::new();

        // Safely convert U256 to usize
        let mut offset: usize = std::cmp::min(_offset.try_into().unwrap_or(0), 2048);
        let mut size: usize = std::cmp::min(_size.try_into().unwrap_or(0), 2048);

        // get the memory range
        while size > 0 {
            if let Some(memory) = self.memory.get(&U256::from(offset)) {
                memory_slice.push(memory.clone());
            }
            offset += 32;
            size = size.saturating_sub(32);
        }

        memory_slice
    }

    /// Get the arguments in a sorted vec
    pub(crate) fn sorted_arguments(&self) -> Vec<(usize, CalldataFrame)> {
        let mut arguments: Vec<_> = self.arguments.clone().into_iter().collect();
        arguments.sort_by(|x, y| x.0.cmp(&y.0));
        arguments
    }

    /// The name this function is emitted with in the generated output
    pub(crate) fn emitted_name(&self) -> String {
        match self.resolved_function {
            Some(ref sig) => sig.name.clone(),
            None => format!("Unresolved_{}", self.selector),
        }
    }

    /// The key used to order functions in the generated output. Functions are ordered
    /// alphabetically by their emitted name, using the resolved signature (for overloads) and
    /// the selector (for unresolved names) as tie-breakers.
    fn output_order_key(&self) -> (String, String, String) {
        (
            self.emitted_name().to_lowercase(),
            self.resolved_function.as_ref().map(|sig| sig.signature.clone()).unwrap_or_default(),
            self.selector.clone(),
        )
    }
}

/// Sorts analyzed functions into the deterministic order used by all generated output, so that
/// decompiling the same bytecode twice always yields byte-identical results.
pub(crate) fn sort_analyzed_functions(functions: &mut [AnalyzedFunction]) {
    functions.sort_by_cached_key(|f| f.output_order_key());
}
