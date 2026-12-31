use crate::{
    fields::{Fields, Part},
    memory::Memory,
    value::{
        Load,
        Value::{self, *},
    },
    LayoutResult, StorageKind,
};
use alloy::primitives::{Selector, U256};
use hashbrown::{hash_map::DefaultHashBuilder, HashMap, HashSet};
use heimdall_vm::core::{
    opcodes::*,
    program::{BlockId, DecodedInstruction, Program},
    HardFork,
};
use std::{
    collections::VecDeque,
    hash::{BuildHasher, Hasher},
};

// Bound both the total work and live state, independent of the host clock.
// Charge for walking a block and for hashing/cloning its entry stack. This
// also bounds the total size of the snapshots retained during widening.
const MAX_WORK: usize = 1_000_000;
const MAX_PENDING: usize = 1024;
const WIDEN_AFTER: usize = 8;

#[derive(Clone, Default, Hash)]
struct State {
    stack: Vec<Value>,
    memory: Memory,
    selector: Option<Selector>,
}

#[derive(Default)]
struct Visits {
    remaining: usize,
    joined: Option<Box<State>>,
}

impl Visits {
    // Widen changing loop counters to unknown while retaining stable slot addresses.
    // Never join stacks with incompatible function return addresses.
    fn merge(&mut self, state: &mut State) -> bool {
        if self.remaining > 0 {
            self.remaining -= 1;
            return true;
        }
        let Some(old) = &mut self.joined else {
            self.joined = Some(Box::new(state.clone()));
            return true;
        };
        let mut changed = false;
        for (x, y) in old.stack.iter_mut().zip(&state.stack) {
            if *x != Unknown && x != y {
                changed = true;
                *x = Unknown;
            }
        }
        if old.memory.intersect(&state.memory) || changed {
            state.clone_from(old);
            return true;
        }
        false
    }
}

#[derive(Default)]
struct Analysis {
    fields: Fields,
    result: LayoutResult,
    pending: VecDeque<(BlockId, State)>,
}

impl Analysis {
    fn enqueue(&mut self, block: BlockId, state: State) {
        if self.pending.len() < MAX_PENDING {
            self.pending.push_back((block, state));
        } else {
            self.result.truncated = true;
        }
    }

    fn successor(&mut self, block: BlockId, mut state: State, condition: Value, jump: bool) {
        if let Dispatch(sel, on_jump) = condition {
            if on_jump == jump {
                state.selector.get_or_insert(sel);
            }
        }
        self.enqueue(block, state);
    }

    fn branch(
        &mut self,
        program: &Program,
        id: BlockId,
        state: State,
        target: Value,
        condition: Value,
    ) {
        let block = &program.blocks[id.index()];
        let fallthrough = program.blocks.get(id.index() + 1);
        if condition == Constant(U256::ZERO) {
            if let Some(next) = fallthrough {
                self.enqueue(next.id, state);
            }
            return;
        }
        if !matches!(condition, Constant(_)) {
            if let Some(next) = fallthrough {
                self.successor(next.id, state.clone(), condition, false);
            }
        }
        if let Some(dest) = target.index() {
            if let Some(next) =
                program.block_at(dest).filter(|b| program.bytecode[b.start_pc] == JUMPDEST)
            {
                self.successor(next.id, state, condition, true);
            }
        } else if !matches!(target, Constant(_)) {
            self.result.unresolved.insert(block.end_pc - 1);
        }
    }

    fn load(&mut self, key: Value, pc: usize, selector: Option<Selector>) -> Value {
        let Some((slot, kind)) = key.location() else {
            self.result.unresolved.insert(pc);
            return Unknown;
        };
        self.fields.read(slot, kind, Part::WORD, (pc, selector));
        if kind == StorageKind::Scalar {
            Word(Load { slot, pc }, 0)
        } else {
            Unknown
        }
    }

    fn store(&mut self, key: Value, value: Value, pc: usize, selector: Option<Selector>) {
        let Some((slot, kind)) = key.location() else {
            self.result.unresolved.insert(pc);
            return;
        };
        let part = match value {
            Update(load, part) if load.slot == slot && kind == StorageKind::Scalar => {
                self.fields.preserve(slot, (load.pc, selector), part);
                part
            }
            _ => Part::WORD,
        };
        self.fields.write(slot, kind, part, (pc, selector));
    }

