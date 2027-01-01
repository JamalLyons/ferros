//! Where an arm64 function keeps what a call returned.
//!
//! [`Values`] is what is known of a function's registers and stack at one instruction: which
//! hold (a part of) the one value that is followed, the result of a call, and which hold an
//! address on the stack or the place the function's own caller wants its result in. Everything
//! else is [`Value::Unknown`], and so is whatever an instruction does that is not followed here.
//! So the result is never said to be where it may not be.
//!
//! [`Layout`] is what holds for a whole function: where `sp` and `x29` are after its prologue,
//! and the addresses it keeps in stack slots. A slot counts only if every store to it in the
//! function stores the same.
//!
//! # Conventions
//!
//! A result of up to 16 bytes comes back in `x0` and `x1`, or in memory: the caller then passes
//! its address in `x8`. Which of the two depends on the type and on the version of Rust between 9
//! and 16 bytes, where the function's use of `x8` tells. A call keeps `x19`-`x29`, `sp` and the low
//! halves of V8-V15.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::arm64_branch::{Branch, branch};
use super::arm64_flow::{successors, writes};
use super::arm64_frame::{Indexing, bits, register, sign_extend};
use super::arm64_vector;

const FP: u8 = 29;
/// `sp` as a base register and in an addition of a constant.
const SP: u8 = 31;
/// Holds the address for a result in memory.
const RESULT_ADDRESS: u8 = 8;

/// Most bytes of a result that come back in registers.
const MAX_IN_REGISTERS: u64 = 16;
/// Fewest bytes of a result that come back in memory.
const MIN_IN_MEMORY: u64 = 9;

/// Memory with addresses that are known in the function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Area
{
    /// The stack, from `sp` at the function's entry.
    Stack,
    /// Where the function's caller wants the result.
    Returned,
}

/// A place in memory.
pub(crate) type Spot = (Area, i64);

/// What a general register holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Value
{
    Unknown,
    /// An address.
    At(Spot),
    Constant(u64),
    /// The followed result, or a part of it.
    Result,
}

/// Registers and memory at one instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Values
{
    /// `x0`-`x30` and `sp`.
    general: [Value; 32],
    /// Bit `n`: V`n` holds the result or a part of it.
    vectors: u32,
    /// The bytes that hold the result.
    result: BTreeSet<Spot>,
    /// What was stored on this way, by place.
    stored: BTreeMap<Spot, (i64, Value)>,
}

/// A store: place, size, value.
type Store = (Spot, i64, Value);

impl Values
{
    fn unknown() -> Self
    {
        Self {
            general: [Value::Unknown; 32],
            vectors: 0,
            result: BTreeSet::new(),
            stored: BTreeMap::new(),
        }
    }

    fn get(&self, register: u8) -> Value
    {
        self.general[usize::from(register)]
    }

    /// As an operand, where 31 is the zero register.
    fn operand(&self, register: u8) -> Value
    {
        if register == SP {
            Value::Constant(0)
        } else {
            self.get(register)
        }
    }

    fn set(&mut self, register: u8, value: Value)
    {
        self.general[usize::from(register)] = value;
    }

    /// As a destination, where 31 is the zero register.
    fn write(&mut self, register: u8, value: Value)
    {
        if register != SP {
            self.set(register, value);
        }
    }

    fn store(&mut self, at: Spot, size: i64, value: Value)
    {
        for byte in at.1..at.1 + size {
            self.result.remove(&(at.0, byte));
            if value == Value::Result {
                self.result.insert((at.0, byte));
            }
        }
        // No store is larger than 16 bytes, but for a copy, which stores nothing that is kept.
        let near = (at.0, at.1 - 15)..(at.0, at.1 + size);
        let overlapped: Vec<Spot> = self
            .stored
            .range(near)
            .filter(|((_, start), (length, _))| start + length > at.1)
            .map(|(&spot, _)| spot)
            .collect();
        for spot in overlapped {
            self.stored.insert(spot, (self.stored[&spot].0, Value::Unknown));
        }
        self.stored.insert(at, (size.min(16), value));
    }

