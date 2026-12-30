//! DWARF call frame information (`.eh_frame` and `.debug_frame`) evaluation.

use gimli::{
    BaseAddresses, CfaRule, DebugFrame, DwEhPe, EhFrame, EhFrameHdr, EhFrameOffset, EndianSlice, Reader as _, Register,
    RegisterRule, RunTimeEndian, UnwindContext, UnwindSection, constants,
};

use super::{Cursor, LINK_REGISTER, MemoryAccess, StackUnwinder, UnwindStep, general_bit, return_register};
use crate::arch::UndefinedReturnAddress;
use crate::symbols::BinaryImage;
use crate::types::{Address, FrameStatus, PreservedVectors, vector_register};

impl<'a, M: MemoryAccess> StackUnwinder<'a, M>
{
    fn eh_frame(image: &BinaryImage, pointer_size: u8) -> Option<(EhFrame<EndianSlice<'_, RunTimeEndian>>, BaseAddresses)>
    {
        let (vmaddr, bytes) = image.eh_frame_section()?;
        let (text_base, _) = image.runtime_range();
        let mut bases = BaseAddresses::default()
            .set_text(text_base)
            .set_eh_frame(image.relocated_address(vmaddr));
        if let Some((hdr_vmaddr, _)) = image.eh_frame_hdr_section() {
            bases = bases.set_eh_frame_hdr(image.relocated_address(hdr_vmaddr));
        }
        let mut section = EhFrame::new(bytes, image.endian());
        section.set_address_size(pointer_size);
        Some((section, bases))
    }

    /// [`UnwindHint::Cfi`](crate::objfile::UnwindHint::Cfi): evaluate the FDE at `fde_offset`
    /// in `eh_frame` directly, with no search.
    pub(super) fn eh_frame_fde_step(
        &self,
        image: &BinaryImage,
        cursor: &Cursor,
        lookup: Address,
        fde_offset: usize,
        cfa: &mut Option<Address>,
    ) -> Option<UnwindStep>
    {
        let (section, bases) = Self::eh_frame(image, self.arch.architecture().pointer_size_bytes())?;
        let fde = section
            .partial_fde_from_offset(&bases, EhFrameOffset(fde_offset))
            .ok()?
            .parse(EhFrame::cie_from_offset)
            .ok()?;
        let mut ctx = UnwindContext::<usize>::new();
        let row = fde.unwind_info_for_address(&section, &bases, &mut ctx, lookup.value()).ok()?;
        self.apply_row(cursor, row, cfa)
    }

    /// Without a hint: `.eh_frame_hdr`, then a linear scan of `eh_frame`, then
    /// `.debug_frame`.
    ///
    /// `eh_frame` FDE ranges are runtime addresses (pc-relative, resolved through the
    /// section's runtime base); `.debug_frame` may live in an unslid companion file, so its
    /// ranges are file addresses. Each section is searched with its own address form only: trying the
    /// other one could match an unrelated function's FDE.
    pub(super) fn scan_cfi_step(
        &self,
        image: &BinaryImage,
        cursor: &Cursor,
        lookup: Address,
        cfa: &mut Option<Address>,
    ) -> Option<UnwindStep>
    {
        let pointer_size = self.arch.architecture().pointer_size_bytes();
        if let Some((section, bases)) = Self::eh_frame(image, pointer_size) {
            if let Some(step) = self.unwind_with_eh_frame_hdr(&section, &bases, image, cursor, lookup, cfa) {
                return Some(step);
            }
            if let Some(step) = self.unwind_with_section(&section, &bases, cursor, lookup.value(), cfa) {
                return Some(step);
            }
        }
        if let Some((_, bytes)) = image.debug_frame_section()
            && let Some(file) = image.file_address(lookup)
        {
            let bases = BaseAddresses::default();
            let mut section = DebugFrame::new(bytes, image.endian());
            section.set_address_size(pointer_size);
            if let Some(step) = self.unwind_with_section(&section, &bases, cursor, file, cfa) {
                return Some(step);
            }
        }
        None
    }

    /// Evaluate the row of the first FDE in `section` whose range contains `address`
    /// (in the section's own address form, see [`scan_cfi_step`](Self::scan_cfi_step)).
    fn unwind_with_section<R, S>(
        &self,
        section: &S,
        bases: &BaseAddresses,
        cursor: &Cursor,
        address: u64,
        cfa: &mut Option<Address>,
    ) -> Option<UnwindStep>
    where
        R: gimli::Reader<Offset = usize>,
        S: UnwindSection<R>,
    {
        let mut ctx = UnwindContext::<usize>::new();
        let mut entries = section.entries(bases);
        while let Ok(Some(entry)) = entries.next() {
            let gimli::CieOrFde::Fde(partial) = entry else {
                continue;
            };
            let Ok(fde) = partial.parse(S::cie_from_offset) else {
                continue;
            };
            if !fde.contains(address) {
                continue;
            }
            let row = fde.unwind_info_for_address(section, bases, &mut ctx, address).ok()?;
            return self.apply_row(cursor, row, cfa);
        }
        None
    }

    /// Find the FDE for `lookup` through the `.eh_frame_hdr` binary-search table.
    fn unwind_with_eh_frame_hdr(
        &self,
        section: &EhFrame<EndianSlice<'_, RunTimeEndian>>,
        bases: &BaseAddresses,
        image: &BinaryImage,
        cursor: &Cursor,
        lookup: Address,
        cfa: &mut Option<Address>,
    ) -> Option<UnwindStep>
    {
        let (_, hdr_bytes) = image.eh_frame_hdr_section()?;
        let pointer_size = self.arch.architecture().pointer_size_bytes();
        // Guard against `gimli::EhHdrTable::lookup` overflowing `(fde_count / 2) * row_size`
        // when a corrupt header claims more entries than the section can hold.
        if !eh_frame_hdr_table_fits(hdr_bytes, image.endian(), pointer_size) {
            return None;
        }
        let header = EhFrameHdr::new(hdr_bytes, image.endian()).parse(bases, pointer_size).ok()?;
        let table = header.table()?;
        let fde_ptr = table.lookup(lookup.value(), bases).ok()?;
        let fde_addr = fde_ptr.direct().ok()?;
        let eh_frame_ptr = header.eh_frame_ptr().direct().ok()?;
        let offset = usize::try_from(fde_addr.checked_sub(eh_frame_ptr)?).ok()?;
        let fde = section
            .partial_fde_from_offset(bases, EhFrameOffset(offset))
            .ok()?
            .parse(EhFrame::cie_from_offset)
            .ok()?;
        let mut ctx = UnwindContext::<usize>::new();
        let row = fde.unwind_info_for_address(section, bases, &mut ctx, lookup.value()).ok()?;
        self.apply_row(cursor, row, cfa)
    }

    /// Build the caller's registers from a CFI row.
    ///
    /// The caller keeps only the callee-saved registers (`SameValue` by default) plus
    /// whatever the row restores; caller-saved registers become unknown, and so does any
    /// register whose rule is `Undefined`.
    fn apply_row(
        &self,
        cursor: &Cursor,
        row: &gimli::UnwindTableRow<usize>,
        frame_cfa: &mut Option<Address>,
    ) -> Option<UnwindStep>
    {
        let regs = &cursor.regs;
        let cfa = match row.cfa() {
            CfaRule::RegisterAndOffset { register, offset } => {
                let base = self.register_value(cursor, *register)?;
                base.checked_add_signed(*offset)?
            }
            CfaRule::Expression(_) => return None,
        };

        let return_register = return_register(self.arch.architecture());
        let return_address = self.recover(cursor, &row.register(return_register), cfa, return_register);

        // Keep the CFA even if the row cannot unwind to a caller. If another row
        // succeeds during the search, its CFA takes precedence.
        if frame_cfa.is_none() || matches!(return_address, Some(Some(_))) {
            *frame_cfa = Some(Address::new(cfa));
        }
        let return_address = return_address??;

        let mut next = regs.clone();
        let mut known = cursor.known & self.arch.callee_saved_register_mask();
        let mut vectors = cursor.vectors;
        for (register, rule) in row.registers() {
            if *register == return_register {
                continue;
            }
            if let Some(vector) = vector_register(register.0).filter(|&vector| PreservedVectors::contains(vector)) {
                vectors.set(vector, self.recover_vector(cursor, rule, cfa, vector));
                continue;
            }
            let Some(bit) = general_bit(*register) else {
                continue;
            };
            match self.recover(cursor, rule, cfa, *register) {
                Some(Some(value)) => {
                    self.set_register_value(&mut next, *register, value);
                    known |= bit;
                }
                _ => known &= !bit,
            }
        }
        next.sp = Address::new(cfa);
        next.pc = self.arch.strip_pointer_auth(Address::new(return_address));
        Some(UnwindStep {
            next,
            known,
            vectors,
            status: FrameStatus::Complete,
            certain: true,
        })
    }

    /// The low 64 bits of V`vector` in the caller, which are what a function saves and a rule
    /// describes. `None` when they are not known.
    fn recover_vector(&self, cursor: &Cursor, rule: &RegisterRule<usize>, cfa: u64, vector: u8) -> Option<u64>
    {
        match rule {
            RegisterRule::SameValue => cursor.vectors.get(vector),
            RegisterRule::Offset(offset) => {
                let address = cfa.checked_add_signed(*offset)?;
                self.memory.read_u64(Address::new(address)).ok()
            }
            RegisterRule::Register(other) => cursor.vectors.get(vector_register(other.0)?),
            _ => None,
        }
    }

    /// Recover a register's value in the caller. `None` when the rule cannot be evaluated
    /// (memory unreadable, unsupported expression); `Some(None)` when the caller's value
    /// is unknown.
    ///
    /// For the return-address column, `SameValue` means "still in `x30`", and so does
    /// `Undefined` when the target's
    /// [`undefined_return_address`](crate::arch::Arch::undefined_return_address) is
    /// [`LinkRegister`](UndefinedReturnAddress::LinkRegister) (toolchains whose CIEs leave
    /// that column undefined in the initial row): before the prologue saves it the return
    /// address is the link register, if this frame's `x30` is known (the innermost frame).
    /// Under [`EndOfStack`](UndefinedReturnAddress::EndOfStack) an undefined return
    /// address ends the walk. For any other register `Undefined` means unknown.
    fn recover(&self, cursor: &Cursor, rule: &RegisterRule<usize>, cfa: u64, register: Register) -> Option<Option<u64>>
    {
        let is_return = register == return_register(self.arch.architecture());
        match rule {
            RegisterRule::Undefined
                if is_return && self.arch.undefined_return_address() == UndefinedReturnAddress::EndOfStack =>
            {
                None
            }
            RegisterRule::Undefined | RegisterRule::SameValue if is_return => {
                if cursor.known & LINK_REGISTER == 0 {
                    return None;
                }
                Some(self.arch.link_register(&cursor.regs).map(Address::value))
            }
            RegisterRule::Undefined => Some(None),
            RegisterRule::SameValue => Some(self.register_value(cursor, register)),
            RegisterRule::Offset(offset) => {
                let address = cfa.checked_add_signed(*offset)?;
                self.memory.read_u64(Address::new(address)).ok().map(Some)
            }
            RegisterRule::ValOffset(offset) => Some(cfa.checked_add_signed(*offset)),
            RegisterRule::Register(other) => Some(self.register_value(cursor, *other)),
            _ => None,
        }
    }
}

// ---- Tests ----
/// Return whether `.eh_frame_hdr`'s declared `fde_count` and fixed-width table encoding
/// fit inside the remaining bytes of `hdr_bytes`. This prevents `gimli::EhHdrTable::lookup`
/// from overflowing `(fde_count / 2) * row_size` on a corrupt header.
fn eh_frame_hdr_table_fits(hdr_bytes: &[u8], endian: RunTimeEndian, pointer_size: u8) -> bool
{
    let mut reader = EndianSlice::new(hdr_bytes, endian);
    let Ok(1) = reader.read_u8() else { return false };
    let Ok(eh_frame_ptr_enc) = reader.read_u8().map(DwEhPe) else {
        return false;
    };
    let Ok(fde_count_enc) = reader.read_u8().map(DwEhPe) else {
        return false;
    };
    let Ok(table_enc) = reader.read_u8().map(DwEhPe) else {
        return false;
    };
    if eh_frame_ptr_enc == constants::DW_EH_PE_omit
        || fde_count_enc == constants::DW_EH_PE_omit
        || table_enc == constants::DW_EH_PE_omit
    {
        return false;
    }
    if skip_eh_pointer_value(&mut reader, eh_frame_ptr_enc, pointer_size).is_err() {
        return false;
    }
    let Ok(fde_count) = read_eh_encoded_u64(&mut reader, fde_count_enc, pointer_size) else {
        return false;
    };
    let row_size: u64 = match table_enc.format() {
        constants::DW_EH_PE_sdata2 | constants::DW_EH_PE_udata2 => 4,
        constants::DW_EH_PE_sdata4 | constants::DW_EH_PE_udata4 => 8,
        constants::DW_EH_PE_sdata8 | constants::DW_EH_PE_udata8 => 16,
        _ => return false,
    };
    fde_count
        .checked_mul(row_size)
        .is_some_and(|table_bytes| table_bytes <= reader.len() as u64)
}

fn skip_eh_pointer_value(reader: &mut EndianSlice<'_, RunTimeEndian>, enc: DwEhPe, pointer_size: u8) -> gimli::Result<()>
{
    let _ = read_eh_encoded_u64(reader, enc, pointer_size)?;
    Ok(())
}

fn read_eh_encoded_u64(reader: &mut EndianSlice<'_, RunTimeEndian>, enc: DwEhPe, pointer_size: u8) -> gimli::Result<u64>
{
    match enc.format() {
        constants::DW_EH_PE_absptr => reader.read_address(pointer_size),
        constants::DW_EH_PE_uleb128 => reader.read_uleb128(),
        constants::DW_EH_PE_udata2 => reader.read_u16().map(u64::from),
        constants::DW_EH_PE_udata4 => reader.read_u32().map(u64::from),
        constants::DW_EH_PE_udata8 => reader.read_u64(),
        constants::DW_EH_PE_sleb128 => reader.read_sleb128().map(i64::cast_unsigned),
        constants::DW_EH_PE_sdata2 => reader.read_i16().map(|v| i64::from(v).cast_unsigned()),
        constants::DW_EH_PE_sdata4 => reader.read_i32().map(|v| i64::from(v).cast_unsigned()),
        constants::DW_EH_PE_sdata8 => reader.read_i64().map(i64::cast_unsigned),
        _ => Err(gimli::Error::UnknownPointerEncoding(enc)),
    }
}

#[cfg(test)]
mod tests
{
    use super::super::ALL_GENERAL;
    use super::super::test_support::{ARCH, FakeMemory, RUNTIME, innermost, regs};
    use super::super::walk::tests::alternate_signal_stack;
    use super::*;
    use crate::arch::{Arch, Arm64};
    use crate::runtime::mock::MockRuntime;
    use crate::symbols::SymbolCache;
    use crate::types::{ThreadId, VectorRegisterValue};

    #[test]
    fn unknown_registers_cannot_feed_a_rule()
    {
        let memory = FakeMemory::default();
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory).with_runtime(&*RUNTIME);
        let cursor = Cursor {
            known: ARCH.callee_saved_register_mask(),
            is_caller: true,
            ..innermost(regs(0x4000_0000, 0xf00, 0x1000, 0x4000_0abc))
        };
        let lr = Register(30);
        assert_eq!(unwinder.recover(&cursor, &RegisterRule::SameValue, 0, lr), None);
        assert_eq!(unwinder.recover(&cursor, &RegisterRule::Undefined, 0, lr), None);
        assert_eq!(
            unwinder.recover(&cursor, &RegisterRule::Undefined, 0, Register(20)),
            Some(None)
        );
        assert_eq!(
            unwinder.recover(&cursor, &RegisterRule::SameValue, 0, Register(2)),
            Some(None)
        );
        assert_eq!(
            unwinder.recover(&cursor, &RegisterRule::SameValue, 0, Register(29)),
            Some(Some(0x1000))
        );
    }

    /// #1407: a rule for V8-V15 describes the low half, whichever way it recovers it. What a
    /// rule cannot tell is not known.
    #[test]
    fn rules_recover_the_low_half_of_a_vector_register()
    {
        let mut memory = FakeMemory::default();
        memory.words.insert(0x1000 - 24, 0x4009_0000_0000_0000);
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory);
        let mut cursor = innermost(regs(0x4000_0000, 0xf00, 0x1000, 0));
        cursor.vectors.set(8, Some(0x88));
        cursor.vectors.set(9, Some(0x99));
        let recover = |rule| unwinder.recover_vector(&cursor, &rule, 0x1000, 8);
        assert_eq!(recover(RegisterRule::SameValue), Some(0x88));
        assert_eq!(recover(RegisterRule::Offset(-24)), Some(0x4009_0000_0000_0000));
        assert_eq!(recover(RegisterRule::Offset(-32)), None, "unreadable");
        assert_eq!(recover(RegisterRule::Register(Register(64 + 9))), Some(0x99));
        assert_eq!(recover(RegisterRule::Register(Register(64 + 10))), None, "not known");
        assert_eq!(recover(RegisterRule::Register(Register(64 + 1))), None, "caller-saved");
        assert_eq!(recover(RegisterRule::Undefined), None);
        assert_eq!(recover(RegisterRule::ValOffset(8)), None);
    }

    /// #222: the meaning of an undefined return-address column is the target's: the
    /// link register by default, the end of the stack where the target says so.
    #[test]
    fn an_undefined_return_address_follows_the_configured_rule()
    {
        let memory = FakeMemory::default();
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let cursor = innermost(regs(0x4000_0000, 0xf00, 0x1000, 0x4000_0abc));
        let lr = Register(30);
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory);
        assert_eq!(
            unwinder.recover(&cursor, &RegisterRule::Undefined, 0, lr),
            Some(Some(0x4000_0abc))
        );
        let end_of_stack = Arm64::new().with_undefined_return_address(UndefinedReturnAddress::EndOfStack);
        let unwinder = StackUnwinder::new(&end_of_stack, &symbols, &memory);
        assert_eq!(unwinder.recover(&cursor, &RegisterRule::Undefined, 0, lr), None);
        assert_eq!(
            unwinder.recover(&cursor, &RegisterRule::SameValue, 0, lr),
            Some(Some(0x4000_0abc)),
            "SameValue still means the link register"
        );
    }

