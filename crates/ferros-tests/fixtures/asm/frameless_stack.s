// Code for the `frameless_stack` fixture, assembled and linked by `build.rs` (arm64 macOS).
//
// `frameless_spill` is a leaf that allocates stack and has no frame record. Its CFI
// describes a 32-byte allocation and the x19/x20 saves. The linker turns it into
// 0x02002001 (`UNWIND_ARM64_MODE_FRAMELESS`, stack size 32, x19/x20 saved) with no
// `__eh_frame` FDE. That encoding is wrong between the `add sp` and the `ret`, where the
// caller's `sp` is the current `sp`, not `sp + 32`. Check it with
// `objdump --unwind-info` on the fixture binary. rustc gives Rust leaves like this DWARF
// CFI in a debug build, so the leaf is written in assembly.
//
// `frameless_caller` (compact unwind `UNWIND_ARM64_MODE_FRAME`) calls it and is run by
// dyld as an initializer through `__mod_init_func`, so the fixture calls the leaf
// without any `unsafe` Rust.
//
// `unwind_only_callee` saves the link register and the frame pointer in the reverse of
// the frame-record order, so the linker cannot encode it compactly and gives it
// `UNWIND_ARM64_MODE_DWARF`: only its `__eh_frame` FDE describes its caller. At the
// `nop` the frame pointer is zero and the link register points at
// the callee itself, so neither finds the caller `unwind_only_caller`. dyld runs
// `unwind_only_caller` as a second initializer.

	.text
	.globl	_frameless_spill
	.p2align	2
_frameless_spill:
	.cfi_startproc
	sub	sp, sp, #0x20
	.cfi_def_cfa_offset 32
	// Conditional branches put the pre-save stop outside both instruction analyses.
	cbz	x0, 1f
1:	mov	x9, x9
	cbz	x0, 2f
