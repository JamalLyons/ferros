// A function with no DWARF and a named interior instruction.
	.text
	.p2align	2
	.globl	_ferros_callback_entry
	.no_dead_strip	_ferros_callback_entry
_ferros_callback_entry:
	.cfi_startproc
	// DW_CFA_def_cfa(sp, 0). Spell it as an escape so the linker keeps the
	// __eh_frame FDE with this function's exact bounds.
	.cfi_escape 0x0c, 0x1f, 0x00
	nop
	.globl	_ferros_callback_marker
	.alt_entry	_ferros_callback_marker
_ferros_callback_marker:
	ret
	.cfi_endproc

	// A neighboring entry without its own FDE, exactly at the previous FDE's end.
	.globl	_ferros_callback_next
	.no_dead_strip	_ferros_callback_next
_ferros_callback_next:
	ret
	// Ordinary CFI lets the linker keep only the compact unwind encoding.
	.globl	_ferros_compact_callback_entry
	.no_dead_strip	_ferros_compact_callback_entry
_ferros_compact_callback_entry:
	.cfi_startproc
	nop
	.globl	_ferros_compact_callback_marker
	.alt_entry	_ferros_compact_callback_marker
_ferros_compact_callback_marker:
	ret
	.cfi_endproc
	.subsections_via_symbols