    fn load(&self, layout: &Layout, at: Spot, size: i64) -> Value
    {
        if self.result.contains(&at) {
            return Value::Result;
        }
        match self.stored.get(&at) {
            Some(&(length, value)) if length == size => value,
            Some(_) => Value::Unknown,
            None if size == 8 => layout.slots.get(&at).copied().unwrap_or(Value::Unknown),
            None => Value::Unknown,
        }
    }

    /// The effect of `insn`, which is no branch and no call. Returns what it stores.
    fn execute(&mut self, layout: &Layout, insn: u32) -> Vec<Store>
    {
        match Operation::decode(insn) {
            Some(Operation::Add { to, from, offset }) => {
                let value = match self.get(from) {
                    Value::At((area, at)) => at.checked_add(offset).map_or(Value::Unknown, |at| Value::At((area, at))),
                    _ => Value::Unknown,
                };
                self.set(to, value);
                Vec::new()
            }
            Some(Operation::Move { to, from, wide }) => {
                let value = match self.operand(from) {
                    Value::At(_) if !wide => Value::Unknown,
                    value => value,
                };
                self.write(to, value);
                Vec::new()
            }
            Some(Operation::Constant { to, value }) => {
                self.write(to, Value::Constant(value));
                Vec::new()
            }
            Some(Operation::Access(access)) => self.access(layout, access),
            None => {
                for register in writes(insn) {
                    self.set(register, Value::Unknown);
                }
                self.vectors &= !arm64_vector::written(insn);
                Vec::new()
            }
        }
    }

    fn access(&mut self, layout: &Layout, access: Access) -> Vec<Store>
    {
        let base = match self.get(access.base) {
            Value::At(spot) => Some(spot),
            _ => None,
        };
        let moved = base.and_then(|(area, at)| Some((area, at.checked_add(access.offset)?)));
        let first = if access.indexing == Indexing::PostIndex { base } else { moved };
        let mut stores = Vec::new();
        // Both values of a pair are read before anything is written.
        let values: Vec<Value> = access
            .registers
            .iter()
            .map(|&register| {
                if !access.simd {
                    self.operand(register)
                } else if self.vectors & (1 << register) != 0 {
                    Value::Result
                } else {
                    Value::Unknown
                }
            })
            .collect();
        for (index, (&register, value)) in (0i64..).zip(access.registers.iter().zip(values)) {
            let spot = first.and_then(|(area, at)| Some((area, at.checked_add(index * access.size)?)));
            if !access.load {
                if let Some(spot) = spot {
                    let whole = access.size == 8 || !matches!(value, Value::At(_));
                    let value = if whole { value } else { Value::Unknown };
                    self.store(spot, access.size, value);
                    stores.push((spot, access.size, value));
                }
                continue;
            }
            let value = spot.map_or(Value::Unknown, |spot| self.load(layout, spot, access.size));
            if access.simd {
                self.vectors &= !(1 << register);
                if value == Value::Result {
                    self.vectors |= 1 << register;
                }
            } else {
                self.write(register, value);
            }
        }
        if access.indexing != Indexing::Offset {
            self.set(access.base, moved.map_or(Value::Unknown, Value::At));
        }
        stores
    }

    /// The registers a call does not keep.
    fn forget_for_call(&mut self)
    {
        for register in (0..19).chain([30]) {
            self.set(register, Value::Unknown);
        }
        self.vectors = 0;
    }

    /// Whether the first argument of a call is the result: in registers, or its address.
    fn has_argument(&self) -> bool
    {
        match self.get(0) {
            Value::Result => true,
            Value::At(spot) => self.result.contains(&spot),
            _ => false,
        }
    }