2:
	stp	x20, x19, [sp, #16]
	.cfi_offset w19, -8
	.cfi_offset w20, -16
	mov	x19, #0x5151
	str	x0, [sp, #8]
	ldr	x0, [sp, #8]
	add	x0, x0, #1
	cbz	x0, 1f
1:	nop
	cbz	x0, 2f
2:	ldp	x20, x19, [sp, #16]
	add	sp, sp, #0x20
	ret
	.cfi_endproc

	.globl	_frameless_locals
	.p2align	2
_frameless_locals:
	.cfi_startproc
	sub	sp, sp, #16
	.cfi_def_cfa_offset 16
	cbz	x0, 1f
1:	nop
	cbz	x0, 2f
2:	add	sp, sp, #16
	ret
	.cfi_endproc

	.globl	_frameless_caller
	.p2align	2
_frameless_caller:
	.cfi_startproc
	stp	x29, x30, [sp, #-16]!
	mov	x29, sp
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	mov	x0, #41
	bl	_frameless_spill
	bl	_frameless_locals
	ldp	x29, x30, [sp], #16
	ret
	.cfi_endproc

	.globl	_unwind_only_callee
	.p2align	2
_unwind_only_callee:
	.cfi_startproc
	stp	x30, x29, [sp, #-16]!
	.cfi_def_cfa_offset 16
	.cfi_offset w30, -16
	.cfi_offset w29, -8
	mov	x29, xzr
	adr	x30, _unwind_only_callee
	nop
	ldp	x30, x29, [sp], #16
	.cfi_def_cfa_offset 0
	.cfi_restore w30
	.cfi_restore w29
	ret
	.cfi_endproc

	.globl	_unwind_only_caller
	.p2align	2
_unwind_only_caller:
	.cfi_startproc
	stp	x29, x30, [sp, #-16]!
	mov	x29, sp
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	bl	_unwind_only_callee
	ldp	x29, x30, [sp], #16
	ret
	.cfi_endproc

	// Both functions use saved FP/LR in reverse order to require DWARF CFI.
	.globl	_frame_registers_callee
	.p2align	2
_frame_registers_callee:
	.cfi_startproc
	stp	x30, x29, [sp, #-32]!
	.cfi_def_cfa_offset 32
	.cfi_offset w30, -32
	.cfi_offset w29, -24
	stp	x19, x20, [sp, #16]
	.cfi_offset w19, -16
	.cfi_offset w20, -8
	mov	x19, #0x5151
	mov	x20, #0x6161
	mov	x0, #0x7171
	nop
	ldp	x19, x20, [sp, #16]
	ldp	x30, x29, [sp], #32
	.cfi_def_cfa_offset 0
	.cfi_restore w19
	.cfi_restore w20
	.cfi_restore w29
	.cfi_restore w30
	ret
	.cfi_endproc

	.globl	_frame_registers_caller
	.p2align	2
_frame_registers_caller:
	.cfi_startproc
	stp	x30, x29, [sp, #-48]!
	.cfi_def_cfa_offset 48
	.cfi_offset w30, -48
	.cfi_offset w29, -40
	stp	x19, x20, [sp, #16]
	.cfi_offset w19, -32
	.cfi_offset w20, -24
	mov	x29, sp
	mov	x19, #0x3131
	mov	x20, xzr
	mov	x0, #0x4141
	bl	_frame_registers_callee
	bl	_compact_registers_callee
	ldp	x19, x20, [sp, #16]
	ldp	x30, x29, [sp], #48
	.cfi_def_cfa_offset 0
	.cfi_restore w19
	.cfi_restore w20
	.cfi_restore w29
	.cfi_restore w30
	ret
	.cfi_endproc

	// Standard frame record with a saved x19/x20 pair. Stop in its child to
	// recover these slots from the hint for a caller frame.
	.globl	_compact_registers_callee
	.p2align	2
_compact_registers_callee:
	.cfi_startproc
	sub	sp, sp, #32
	stp	x29, x30, [sp, #16]
	add	x29, sp, #16
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	stp	x20, x19, [sp]
	.cfi_offset w19, -24
	.cfi_offset w20, -32
	mov	x19, #0x5252
	mov	x20, #0x6262
	bl	_compact_unbuilt_frame
	ldp	x20, x19, [sp]
	ldp	x29, x30, [sp, #16]
	add	sp, sp, #32
	ret
	.cfi_endproc

	// The branches around the nop defeat both instruction decoders before FP is
	// installed. The live FP still points to _compact_registers_callee's frame.
	.globl	_compact_unbuilt_frame
	.p2align	2
_compact_unbuilt_frame:
	.cfi_startproc
	cbz	x0, 3f
3:	nop
	cbz	x0, 4f
4:	sub	sp, sp, #48
	stp	x29, x30, [sp, #32]
	add	x29, sp, #32
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	stp	x20, x19, [sp, #16]
	.cfi_offset w19, -24
	.cfi_offset w20, -32
	stp	x22, x21, [sp]
	.cfi_offset w21, -40
	.cfi_offset w22, -48
	ldp	x22, x21, [sp]
	ldp	x20, x19, [sp, #16]
	ldp	x29, x30, [sp, #32]
	add	sp, sp, #48
	ret
	.cfi_endproc

	// Saved SIMD registers (#1407). A call preserves d8-d15: `compact_vector_callee` saves
	// d8 and d9 below x19 and x20, which its compact encoding says (0x04000101), and leaves
	// d10 alone. `vector_caller` gives all three, and d0 which a call may change, a value.
	.globl	_vector_caller
	.p2align	2
_vector_caller:
	.cfi_startproc
	stp	d11, d10, [sp, #-48]!
	.cfi_def_cfa_offset 48
	stp	d9, d8, [sp, #16]
	stp	x29, x30, [sp, #32]
	add	x29, sp, #32
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	.cfi_offset b8, -24
	.cfi_offset b9, -32
	.cfi_offset b10, -40
	.cfi_offset b11, -48
	fmov	d0, #1.0
	fmov	d8, #8.0
	fmov	d9, #9.0
	fmov	d10, #10.0
	bl	_compact_vector_callee
	ldp	x29, x30, [sp, #32]
	ldp	d9, d8, [sp, #16]
	ldp	d11, d10, [sp], #48
	ret
	.cfi_endproc

	.globl	_compact_vector_callee
	.p2align	2
_compact_vector_callee:
	.cfi_startproc
	sub	sp, sp, #48
	stp	d9, d8, [sp]
	stp	x20, x19, [sp, #16]
	stp	x29, x30, [sp, #32]
	add	x29, sp, #32
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	.cfi_offset w19, -24
	.cfi_offset w20, -32
	.cfi_offset b8, -40
	.cfi_offset b9, -48
	fmov	d8, #18.0
	fmov	d9, #19.0
	bl	_compact_vector_child
	ldp	x29, x30, [sp, #32]
	ldp	x20, x19, [sp, #16]
	ldp	d9, d8, [sp]
	add	sp, sp, #48
	ret
	.cfi_endproc

	.globl	_compact_vector_child
	.p2align	2
_compact_vector_child:
	.cfi_startproc
	stp	x29, x30, [sp, #-16]!
	mov	x29, sp
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	nop
	ldp	x29, x30, [sp], #16
	ret
	.cfi_endproc

	// Save slots that stop holding what was saved (#1407). `slot_caller` gives d8, d9, x19 and
	// x20 a value. Each function it calls saves them low in its frame, then reuses those slots
	// for something else. The branch before each `ret` keeps the epilogue analysis out, so the
	// caller's values can only come from following the function from its start.
	.globl	_slot_caller
	.p2align	2
_slot_caller:
	.cfi_startproc
	stp	d9, d8, [sp, #-48]!
	.cfi_def_cfa_offset 48
	stp	x20, x19, [sp, #16]
	stp	x29, x30, [sp, #32]
	add	x29, sp, #32
	.cfi_def_cfa w29, 16
	.cfi_offset w30, -8
	.cfi_offset w29, -16
	.cfi_offset w19, -24
	.cfi_offset w20, -32
	.cfi_offset b8, -40
	.cfi_offset b9, -48
	sub	sp, sp, #16
	fmov	d8, #8.0
	fmov	d9, #9.0
	mov	x19, #0x3131
	mov	x20, #0x4242
	mov	x0, #0x7777
	fmov	d0, #-7.0
	mov	x1, sp
	stp	x0, x0, [sp]
	bl	_reused_slots
	bl	_released_slots
	bl	_kept_in_registers
	bl	_kept_beside_stack
	bl	_kept_behind_jump
	bl	_restored_by_store
	add	sp, sp, #16
	ldp	x29, x30, [sp, #32]
	ldp	x20, x19, [sp, #16]
	ldp	d9, d8, [sp], #48
	ret
	.cfi_endproc

	// The copies at the top of the frame are the ones that are reloaded.
	.globl	_reused_slots
	.p2align	2
_reused_slots:
	.cfi_startproc
	sub	sp, sp, #64
	.cfi_def_cfa_offset 64
	stp	d9, d8, [sp]
	stp	x20, x19, [sp, #16]
	stp	d9, d8, [sp, #32]
	stp	x20, x19, [sp, #48]
	.cfi_offset w19, -8
	.cfi_offset w20, -16
	.cfi_offset b8, -24
	.cfi_offset b9, -32
	mov	x9, sp
	stp	d0, d0, [sp]
	stp	x0, x0, [x9, #16]
	nop
	ldp	d9, d8, [x1]
	mov	x19, #0x5151
	mov	x20, #0x6161
	nop
	cbz	x0, 5f
5:	ldp	d9, d8, [sp, #32]
	ldp	x20, x19, [sp, #48]
	add	sp, sp, #64
	ret
	.cfi_endproc

	// Reloads its registers, reuses the slots, gives its stack back and leaves by a tail call.
	.globl	_released_slots
	.p2align	2
_released_slots:
	.cfi_startproc
	sub	sp, sp, #32
	.cfi_def_cfa_offset 32
	stp	d9, d8, [sp, #16]
	.cfi_offset b8, -8
	.cfi_offset b9, -16
	ldr	d9, [sp, #16]
	ldr	d8, [sp, #24]
	stp	d0, d0, [sp, #16]
	adr	x16, 6f
	add	sp, sp, #32
	br	x16
6:	ret
	.cfi_endproc

	// Keeps d8 and x19 in other registers, which its unwind entry (0x02000000) cannot say.
	.globl	_kept_in_registers
	.p2align	2
_kept_in_registers:
	.cfi_startproc
	fmov	d16, d8
	mov	x17, x19
	fmov	d8, #-16.0
	mov	x19, #0x5151
	nop
	cbz	x0, 7f
7:	fmov	d8, d16
	mov	x19, x17
	ret
	.cfi_endproc

	// The same with a stack allocation (0x02001000).
	.globl	_kept_beside_stack
	.p2align	2
_kept_beside_stack:
	.cfi_startproc
	sub	sp, sp, #16
	.cfi_def_cfa_offset 16
	cbz	x0, 8f
8:	fmov	d16, d8
	mov	x17, x19
	fmov	d8, #-16.0
	mov	x19, #0x5151
	nop
	cbz	x0, 9f
9:	fmov	d8, d16
	mov	x19, x17
	add	sp, sp, #16
	ret
	.cfi_endproc

	// The same in code that only an indirect jump leads to, as in a `match` with a jump table.
	.globl	_kept_behind_jump
	.p2align	2
_kept_behind_jump:
	.cfi_startproc
	adr	x16, 10f
	br	x16
	ret
10:	fmov	d16, d8
	mov	x17, x19
	fmov	d8, #-16.0
	mov	x19, #0x5151
	nop
	cbz	x0, 11f
11:	fmov	d8, d16
	mov	x19, x17
	ret
	.cfi_endproc

	// Stores x19, then the caller's x19 over it through a sum of two registers, and reloads
	// that. Stopped on the first store, all of it is still to come.
	.globl	_restored_by_store
	.p2align	2
_restored_by_store:
	.cfi_startproc
	sub	sp, sp, #16
	.cfi_def_cfa_offset 16
	mov	x0, x19
	mov	x19, #0x5151
	mov	x9, sp
	mov	x2, #0
	str	x19, [sp]
	str	x0, [x9, x2]
	ldr	x19, [sp]
	add	sp, sp, #16
	ret
	.cfi_endproc

	.section	__DATA,__mod_init_func,mod_init_funcs
	.p2align	3
	.quad	_frameless_caller
	.quad	_unwind_only_caller
	.quad	_frame_registers_caller
	.quad	_vector_caller
	.quad	_slot_caller

	.subsections_via_symbols