    /// Link-time and load address of [`cfi_image`]'s one segment, and the one function
    /// its `eh_frame` describes: CFA `x29 + 16`, `x29` at CFA - 16, `x30` at CFA - 8.
    const CFI_BASE: u64 = 0x1_0000_0000;
    const CFI_FUNCTION: u64 = CFI_BASE + 0x1000;

    /// A neutral mock image with `eh_frame` and no unwind hints (so CFI is used), plus
    /// placeholder DWARF.
    fn cfi_image() -> Vec<u8>
    {
        fn u32s(bytes: &mut Vec<u8>, values: &[u32])
        {
            for value in values {
                bytes.extend_from_slice(&value.to_le_bytes());
            }
        }
        const EH_FRAME: u64 = CFI_BASE + 0x400;

        let mut eh_frame = Vec::new();
        // CIE `zR`, pcrel|sdata4 pointers, code alignment 4, data alignment -8, RA x30,
        // initial rule CFA = sp.
        u32s(&mut eh_frame, &[20, 0]);
        eh_frame.extend_from_slice(&[1, b'z', b'R', 0, 4, 0x78, 30, 1, 0x1b, 0x0c, 31, 0, 0, 0, 0, 0]);
        // FDE at offset 24 for [CFI_FUNCTION, +0x100).
        let pc_begin_field = EH_FRAME + 24 + 8;
        let pc_begin = i32::try_from(CFI_FUNCTION.cast_signed() - pc_begin_field.cast_signed()).unwrap();
        u32s(&mut eh_frame, &[24, 28, pc_begin.cast_unsigned(), 0x100]);
        // def_cfa x29, 16; offsets x30 at cfa - 8, x29 at cfa - 16, x0 at cfa - 24.
        eh_frame.extend_from_slice(&[0, 0x0c, 29, 16, 0x9e, 1, 0x9d, 2, 0x80, 3, 0, 0]);
        u32s(&mut eh_frame, &[0]);

        crate::objfile::mock::MockObjectFile::new(CFI_BASE, 0x1_0000)
            .with_eh_frame(EH_FRAME, &eh_frame)
            .with_dwarf(crate::objfile::DwarfSection::DebugInfo, &[0xaa; 8])
            .with_dwarf(crate::objfile::DwarfSection::DebugAbbrev, &[0xaa; 8])
            .with_dwarf(crate::objfile::DwarfSection::DebugLine, &[0xaa; 8])
            .to_bytes()
    }