    /// Whether an argument of a call is an address from which the callee can get at the result.
    fn lends_result(&self, layout: &Layout) -> bool
    {
        let near = |(area, at): Spot| (at..at + 64).map(move |at| (area, at));
        (0..8).filter_map(|register| self.spot(register)).any(|lent| {
            near(lent).any(|spot| {
                let inner = match self.stored.get(&spot) {
                    Some(&(_, value)) => value,
                    None => layout.slots.get(&spot).copied().unwrap_or(Value::Unknown),
                };
                matches!(inner, Value::At(inner) if self.result.contains(&inner))
            })
        })
    }

    fn spot(&self, register: u8) -> Option<Spot>
    {
        match self.get(register) {
            Value::At(spot) => Some(spot),
            _ => None,
        }
    }
}

/// An instruction that is followed.
#[derive(Debug, Clone, Copy)]
enum Operation
{
    /// `to = from + offset`, 64 bits, where 31 is `sp`.
    Add
    {
        to: u8,
        from: u8,
        offset: i64,
    },
    Move
    {
        to: u8,
        from: u8,
        wide: bool,
    },
    Constant
    {
        to: u8,
        value: u64,
    },
    Access(Access),
}

/// A load or store of one register or two.
#[derive(Debug, Clone, Copy)]
struct Access
{
    load: bool,
    simd: bool,
    registers: Registers,
    /// Bytes per register.
    size: i64,
    base: u8,
    offset: i64,
    indexing: Indexing,
}

/// One register or two.
#[derive(Debug, Clone, Copy)]
struct Registers
{
    registers: [u8; 2],
    count: usize,
}

impl Registers
{
    fn iter(&self) -> std::slice::Iter<'_, u8>
    {
        self.registers[..self.count].iter()
    }
}

impl Operation
{
    fn decode(insn: u32) -> Option<Self>
    {
        let (rd, rn) = (register(insn, 0), register(insn, 5));
        // `add`/`sub x<d>, x<n>, #imm`, without flags.
        if bits(insn, 23, 6) == 0b10_0010 && bits(insn, 31, 1) == 1 && bits(insn, 29, 1) == 0 {
            let shift = if bits(insn, 22, 1) == 1 { 12 } else { 0 };
            let imm = i64::from(bits(insn, 10, 12)) << shift;
            let offset = if bits(insn, 30, 1) == 1 { -imm } else { imm };
            return Some(Self::Add {
                to: rd,
                from: rn,
                offset,
            });
        }
        // `mov x<d>, x<m>`: `orr` with the zero register and no shift.
        if insn & 0x7fff_ffe0 & !(0x1f << 16) == 0x2a00_03e0 {
            return Some(Self::Move {
                to: rd,
                from: register(insn, 16),
                wide: bits(insn, 31, 1) == 1,
            });
        }
        // `movz`.
        if insn & 0x7f80_0000 == 0x5280_0000 {
            let value = u64::from(bits(insn, 5, 16)) << (16 * bits(insn, 21, 2));
            return Some(Self::Constant { to: rd, value });
        }
        Access::decode(insn).map(Self::Access)
    }
}

