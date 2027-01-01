//! Where an arm64 function keeps what a call returned.
//!
//! [`Values`] is what is known of a function's registers and stack at one instruction: which
//! hold (a part of) the one value that is followed, the result of a call, and which hold an
//! address on the stack or the place the function's own caller wants its result in. Everything
//! else is [`Value::Unknown`], and so is whatever an instruction does that is not followed here.
//! So the result is never said to be where it may not be. Each place that holds a part of it is
//! known with the bytes it holds.
//!
//! [`Layout`] is what holds for a whole function: where `sp` and `x29` are after its prologue,
//! and the addresses it keeps in stack slots. A slot counts only if every store to it in the
//! function stores the same, and if no one else can have its address.
//!
//! [`decode`] says what an instruction does.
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
use super::arm64_frame::{Indexing, bits, register};
use super::arm64_vector;

mod decode;

use decode::{Access, Operation, mentions, reads_result_address, register_fields};

const FP: u8 = 29;
/// `sp` as a base register and in an addition of a constant.
const SP: u8 = 31;
/// Holds the address for a result in memory.
const RESULT_ADDRESS: u8 = 8;

/// The second register of a result, and where the bytes in it start.
const X1: u8 = 1;
const SECOND: i64 = 8;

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
    Result(Part),
}

/// Bytes of the result: how many, from which one on. The ones that come back in `x1` are
/// counted from [`SECOND`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Part
{
    from: i64,
    size: i64,
}

impl Part
{
    /// What the low `size` bytes hold.
    fn low(self, size: i64) -> Self
    {
        Self {
            size: size.min(self.size),
            ..self
        }
    }
}

/// Registers and memory at one instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Values
{
    /// `x0`-`x30` and `sp`.
    general: [Value; 32],
    /// V0-V31, if they hold a part of the result.
    vectors: [Option<Part>; 32],
    /// The bytes that hold the result, and which byte of it each is.
    result: BTreeMap<Spot, i64>,
    /// Whether the function used `x1` while it had what the call left there. Otherwise the
    /// result is in `x0` alone: code that is not optimized saves all of a result.
    uses_second: bool,
    /// What was stored on this way, by place.
    stored: BTreeMap<Spot, (i64, Value)>,
    lent: Lent,
}

/// Addresses on the stack that code can have got hold of, so that it can change what is there.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Lent
{
    /// The lowest one that was stored at each place. Also one that was overwritten since.
    at: BTreeMap<Spot, i64>,
    /// The lowest one that is where it is not followed: stored at an unknown place, in a vector
    /// register, loaded from where one of several was stored, or the base of a computed address.
    hidden: Option<i64>,
}

impl Lent
{
    fn store(&mut self, at: Spot, address: i64)
    {
        let lowest = self.at.entry(at).or_insert(address);
        *lowest = address.min(*lowest);
    }

    fn hide(&mut self, address: i64)
    {
        self.hidden = Some(self.hidden.map_or(address, |hidden| hidden.min(address)));
    }

    /// The places in the `size` bytes at `at` with an address, and the addresses.
    fn within(&self, at: Spot, size: i64) -> impl Iterator<Item = (Spot, i64)> + '_
    {
        let end = (at.0, at.1.saturating_add(size));
        let start = (at.0, at.1.saturating_sub(7));
        self.at.range(start..end.max(start)).map(|(&spot, &address)| (spot, address))
    }

    fn add(&mut self, other: Self)
    {
        for (at, address) in other.at {
            self.store(at, address);
        }
    }
}

/// A store: place, size, value.
type Store = (Spot, i64, Value);