    /// The mock format keeps what a hint says about saved registers, for tests that use it.
    #[test]
    fn mock_hints_keep_their_saved_registers()
    {
        use crate::objfile::{SavedRegisterSlots, UnwindHint};

        let slots = |mask, vector_mask| SavedRegisterSlots {
            mask,
            vector_mask,
            first_offset: -8,
        };
        let leaf = |saved| UnwindHint::Leaf { stack_size: 32, saved };
        let hints = [
            leaf(slots(0b11 << 19, 0)),
            leaf(slots(0b11 << 19, 0b11 << 8)),
            UnwindHint::FrameRecord {
                saved: slots(0b11 << 21, 0),
            },
            UnwindHint::FrameRecord {
                saved: slots(0, 0b11 << 14),
            },
        ];
        let starts = (CFI_FUNCTION..).step_by(0x100);
        let file = crate::objfile::mock::MockObjectFile::new(CFI_BASE, 0x1_0000)
            .with_dwarf(crate::objfile::DwarfSection::DebugInfo, &[0xaa; 8])
            .with_dwarf(crate::objfile::DwarfSection::DebugAbbrev, &[0xaa; 8])
            .with_dwarf(crate::objfile::DwarfSection::DebugLine, &[0xaa; 8]);
        let file = starts
            .clone()
            .zip(hints)
            .fold(file, |file, (start, hint)| file.with_hint(start, hint));
        let path = std::env::temp_dir().join(format!("ferros-unwind-mock-hints-{}.mock", std::process::id()));
        std::fs::write(&path, file.to_bytes()).expect("write synthetic image");
        let mut symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let loaded = symbols.load_image(crate::symbols::ImageDescriptor {
            path: path.clone(),
            load_address: CFI_BASE,
        });
        let _ = std::fs::remove_file(&path);
        loaded.expect("load synthetic image");
        for (start, hint) in starts.zip(hints) {
            let image = symbols.image_for_address(Address::new(start)).expect("image");
            let found = image.unwind_hints().and_then(|table| table.lookup(Address::new(start)));
            assert_eq!(found.map(|entry| entry.hint), Some(hint));
        }
    }