impl Access
{
    fn decode(insn: u32) -> Option<Self>
    {
        let simd = bits(insn, 26, 1) == 1;
        let (rt, rn) = (register(insn, 0), register(insn, 5));
        match bits(insn, 27, 3) {
            0b101 if bits(insn, 25, 1) == 0 => {
                let size = match (simd, bits(insn, 30, 2)) {
                    (false, 0) | (true, 0) => 4,
                    (false, 2) | (true, 1) => 8,
                    (true, 2) => 16,
                    // `ldpsw` changes the value.
                    _ => return None,
                };
                let indexing = match bits(insn, 23, 2) {
                    0 | 2 => Indexing::Offset,
                    1 => Indexing::PostIndex,
                    _ => Indexing::PreIndex,
                };
                Some(Self {
                    load: bits(insn, 22, 1) == 1,
                    simd,
                    registers: Registers {
                        registers: [rt, register(insn, 10)],
                        count: 2,
                    },
                    size,
                    base: rn,
                    offset: sign_extend(bits(insn, 15, 7), 7) * size,
                    indexing,
                })
            }
            0b111 => {
                let (size, load) = match (simd, bits(insn, 30, 2), bits(insn, 22, 2)) {
                    (true, 0, opc @ 2..) => (16, opc == 3),
                    (true, size, opc @ ..2) => (1 << size, opc == 1),
                    (false, size, opc @ ..2) => (1 << size, opc == 1),
                    // Loads with a sign, and `prfm`.
                    _ => return None,
                };
                let (offset, indexing) = match (bits(insn, 24, 2), bits(insn, 21, 1), bits(insn, 10, 2)) {
                    (1, _, _) => (i64::from(bits(insn, 10, 12)) * size, Indexing::Offset),
                    (0, 0, form) => {
                        let indexing = match form {
                            1 => Indexing::PostIndex,
                            3 => Indexing::PreIndex,
                            _ => Indexing::Offset,
                        };
                        (sign_extend(bits(insn, 12, 9), 9), indexing)
                    }
                    _ => return None,
                };
                Some(Self {
                    load,
                    simd,
                    registers: Registers {
                        registers: [rt, 0],
                        count: 1,
                    },
                    size,
                    base: rn,
                    offset,
                    indexing,
                })
            }
            _ => None,
        }
    }
}

/// What holds for a whole function.
#[derive(Debug)]
pub(crate) struct Layout
{
    start: u64,
    code: Vec<u32>,
    sp: Value,
    fp: Value,
    /// Addresses and constants that the function keeps on its stack.
    slots: BTreeMap<Spot, Value>,
    /// Whether the function uses the address in `x8` it was called with.
    takes_result_address: bool,
    /// The call it hands that address on to, if it does not use it itself.
    hands_address_to: Option<u64>,
}

/// How a function returns its result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Convention
{
    Registers,
    /// This many bytes, or at least these.
    Memory(u64),
}

impl Layout
{
    /// Read the function whose code is `code` and starts at `start`.
    pub(crate) fn new(start: u64, code: Vec<u32>) -> Self
    {
        let mut layout = Self {
            start,
            code,
            sp: Value::Unknown,
            fp: Value::Unknown,
            slots: BTreeMap::new(),
            takes_result_address: false,
            hands_address_to: None,
        };
        // An address in a slot can depend on one in another slot.
        for _ in 0..3 {
            let slots = layout.scan(None).1;
            if slots == layout.slots {
                break;
            }
            layout.slots = slots;
        }
        layout
    }

    fn address(&self, index: usize) -> u64
    {
        self.start + index as u64 * 4
    }

    /// The instruction at `address`, which is in the function.
    pub(crate) fn instruction(&self, address: u64) -> Option<u32>
    {
        let offset = address.checked_sub(self.start)?;
        self.code.get(usize::try_from(offset / 4).ok()?).copied()
    }