impl Values
{
    fn unknown() -> Self
    {
        Self {
            general: [Value::Unknown; 32],
            vectors: [None; 32],
            result: BTreeMap::new(),
            uses_second: false,
            stored: BTreeMap::new(),
            lent: Lent::default(),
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
        for byte in 0..size {
            let spot = (at.0, at.1 + byte);
            match value {
                Value::Result(part) if byte < part.size => self.result.insert(spot, part.from + byte),
                _ => self.result.remove(&spot),
            };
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
        let mut bytes = (0..size).map(|byte| self.result.get(&(at.0, at.1 + byte)).copied());
        if let Some(from) = bytes.next().flatten() {
            let all = (1..).zip(bytes).all(|(byte, held)| held == Some(from + byte));
            return if all {
                Value::Result(Part { from, size })
            } else {
                Value::Unknown
            };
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
        self.uses_second |= matches!(self.get(X1), Value::Result(_)) && mentions(insn, X1);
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
                    Value::Result(part) if !wide => Value::Result(part.low(4)),
                    value => value,
                };
                self.write(to, value);
                Vec::new()
            }
            Some(Operation::LowBit { to, from }) => {
                // The compiler does this to a result without a value: it is one bit.
                let value = match self.operand(from) {
                    Value::Result(part) if part.from == 0 => Value::Result(part.low(1)),
                    _ => Value::Unknown,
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
                let is_access = bits(insn, 27, 1) == 1 && bits(insn, 25, 1) == 0;
                // What is computed from an address can be one, and so can what is stored.
                let operands = register_fields(insn).iter().filter(|&&low| low != 0 || is_access);
                for operand in operands.map(|&low| register(insn, low)) {
                    if let (true, Value::At((Area::Stack, at))) = (operand != SP, self.get(operand)) {
                        self.lent.hide(at);
                    }
                }
                if is_access {
                    self.store_anywhere(layout);
                }
                for register in writes(insn) {
                    self.set(register, Value::Unknown);
                }
                let written = arm64_vector::written(insn);
                for (register, vector) in self.vectors.iter_mut().enumerate() {
                    if written & (1 << register) != 0 {
                        *vector = None;
                    }
                }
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
                } else {
                    self.vectors[usize::from(register)].map_or(Value::Unknown, Value::Result)
                }
            })
            .collect();
        for (index, (&register, value)) in (0i64..).zip(access.registers.iter().zip(values)) {
            let spot = first.and_then(|(area, at)| Some((area, at.checked_add(index * access.size)?)));
            if !access.load {
                if spot.is_none() {
                    self.store_anywhere(layout);
                }
                if let Value::At((Area::Stack, address)) = value {
                    match spot {
                        Some(spot) if access.size == 8 => self.lent.store(spot, address),
                        _ => self.lent.hide(address),
                    }
                }
                if let Some(spot) = spot {
                    let whole = access.size == 8 || !matches!(value, Value::At(_));
                    let value = if whole { value } else { Value::Unknown };
                    self.store(spot, access.size, value);
                    stores.push((spot, access.size, value));
                }
                continue;
            }
            let value = spot.map_or(Value::Unknown, |spot| self.load(layout, spot, access.size));
            if let (false, Some(spot)) = (matches!(value, Value::At(_)) && !access.simd, spot) {
                let hidden = [&self.lent, &layout.lent]
                    .into_iter()
                    .flat_map(|lent| lent.within(spot, access.size));
                if let Some(address) = hidden.map(|(_, address)| address).min() {
                    self.lent.hide(address);
                }
            }
            if access.simd {
                self.vectors[usize::from(register)] = match value {
                    Value::Result(part) => Some(part),
                    _ => None,
                };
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
        self.vectors = [None; 32];
    }

    /// Whether a call is given a part of the result: in the first register, or its address there.
    fn has_argument(&self) -> bool
    {
        match self.get(0) {
            Value::Result(_) => true,
            Value::At(spot) => self.result.contains_key(&spot),
            _ => false,
        }
    }

    /// Whether the `size` bytes at `at` are bytes of the result that follow each other. The ones
    /// from both registers can have been put together.
    fn is_whole_at(&self, at: Spot, size: u64) -> bool
    {
        let Some(mut last) = self.result.get(&at).copied() else {
            return false;
        };
        let size = i64::try_from(size).unwrap_or(i64::MAX);
        (1..size).all(|byte| {
            let next = self.result.get(&(at.0, at.1.saturating_add(byte))).copied();
            let follows = next == Some(last + 1) || last < SECOND && next == Some(SECOND);
            last += 1;
            if next == Some(SECOND) {
                last = SECOND;
            }
            follows
        })
    }

    /// Whether `x0` and `x1` have all `size` bytes of the result. Without a size, whether they
    /// have what the call returned in them.
    fn is_whole_in_registers(&self, size: Option<u64>) -> bool
    {
        let Value::Result(first) = self.get(0) else {
            return false;
        };
        let size = size.map_or(0, |size| i64::try_from(size).unwrap_or(i64::MAX));
        match self.get(X1) {
            Value::Result(second) if second.from == first.from + first.size || (first.from, second.from) == (0, SECOND) => {
                first.size + second.size >= size
            }
            _ => !self.uses_second && first.size >= size,
        }
    }

    /// Whether who has `address` can change the result on the stack: it is that of the result, or
    /// of a larger value it is a part of, which starts before it. How large that is, is not known.
    fn is_result_from(&self, address: i64) -> bool
    {
        let last = self
            .result
            .range((Area::Stack, i64::MIN)..=(Area::Stack, i64::MAX))
            .next_back();
        last.is_some_and(|(&(_, last), _)| address <= last)
    }

    /// Whether the address of the result was hidden on this way. One that was before the call
    /// does not matter: the value was borrowed then, so it was put where that address says,
    /// which is not known, and is not followed.
    fn is_hidden_result(&self) -> bool
    {
        self.lent.hidden.is_some_and(|address| self.is_result_from(address))
    }

    /// A store at a place that is not known.
    fn store_anywhere(&mut self, layout: &Layout)
    {
        if self.is_hidden_result() {
            self.result.clear();
        }
        if self.lent.hidden.is_some() {
            self.forget_addresses(layout);
        }
    }

    /// Code that is not followed can have changed the addresses that are stored where it can get at.
    fn forget_addresses(&mut self, layout: &Layout)
    {
        for (spot, (_, value)) in &mut self.stored {
            if layout.is_exposed(*spot) && matches!(value, Value::At((Area::Stack, _))) {
                *value = Value::Unknown;
            }
        }
    }

    /// Whether a call that is given the value in the `size` bytes at `at` can change the result.
    /// What a value has the address of can have further addresses.
    fn is_lent(&self, layout: &Layout, at: Option<Spot>, size: Option<u64>) -> bool
    {
        if self.is_hidden_result() {
            return true;
        }
        let lent = [&self.lent, &layout.lent];
        let size = size.and_then(|size| i64::try_from(size).ok());
        // It is not on this stack, and what is hidden elsewhere was looked at.
        let Some(at) = at else { return false };
        let Some(size) = size else {
            let mut all = lent.into_iter().flat_map(|lent| lent.at.values());
            return all.any(|&address| self.is_result_from(address));
        };
        if self.result.range(at..(at.0, at.1.saturating_add(size))).next().is_some() {
            return true;
        }
        let (mut values, mut seen) = (vec![(at, size)], BTreeSet::new());
        while let Some((at, size)) = values.pop() {
            for (_, address) in lent.into_iter().flat_map(|lent| lent.within(at, size)) {
                if self.is_result_from(address) {
                    return true;
                }
                if seen.insert(address) {
                    values.push(((Area::Stack, address), i64::MAX));
                }
            }
        }
        false
    }

    fn spot(&self, register: u8) -> Option<Spot>
    {
        match self.get(register) {
            Value::At(spot) => Some(spot),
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
    /// Without those that are hidden.
    lent: Lent,
    /// The lowest address on the stack that the function stores or gives to a call. Who has it can
    /// change what is there and after it. What only the compiler uses is before that.
    exposed: Option<i64>,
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
    /// This many bytes, if that is known.
    Memory(Option<u64>),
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
            lent: Lent::default(),
            exposed: None,
            takes_result_address: false,
            hands_address_to: None,
        };
        // An address in a slot can depend on one in another slot.
        for _ in 0..4 {
            let lent = layout.lent.clone();
            let slots = layout.scan(None).1;
            if slots == layout.slots && lent == layout.lent {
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
                for register in 0..=RESULT_ADDRESS {
                    if let Value::At((Area::Stack, address)) = values.get(register) {
                        self.expose(address);
                    }
                }
                values.forget_addresses(self);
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
            let lent = std::mem::take(&mut values.lent);
            if let Some(address) = lent.at.values().copied().chain(lent.hidden).min() {
                self.expose(address);
            }
            self.lent.add(lent);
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
        let slots = slots
            .into_iter()
            .filter_map(|(spot, value)| Some((spot, value.filter(|_| !self.is_exposed(spot))?)))
            .collect();
        (None, slots)
    }

    fn expose(&mut self, address: i64)
    {
        self.exposed = Some(self.exposed.map_or(address, |exposed| exposed.min(address)));
    }

    /// Whether code other than the function's own can change what is at `spot`.
    fn is_exposed(&self, spot: Spot) -> bool
    {
        spot.0 == Area::Stack && self.exposed.is_some_and(|exposed| exposed <= spot.1)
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
            Some(size) if size > MAX_IN_REGISTERS || self.takes_result_address => Convention::Memory(Some(size)),
            None if self.takes_result_address => Convention::Memory(None),
            _ => Convention::Registers,
        }
    }

    /// What is known when the call at `call` has returned the value that is followed. `None`
    /// for a value in memory whose size is not known.
    pub(crate) fn after_call(&mut self, call: u64, convention: Convention) -> Option<Values>
    {
        let insn = self.instruction(call)?;
        if !matches!(branch(insn), Some(Branch::Call(_) | Branch::CallRegister(_))) {
            return None;
        }
        let mut values = self.scan(Some(call)).0?;
        values.stored.clear();
        values.lent = Lent::default();
        if convention == Convention::Memory(None) {
            return None;
        }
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
        self.uses_second = false;
        match convention {
            Convention::Registers => {
                for (register, from) in [(0, 0), (X1, SECOND)] {
                    self.set(register, Value::Result(Part { from, size: 8 }));
                }
            }
            Convention::Memory(size) => {
                let size = size.and_then(|size| i64::try_from(size).ok()).unwrap_or(0);
                if let Some((area, at)) = address {
                    self.stored
                        .retain(|&(other, start), _| other != area || start >= at + size || start + 16 <= at);
                    self.result.extend((0..size).map(|byte| ((area, at + byte), byte)));
                }
            }
        }
    }

    /// The effect of an instruction that is no branch and no call.
    pub(crate) fn step(&mut self, layout: &Layout, insn: u32)
    {
        self.execute(layout, insn);
    }

    /// A call of a method that takes the value, of `size` bytes, and returns another for it.
    /// Whether it does take all of it. The value is moved there, so nothing else has its address
    /// any more.
    pub(crate) fn call_with_result(&mut self, layout: &Layout, size: Option<u64>, convention: Convention) -> bool
    {
        let takes = self.passes_result(size);
        self.forget_addresses(layout);
        self.returned(convention);
        takes
    }

    /// Whether the first argument of a call is the value, with each of its `size` bytes.
    pub(crate) fn passes_result(&self, size: Option<u64>) -> bool
    {
        match (self.get(0), size) {
            (Value::At(spot), Some(size)) => self.is_whole_at(spot, size),
            _ => self.is_whole_in_registers(size),
        }
    }

    /// A call that is given the address of another value, of `size` bytes. Whether it is certain
    /// that it leaves the followed one alone.
    pub(crate) fn call_without_result(&mut self, layout: &Layout, size: Option<u64>) -> bool
    {
        let lends = self.has_argument() || self.is_lent(layout, self.spot(0), size);
        self.forget_addresses(layout);
        self.forget_for_call();
        !lends
    }

    /// A call that copies memory: the address to, the address from, and the size.
    pub(crate) fn copy(&mut self, layout: &Layout)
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
        if let Some(from) = from {
            let copied: Vec<_> = [&self.lent, &layout.lent]
                .into_iter()
                .flat_map(|lent| lent.within(from, size))
                .collect();
            for ((_, at), address) in copied {
                self.lent.store((to.0, to.1 + (at - from.1)), address);
            }
        }
        let copied: Vec<(i64, i64)> = from.map_or_else(Vec::new, |(area, at)| {
            (0..size)
                .filter_map(|byte| Some((byte, *self.result.get(&(area, at + byte))?)))
                .collect()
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
        self.result
            .extend(copied.into_iter().map(|(byte, held)| ((to.0, to.1 + byte), held)));
    }

    /// Whether the function returns the value, with each of its `size` bytes, if it returns now
    /// and its own result has `convention`.
    pub(crate) fn is_returned(&self, size: Option<u64>, convention: Convention) -> bool
    {
        match convention {
            Convention::Registers => self.is_whole_in_registers(size),
            Convention::Memory(size) => size.is_some_and(|size| self.is_whole_at((Area::Returned, 0), size)),
        }
    }
}

#[cfg(test)]
mod tests;