    #[test]
    fn cfi_recovered_caller_saved_registers_stay_internal()
    {
        let path = std::env::temp_dir().join(format!("ferros-unwind-cfi-registers-{}.mock", std::process::id()));
        std::fs::write(&path, cfi_image()).expect("write synthetic image");
        let mut symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let loaded = symbols.load_image(crate::symbols::ImageDescriptor {
            path: path.clone(),
            load_address: CFI_BASE,
        });
        let _ = std::fs::remove_file(&path);
        loaded.expect("load synthetic image");

        let mut memory = FakeMemory::default();
        memory.words.extend([(0x20f8, 0x1234), (0x2100, 0), (0x2108, 0x4000_0100)]);
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory);
        let mut stopped = regs(CFI_FUNCTION + 4, 0x2000, 0x2100, 0);
        stopped.vector = vec![VectorRegisterValue::from_u128(0x99 << 64 | 0x88); 32];
        let cursor = innermost(stopped);
        let step = unwinder.step(&cursor, cursor.regs.pc, &mut None).expect("CFI step");
        assert_eq!(step.next.general[0], 0x1234);
        assert_eq!(step.known & 1, 1, "CFI restored x0 for subsequent unwind rules");

        let trace = unwinder.unwind_stack(ThreadId::from(1), &cursor.regs, 2).expect("trace");
        let recovered = trace.frame_registers(1).expect("caller registers");
        assert_eq!(recovered.dwarf_register(0), None, "x0 is caller-saved");
        // The row says nothing of v8, so the function has not changed what a call preserves.
        let low = 0x88_u64.to_le_bytes();
        assert_eq!(recovered.dwarf_vector_register(64 + 8), Some(&low[..]));
        assert_eq!(recovered.dwarf_vector_register(64 + 7), None, "v7 is caller-saved");
        let stopped = trace.frame_registers(0).expect("stopped registers");
        assert_eq!(stopped.dwarf_vector_register(64 + 7).map(<[u8]>::len), Some(16));
    }

    #[test]
    fn after_an_alternate_stack_signal_frame_a_cfi_step_must_grow_sp()
    {
        // Issue #134: the interrupted frame (sp 0x2000) is in a function with CFI whose row
        // restores sp 0x1f10 (x29 0x1f00 + 16), below the interrupted sp. The frame record
        // and return address it reads are valid, so only `accept`'s sp check ends the trace.
        let path = std::env::temp_dir().join(format!("ferros-unwind-cfi-sp-{}.mock", std::process::id()));
        std::fs::write(&path, cfi_image()).expect("write synthetic image");
        let mut symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let loaded = symbols.load_image(crate::symbols::ImageDescriptor {
            path: path.clone(),
            load_address: CFI_BASE,
        });
        let _ = std::fs::remove_file(&path);
        loaded.expect("load synthetic image");

        let mut memory = alternate_signal_stack();
        let context = 0x9110;
        let interrupted_pc = CFI_FUNCTION + 0x10;
        memory.words.insert(context + MockRuntime::PC, interrupted_pc);
        memory.words.insert(context + MockRuntime::FP, 0x1f00);
        memory.words.insert(0x1f00, 0);
        memory.words.insert(0x1f08, 0x4000_0300);
        let frames = StackUnwinder::new(&ARCH, &symbols, &memory)
            .with_runtime(&*RUNTIME)
            .unwind(ThreadId::from(1), &regs(0x4000_0000, 0x8f00, 0x9000, 0), 64)
            .expect("unwind");
        let pcs: Vec<u64> = frames.iter().map(|frame| frame.pc.value()).collect();
        assert_eq!(pcs, [0x4000_0000, 0x5000_0044, interrupted_pc]);
        assert_eq!(frames[2].sp, Address::new(0x2000));

        // The rejected step is the CFI row, not the frame-pointer fallback.
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory).with_runtime(&*RUNTIME);
        let interrupted = Cursor {
            regs: regs(interrupted_pc, 0x2000, 0x1f00, 0x4000_0aa0),
            known: ALL_GENERAL,
            vectors: PreservedVectors::default(),
            is_caller: false,
        };
        let image = symbols.image_for_address(Address::new(interrupted_pc)).expect("image");
        let mut cfa = None;
        let row = unwinder
            .scan_cfi_step(&image, &interrupted, Address::new(interrupted_pc), &mut cfa)
            .expect("a CFI step");
        assert_eq!(cfa, Some(Address::new(0x1f10)));
        assert_eq!(row.next.sp, Address::new(0x1f10));
        assert_eq!(row.status, FrameStatus::Complete);
        assert!(unwinder.accept(&interrupted, row).is_none());
    }
}