    /// Execute the code in the order it is in, with the registers unknown again wherever a
    /// thread can come from elsewhere. Returns the registers at `stop`, and the slots.
    fn scan(&mut self, stop: Option<u64>) -> (Option<Values>, BTreeMap<Spot, Value>)
    {
        let mut targets = HashSet::new();
        for index in 0..self.code.len() {
            let next = self.address(index) + 4;
            let ways = successors(next - 4, self.code[index]).unwrap_or_default();
            targets.extend(ways.into_iter().filter(|&way| way != next));
        }
        let mut values = Values::unknown();
        values.set(SP, Value::At((Area::Stack, 0)));
        values.set(RESULT_ADDRESS, Value::At((Area::Returned, 0)));
        // In the order of the code, nothing has written `x8` yet.
        let mut untouched = true;
        let mut in_prologue = true;
        let mut slots = BTreeMap::<Spot, Option<Value>>::new();
        let mut stored = BTreeMap::<Spot, i64>::new();
        for index in 0..self.code.len() {
            let (at, insn) = (self.address(index), self.code[index]);
            let call = matches!(branch(insn), Some(Branch::Call(_) | Branch::CallRegister(_)));
            let goes_on = call || successors(at, insn).is_some_and(|ways| ways == [at + 4]);
            if in_prologue && (call || !goes_on || targets.contains(&at)) {
                (self.sp, self.fp) = (values.get(SP), values.get(FP));
                in_prologue = false;
            }
            if targets.contains(&at) {
                values = self.start_of_block(untouched);
            }
            if stop == Some(at) {
                return (Some(values), BTreeMap::new());
            }
            if call {
                if untouched && !self.takes_result_address {
                    self.hands_address_to.get_or_insert(at);
                }
                values.forget_for_call();
                untouched = false;
                continue;
            }
            if !goes_on {
                values = self.start_of_block(untouched);
                continue;
            }
            let address = values.get(RESULT_ADDRESS);
            let takes = untouched && reads_result_address(insn);
            self.takes_result_address |= takes;
            let stores = {
                let layout = &*self;
                values.execute(layout, insn)
            };
            untouched &= values.get(RESULT_ADDRESS) == address && !writes(insn).contains(&RESULT_ADDRESS);
            for (spot, size, value) in stores {
                let keeps = size == 8 && matches!(value, Value::At(_) | Value::Constant(_));
                let near = (spot.0, spot.1 - 15)..(spot.0, spot.1 + size);
                let others: Vec<Spot> = stored
                    .range(near)
                    .filter(|((_, start), length)| start + **length > spot.1)
                    .map(|(&other, _)| other)
                    .collect();
                let fits = keeps
                    && others
                        .iter()
                        .all(|&other| other == spot && slots.get(&other) == Some(&Some(value)));
                for other in others {
                    slots.insert(other, None);
                }
                slots.insert(spot, fits.then_some(value));
                stored.insert(spot, size.max(stored.get(&spot).copied().unwrap_or(0)));
            }
        }
        let slots = slots.into_iter().filter_map(|(spot, value)| Some((spot, value?))).collect();
        (None, slots)
    }

    fn start_of_block(&self, untouched: bool) -> Values
    {
        let mut values = Values::unknown();
        values.set(SP, self.sp);
        values.set(FP, self.fp);
        if untouched {
            values.set(RESULT_ADDRESS, Value::At((Area::Returned, 0)));
        }
        values
    }

    /// The call whose callee gets the address for a result that this function may have been
    /// called with. Only the callee tells whether there was one.
    pub(crate) fn hands_address_to(&self) -> Option<u64>
    {
        self.hands_address_to
    }

    /// How the function returns a value of `size` bytes, if it is known.
    pub(crate) fn convention(&self, size: Option<u64>) -> Convention
    {
        match size {
            Some(size @ ..MIN_IN_MEMORY) if size > 0 => Convention::Registers,
            Some(size) if size > MAX_IN_REGISTERS || self.takes_result_address => Convention::Memory(size),
            None if self.takes_result_address => Convention::Memory(MIN_IN_MEMORY),
            _ => Convention::Registers,
        }
    }

    /// What is known when the call at `call` has returned the value that is followed.
    pub(crate) fn after_call(&mut self, call: u64, convention: Convention) -> Option<Values>
    {
        let insn = self.instruction(call)?;
        if !matches!(branch(insn), Some(Branch::Call(_) | Branch::CallRegister(_))) {
            return None;
        }
        let mut values = self.scan(Some(call)).0?;
        values.stored.clear();
        values.returned(convention);
        Some(values)
    }
}

impl Values
{
    /// A call has returned the value that is followed, and nothing else holds it any more.
    fn returned(&mut self, convention: Convention)
    {
        let address = self.spot(RESULT_ADDRESS);
        self.forget_for_call();
        self.result.clear();
        match convention {
            Convention::Registers => {
                self.set(0, Value::Result);
                self.set(1, Value::Result);
            }
            Convention::Memory(size) => {
                let size = i64::try_from(size).unwrap_or(0);
                if let Some((area, at)) = address {
                    self.stored
                        .retain(|&(other, start), _| other != area || start >= at + size || start + 16 <= at);
                    self.result.extend((at..at + size).map(|at| (area, at)));
                }
            }
        }
    }

