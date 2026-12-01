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

	// The layout older ld64 builds from the function above: the `.alt_entry` label is its
	// own atom without unwind information, so `__unwind_info` starts an entry there with
	// encoding 0. Spelled as explicit compact unwind entries so every linker keeps it.
	.globl	_ferros_bare_callback_entry
	.no_dead_strip	_ferros_bare_callback_entry
_ferros_bare_callback_entry:
	nop
	.globl	_ferros_bare_callback_marker
	.alt_entry	_ferros_bare_callback_marker
_ferros_bare_callback_marker:
	ret

	.section	__LD,__compact_unwind,regular,debug
	.p2align	3
	// function, length, encoding (frameless), personality, LSDA
	.quad	_ferros_bare_callback_entry
	.long	4
	.long	0x02000000
	.quad	0
	.quad	0
	// The interior label, with no unwind information (encoding 0).
	.quad	_ferros_bare_callback_marker
	.long	4
	.long	0
	.quad	0
	.quad	0

	// A real function with no unwind information (encoding 0) preceded by `ret` + `nop`
	// alignment padding (#437): it must keep its name while `_ferros_bare_callback_marker`
	// (preceded by a reachable `nop` at the start of its entry) stays unnamed.
	.text
	.p2align	3
	.globl	_ferros_bare_padded_prev
	.no_dead_strip	_ferros_bare_padded_prev
_ferros_bare_padded_prev:
	ret
	nop
	.globl	_ferros_bare_padded_entry
	.no_dead_strip	_ferros_bare_padded_entry
_ferros_bare_padded_entry:
	ret

	.section	__LD,__compact_unwind,regular,debug
	.p2align	3
	.quad	_ferros_bare_padded_prev
	.long	8
	.long	0x02000000
	.quad	0
	.quad	0
	.quad	_ferros_bare_padded_entry
	.long	4
	.long	0
	.quad	0
	.quad	0

	// Two adjacent functions with identical frameless compact unwind encodings: ld merges
	// them into one `__unwind_info` entry, so `_ferros_merged_second` has no entry start
	// and keeps its name only because `_ferros_merged_first` ends in `ret` (#437).
	.text
	.p2align	2
	.globl	_ferros_merged_first
	.no_dead_strip	_ferros_merged_first
_ferros_merged_first:
	.cfi_startproc
	ret
	.cfi_endproc

	.globl	_ferros_merged_second
	.no_dead_strip	_ferros_merged_second
_ferros_merged_second:
	.cfi_startproc
	ret
	.cfi_endproc
	.subsections_via_symbols
