use crate::{
    core::{ir::Expr, types::SolidityType},
    interfaces::{AnalyzedFunction, CalldataFrame, TypeHeuristic},
};
use alloy::primitives::U256;
use alloy_dyn_abi::DynSolType;
use hashbrown::{HashMap, HashSet};
use heimdall_common::ether::signatures::{score_signature, ResolvedFunction};
use tracing::trace;

/// A dynamic value occupies one offset word; static aggregates occupy their full inline head.
fn head_words(ty: &DynSolType) -> Option<usize> {
    if ty.is_dynamic() {
        return Some(1);
    }
    match ty {
        DynSolType::FixedArray(element, length) => head_words(element)?.checked_mul(*length),
        DynSolType::Tuple(elements) => elements
            .iter()
            .try_fold(0usize, |words, element| words.checked_add(head_words(element)?)),
        _ => Some(1),
    }
}

struct Parameter {
    start: usize,
    end: usize,
    ty: DynSolType,
}

fn parameter_layout(signature: &ResolvedFunction) -> Option<Vec<Parameter>> {
    // The separate input metadata uses ABI JSON names ("tuple[]"), which omit
    // components. The canonical signature retains the complete parameter layout.
    let parameters = signature.signature.get(signature.signature.find('(')?..)?;
    let DynSolType::Tuple(inputs) = DynSolType::parse(parameters).ok()? else {
        return None;
    };
    let mut start = 0usize;
    inputs
        .into_iter()
        .map(|ty| {
            let words = head_words(&ty)?;
            let end = start.checked_add(words)?;
            // Empty aggregates have no observable ABI word and cannot explain a calldata load.
            if words == 0 {
                return None;
            }
            let parameter = Parameter { start, end, ty };
            start = end;
            Some(parameter)
        })
        .collect()
}

/// Locate one observed word without expanding arrays (whose lengths may be untrusted).
fn head_value(ty: &DynSolType, word: usize, expr: Expr) -> Option<(&DynSolType, Expr)> {
    if ty.is_dynamic() {
        return (word == 0).then_some((ty, expr));
    }
    match ty {
        DynSolType::FixedArray(element, length) => {
            let width = head_words(element)?;
            let index = word.checked_div(width)?;
            if index >= *length {
                return None;
            }
            head_value(
                element,
                word % width,
                Expr::Index {
                    base: Box::new(expr),
                    index: Box::new(Expr::Literal(U256::from(index))),
                },
            )
        }
        DynSolType::Tuple(elements) => {
            let mut remaining = word;
            for (index, element) in elements.iter().enumerate() {
                let width = head_words(element)?;
                if remaining < width {
                    return head_value(
                        element,
                        remaining,
                        Expr::Member { base: Box::new(expr), member: format!("component{index}") },
                    );
                }
                remaining = remaining.checked_sub(width)?;
            }
            None
        }
        _ => (word == 0).then_some((ty, expr)),
    }
}

fn observed_value(layout: &[Parameter], word: usize) -> Option<(&DynSolType, Expr)> {
    let (index, parameter) = layout
        .iter()
        .enumerate()
        .find(|(_, parameter)| parameter.start <= word && word < parameter.end)?;
    head_value(&parameter.ty, word - parameter.start, Expr::identifier(format!("arg{index}")))
}

fn parameter_matches(frame: &CalldataFrame, ty: &DynSolType) -> bool {
    match &frame.dynamic_type {
        Some(SolidityType::Bytes) => matches!(ty, DynSolType::Bytes | DynSolType::String),
        Some(SolidityType::Array { length: None, .. }) => {
            matches!(ty, DynSolType::Array(element) if head_words(element) == Some(1))
        }
        Some(dynamic_type) => *dynamic_type == SolidityType::parse(&ty.to_string()),
        // An unclassified full-width head may be an offset whose decoder was optimized away.
        // A narrower mask is incompatible with a standard ABI offset word.
        None if ty.is_dynamic() => frame.mask_size == 32,
        None if matches!(ty, DynSolType::Bool) && frame.mask_size == 32 => {
            frame.heuristics.contains(&TypeHeuristic::Boolean)
        }
        // An external function pointer has the same ABI word representation as bytes24.
        None if matches!(ty, DynSolType::Function) => frame.mask_size == 24,
        None => {
            frame.potential_types().contains(&SolidityType::parse(&ty.to_string())) ||
                matches!(ty, DynSolType::Int(width) if frame.mask_size == 32 &&
                    frame.heuristics.contains(&TypeHeuristic::Signed(*width as u16)))
        }
    }
}

/// Match observed calldata words, preferring layouts with fewer unobserved head words.
pub(crate) fn match_parameters(
    resolved_functions: Vec<ResolvedFunction>,
    function: &AnalyzedFunction,
) -> Vec<ResolvedFunction> {
    let last_observed = function.arguments.keys().max().copied();
    let mut matches: Vec<_> = resolved_functions
        .into_iter()
        .filter_map(|signature| {
            let layout = parameter_layout(&signature)?;
            // Unread words within an aggregate or before a later read are compatible, but
            // an entirely unobserved trailing parameter cannot justify extending the ABI.
            match (layout.last(), last_observed) {
                (None, None) => {}
                (Some(last), Some(word)) if last.start <= word => {}
                _ => return None,
            }
            let matched = function.arguments.iter().all(|(word, frame)| {
                observed_value(&layout, *word).is_some_and(|(ty, _)| parameter_matches(frame, ty))
            });
            trace!("signature '{}' matches observed calldata: {}", signature.signature, matched);
            let unobserved =
                layout.last().map_or(0, |last| last.end).saturating_sub(function.arguments.len());
            matched.then_some((unobserved, signature))
        })
        .collect();
    matches.sort_by(|(a_words, a), (b_words, b)| {
        a_words.cmp(b_words).then_with(|| {
            score_signature(&b.signature, None).cmp(&score_signature(&a.signature, None))
        })
    });
    matches.into_iter().map(|(_, signature)| signature).collect()
}

/// Convert word-indexed analysis into logical parameters after choosing a compatible signature.
pub(crate) fn apply_resolved_signature(
    function: &mut AnalyzedFunction,
    signature: ResolvedFunction,
) {
    let Some(layout) = parameter_layout(&signature) else {
        return;
    };
    let replacements: HashMap<_, _> = function
        .arguments
        .keys()
        .filter_map(|word| {
            observed_value(&layout, *word).map(|(_, expr)| (format!("arg{word}"), expr))
        })
        .collect();
    for statement in &mut function.statements {
        // The visitor is postorder: inserted arg identifiers must not be remapped a second time.
        statement.visit_exprs_mut(&mut |expr| {
            if let Expr::Identifier(name) = expr {
                if let Some(replacement) = replacements.get(name) {
                    *expr = replacement.clone();
                }
            }
        });
    }
    function.arguments = layout
        .into_iter()
        .enumerate()
        .map(|(index, parameter)| {
            let mut frame =
                function.arguments.get(&parameter.start).cloned().unwrap_or(CalldataFrame {
                    arg_op: String::new(),
                    mask_size: 32,
                    heuristics: HashSet::new(),
                    dynamic_type: None,
                    resolved_type: None,
                });
            frame.resolved_type = Some(SolidityType::parse(&parameter.ty.to_string()));
            (index, frame)
        })
        .collect();
    function.resolved_function = Some(signature);
}

#[cfg(test)]
mod tests;