    /// The effect of an instruction that is no branch and no call.
    pub(crate) fn step(&mut self, layout: &Layout, insn: u32)
    {
        self.execute(layout, insn);
    }

    /// A call of a method that takes the value and returns another for it. Whether it does take
    /// it.
    pub(crate) fn call_with_result(&mut self, layout: &Layout, convention: Convention) -> bool
    {
        let takes = self.has_argument() && !self.lends_result(layout);
        self.returned(convention);
        takes
    }

    /// Whether the first argument of a call is the value.
    pub(crate) fn passes_result(&self) -> bool
    {
        self.has_argument()
    }

    /// A call that has nothing to do with the value. Whether that is certain.
    pub(crate) fn call_without_result(&mut self, layout: &Layout) -> bool
    {
        let lends = self.has_argument() || self.lends_result(layout);
        self.forget_for_call();
        !lends
    }

    /// A call that copies memory: the address to, the address from, and the size.
    pub(crate) fn copy(&mut self)
    {
        let (to, from) = (self.spot(0), self.spot(1));
        let size = match self.get(2) {
            Value::Constant(size) => i64::try_from(size).ok(),
            _ => None,
        };
        let (Some(to), Some(size)) = (to, size.filter(|size| *size <= 1 << 16)) else {
            // It can go anywhere.
            self.result.clear();
            self.stored.clear();
            self.forget_for_call();
            return;
        };
        let copied: Vec<i64> = from.map_or_else(Vec::new, |(area, at)| {
            (0..size).filter(|byte| self.result.contains(&(area, at + byte))).collect()
        });
        self.forget_for_call();
        for byte in 0..size {
            self.result.remove(&(to.0, to.1 + byte));
        }
        let overlapped: Vec<Spot> = self
            .stored
            .range((to.0, to.1 - 15)..(to.0, to.1 + size))
            .map(|(&spot, _)| spot)
            .collect();
        for spot in overlapped {
            self.stored.insert(spot, (self.stored[&spot].0, Value::Unknown));
        }
        self.result.extend(copied.into_iter().map(|byte| (to.0, to.1 + byte)));
    }

    /// Whether the function returns the value, if it returns now and its own result has
    /// `convention`.
    pub(crate) fn is_returned(&self, convention: Convention) -> bool
    {
        match convention {
            Convention::Registers => self.get(0) == Value::Result,
            Convention::Memory(_) => self.result.iter().any(|(area, _)| *area == Area::Returned),
        }
    }
}