    // EVM operands are popped top first. The slice is in stack order,
    // so for CALL the bottom two items are the return size and offset.
    fn evaluate(
        &mut self,
        ins: &DecodedInstruction,
        args: &[Value],
        memory: &mut Memory,
        selector: Option<Selector>,
        code: &[u8],
    ) -> Value {
        let mut operands = args.iter().rev().copied();
        let a = operands.next().unwrap_or(Unknown);
        let b = operands.next().unwrap_or(Unknown);
        let c = operands.next().unwrap_or(Unknown);
        let op = ins.opcode;
        match op {
            PC => return Constant(U256::from(ins.pc)),
            CODESIZE => return Constant(U256::from(code.len())),
            CALLDATALOAD if a.index() == Some(0) => return Calldata,
            CALLDATALOAD => return Symbol(ins.pc),
            MLOAD => {
                return match memory.load(a) {
                    Unknown if a.index() == Some(64) => Pointer(ins.pc, 0),
                    value => value,
                }
            }
            MSTORE => {
                if a.index() == Some(0) {
                    if let Constant(n) = b {
                        self.fields.literal(n);
                    }
                }
                memory.store(a, b, 32);
            }
            MSTORE8 => memory.store(a, Unknown, 1),
            CODECOPY if c.index() == Some(32) => {
                let word = b.index().and_then(|i| code.get(i..)).and_then(|s| s.get(..32));
                let value = word.map_or(Unknown, |bytes| {
                    let n = U256::from_be_slice(bytes);
                    self.fields.literal(n);
                    memory.literal(n, &self.fields)
                });
                memory.store(a, value, 32);
            }
            MCOPY if c.index() == Some(32) => memory.store(a, memory.load(b), 32),
            CALLDATACOPY | RETURNDATACOPY | CODECOPY | MCOPY => memory.invalidate(a, c),
            EXTCODECOPY => memory.invalidate(b, args[0]),
            CALL | CALLCODE | STATICCALL | DELEGATECALL => memory.invalidate(args[1], args[0]),
            SHA3 => return memory.hash(a, b),
            SLOAD => return self.load(a, ins.pc, selector),
            SSTORE => self.store(a, b, ins.pc, selector),
            ISZERO => return a.is_zero(),
            NOT => {
                if let Constant(n) = a {
                    return Constant(!n);
                }
            }
            _ if args.len() == 2 => {
                let value = a.binary(op, b, &mut self.fields, selector);
                return match (op, value) {
                    (AND | MOD, Unknown) => Symbol(ins.pc),
                    _ => value,
                };
            }
            _ => {}
        }
        Unknown
    }

    fn visit(&mut self, program: &Program, id: BlockId, mut state: State) {
        for ins in program.block_instructions(id) {
            let op = ins.opcode;
            let info = OpCodeInfo::from(op);
            let len = state.stack.len();
            let Some(base) = len.checked_sub(info.inputs() as usize) else {
                return;
            };
            if info.terminating() || base + info.outputs() as usize > 1024 {
                return;
            }
            match op {
                PUSH0 => state.stack.push(Constant(U256::ZERO)),
                PUSH1..=PUSH32 => {
                    let n = ins.push_value().expect("PUSH instruction");
                    if op == PUSH32 {
                        self.fields.literal(n);
                    }
                    state.stack.push(state.memory.literal(n, &self.fields));
                }
                DUP1..=DUP16 => state.stack.push(state.stack[base]),
                SWAP1..=SWAP16 => state.stack.swap(base, len - 1),
                JUMP | JUMPI => {
                    let dest = state.stack[len - 1];
                    let condition =
                        if op == JUMP { Constant(U256::from(1)) } else { state.stack[base] };
                    state.stack.truncate(base);
                    return self.branch(program, id, state, dest, condition);
                }
                _ => {
                    // Even unmodelled operations obey the VM's stack effects.
                    let value = self.evaluate(
                        ins,
                        &state.stack[base..],
                        &mut state.memory,
                        state.selector,
                        &program.bytecode,
                    );
                    state.stack.truncate(base);
                    if info.outputs() == 1 {
                        state.stack.push(value);
                    }
                }
            }
        }
        if let Some(next) = program.blocks.get(id.index() + 1) {
            self.enqueue(next.id, state);
        }
    }
}

/// Infer persistent storage fields without network access, using runtime bytecode directly.
///
/// The traversal explores both sides of unknown branches. Repeated block entries retain
/// distinct return addresses and scratch memory, so shared helpers can access different roots.
pub fn analyze(code: &[u8]) -> LayoutResult {
    let program = Program::decode(code, HardFork::Latest);
    let mut analysis = Analysis::default();
    if let Some(entry) = program.blocks.first() {
        analysis.enqueue(entry.id, State::default());
    }
    let mut visits = HashMap::new();
    let mut seen = HashSet::new();
    let hasher = DefaultHashBuilder::default();
    let mut work = 0;
    while let Some((id, mut state)) = analysis.pending.pop_front() {
        work += 1 + state.stack.len() / 4;
        if work > MAX_WORK {
            analysis.result.truncated = true;
            break;
        }
        let initial = hasher.hash_one(&state);
        if !seen.insert((id, initial)) {
            continue;
        }
        // Solidity implements internal calls with jumps. Separate candidate
        // return PCs before joining paths through a shared helper.
        let mut returns = hasher.build_hasher();
        for (i, word) in state.stack.iter().enumerate() {
            if let Some(pc) = word.index() {
                if program.bytecode.get(pc) == Some(&JUMPDEST) && program.is_valid_jumpdest(pc) {
                    returns.write_usize(i);
                    returns.write_usize(pc);
                }
            }
        }
        let visit = visits
            .entry((id, state.selector, state.stack.len(), returns.finish()))
            .or_insert(Visits { remaining: WIDEN_AFTER, ..Visits::default() });
        if !visit.merge(&mut state) {
            continue;
        }
        work += program.block_instructions(id).len();
        if work > MAX_WORK {
            analysis.result.truncated = true;
            break;
        }
        analysis.visit(&program, id, state);
    }
    analysis.result.variables = analysis.fields.finish();
    analysis.result
}