/// Whether `insn` may read `x8`.
fn reads_result_address(insn: u32) -> bool
{
    match Operation::decode(insn) {
        Some(Operation::Add { from, .. } | Operation::Move { from, .. }) => from == RESULT_ADDRESS,
        Some(Operation::Constant { .. }) => false,
        Some(Operation::Access(access)) => {
            access.base == RESULT_ADDRESS
                || !access.load && !access.simd && access.registers.iter().any(|&register| register == RESULT_ADDRESS)
        }
        // The fields where operands are.
        None => [5, 10, 16].into_iter().any(|low| register(insn, low) == RESULT_ADDRESS),
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    const START: u64 = 0x1_0000;
    const PROLOGUE: [u32; 3] = [
        0xd101_83ff, // sub sp, sp, #0x60
        0xa905_7bfd, // stp x29, x30, [sp, #0x50]
        0x9101_43fd, // add x29, sp, #0x50
    ];
    const BL: u32 = 0x9400_0040;
    const RET: u32 = 0xd65f_03c0;
    const ARGUMENT_AT_0X10: u32 = 0x9100_43e0; // add x0, sp, #0x10
    const RESULT_AT_0X10: u32 = 0x9100_43e8; // add x8, sp, #0x10

    /// What is known after `after`, when the call that follows `before` returned the value.
    fn run(before: &[u32], convention: Convention, after: &[u32]) -> (Layout, Values)
    {
        let code = [&PROLOGUE, before, &[BL], after, &[RET]].concat();
        let mut layout = Layout::new(START, code);
        let call = START + 4 * (PROLOGUE.len() + before.len()) as u64;
        let mut values = layout.after_call(call, convention).expect("a call");
        for &insn in after {
            values.step(&layout, insn);
        }
        (layout, values)
    }

    fn passes(before: &[u32], convention: Convention, after: &[u32]) -> bool
    {
        run(before, convention, after).1.passes_result()
    }

    #[test]
    fn a_result_in_registers_is_followed_through_stack_slots_and_moves()
    {
        const SPILL: [u32; 2] = [
            0xb900_0be0, // str w0, [sp, #0x8]
            0xb81f_83a1, // stur w1, [x29, #-0x8]
        ];
        const RELOAD: u32 = 0xb940_0be0; // ldr w0, [sp, #0x8]
        let registers = Convention::Registers;
        assert!(passes(&[], registers, &[]));
        assert!(passes(&[], registers, &[SPILL[0], SPILL[1], RELOAD]));
        let moved = [
            SPILL[1],
            0x5280_0000, // mov w0, #0
            0xb85f_83a1, // ldur w1, [x29, #-0x8]
            0xaa01_03e2, // mov x2, x1
            0xaa02_03e0, // mov x0, x2
        ];
        assert!(passes(&[], registers, &moved));

        // Something else took its place, in the slot or in the register.
        let overwritten = 0xb900_0bff; // str wzr, [sp, #0x8]
        assert!(!passes(&[], registers, &[SPILL[0], overwritten, RELOAD]));
        let a_byte = 0x3900_23e3; // strb w3, [sp, #0x8]
        assert!(!passes(&[], registers, &[SPILL[0], a_byte, RELOAD]));
        assert!(!passes(&[], registers, &[RELOAD]));
        assert!(!passes(&[], registers, &[0x1100_0420])); // add w0, w1, #1
        // Another call returned since.
        let (layout, mut values) = run(&[], registers, &[SPILL[0], 0x5280_0000]); // mov w0, #0
        assert!(values.call_without_result(&layout));
        assert!(!values.passes_result());
        values.step(&layout, RELOAD);
        assert!(values.passes_result());
    }

    #[test]
    fn a_result_in_memory_is_followed_to_where_the_caller_wants_it()
    {
        const BEFORE: [u32; 2] = [
            0xf900_07e8, // str x8, [sp, #0x8]
            RESULT_AT_0X10,
        ];
        const COPY: [u32; 3] = [
            0xf940_07e9, // ldr x9, [sp, #0x8]
            0x3dc0_07e0, // ldr q0, [sp, #0x10]
            0x3d80_0120, // str q0, [x9]
        ];
        let memory = Convention::Memory(24);
        assert!(passes(&BEFORE, memory, &[ARGUMENT_AT_0X10]));
        assert!(!passes(&BEFORE, memory, &[0x9100_c3e0])); // add x0, sp, #0x30
        assert!(run(&BEFORE, memory, &COPY).1.is_returned(memory));
        assert!(!run(&BEFORE, memory, &COPY[..2]).1.is_returned(memory));
        // `q0` has something else, or goes somewhere else.
        assert!(
            !run(&BEFORE, memory, &[COPY[0], COPY[1], 0x3dc0_0040, COPY[2]])
                .1
                .is_returned(memory)
        ); // ldr q0, [x2]
        assert!(!run(&BEFORE, memory, &[COPY[0], COPY[1], 0x3d80_0040]).1.is_returned(memory)); // str q0, [x2]
        // The address of the result itself was passed on.
        let (layout, values) = run(&[], memory, &[]);
        assert!(values.is_returned(memory));
        assert_eq!(layout.hands_address_to(), Some(START + 12));
        assert_eq!(run(&BEFORE, memory, &[]).0.hands_address_to(), None);
    }

    #[test]
    fn a_call_can_get_at_the_result_through_an_address()
    {
        const BEFORE: [u32; 2] = [
            RESULT_AT_0X10,
            0xf900_23e8, // str x8, [sp, #0x40]
        ];
        let memory = Convention::Memory(24);
        for (argument, is_apart) in [
            (0x9101_03e0, false), // add x0, sp, #0x40: where its address is
            (ARGUMENT_AT_0X10, false),
            (0x9101_23e0, true), // add x0, sp, #0x48
        ] {
            let (layout, mut values) = run(&BEFORE, memory, &[argument]);
            assert_eq!(values.call_without_result(&layout), is_apart, "{argument:#x}");
        }
        // A method takes the value and returns one in registers, which is followed from there on.
        let (layout, mut values) = run(&BEFORE[..1], memory, &[ARGUMENT_AT_0X10]);
        assert!(values.call_with_result(&layout, Convention::Registers));
        assert!(values.passes_result());
        values.step(&layout, ARGUMENT_AT_0X10);
        assert!(!values.passes_result());
        assert!(!values.call_with_result(&layout, Convention::Registers));
    }

    #[test]
    fn a_copy_of_memory_moves_the_result()
    {
        const ARGUMENTS: [u32; 3] = [
            0x9100_c3e0, // add x0, sp, #0x30
            0x9100_43e1, // add x1, sp, #0x10
            0x5280_0302, // mov w2, #0x18
        ];
        const ARGUMENT_AT_0X30: u32 = ARGUMENTS[0];
        let memory = Convention::Memory(24);
        let copied = |arguments: &[u32], argument| {
            let (layout, mut values) = run(&[RESULT_AT_0X10], memory, arguments);
            values.copy();
            values.step(&layout, argument);
            values.passes_result()
        };
        assert!(copied(&ARGUMENTS, ARGUMENT_AT_0X30));
        assert!(copied(&ARGUMENTS, ARGUMENT_AT_0X10));
        // Over it, from elsewhere.
        let over = [ARGUMENT_AT_0X10, 0x9100_c3e1, ARGUMENTS[2]]; // add x1, sp, #0x30
        assert!(!copied(&over, ARGUMENT_AT_0X10));
        // Of an unknown size.
        let unknown = [ARGUMENTS[0], ARGUMENTS[1], 0xaa13_03e2]; // mov x2, x19
        assert!(!copied(&unknown, ARGUMENT_AT_0X10));
    }

    #[test]
    fn a_slot_with_two_addresses_says_nothing()
    {
        // `x8` is stored, and later the address of something else in the same slot.
        let before = [0xf900_07e8, 0x9100_c3e9, 0xf900_07e9, RESULT_AT_0X10]; // str x8; add x9, sp, #0x30; str x9
        let after = [0xf940_07e9, 0x3dc0_07e0, 0x3d80_0120];
        let memory = Convention::Memory(24);
        assert!(!run(&before, memory, &after).1.is_returned(memory));
    }

    #[test]
    fn the_size_or_the_use_of_x8_tells_how_a_function_returns()
    {
        let uses = Layout::new(START, [&PROLOGUE[..], &[0xf900_07e8, BL, RET]].concat());
        let leaves = Layout::new(START, [&PROLOGUE[..], &[0x5280_0008, 0xf900_07e8, RET]].concat()); // mov w8, #0
        for (size, used, left) in [
            (Some(8), Convention::Registers, Convention::Registers),
            (Some(16), Convention::Memory(16), Convention::Registers),
            (Some(17), Convention::Memory(17), Convention::Memory(17)),
            (None, Convention::Memory(9), Convention::Registers),
        ] {
            assert_eq!((uses.convention(size), leaves.convention(size)), (used, left), "{size:?}");
        }
    }
}
