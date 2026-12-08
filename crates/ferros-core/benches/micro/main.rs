//! Microbenchmarks of ferros-core hot paths: DWARF loading and line lookup, stack
//! unwinding, and value formatting. Run with `just bench-micro`.
//!
//! Every bench reads the checked-in sample image `benches/data/sample.mock` (see
//! [`sample`]), so the numbers measure fixed input and no process is launched. These are
//! wall-clock timings for spotting hot-path regressions between commits on one machine;
//! `just bench` measures whole debugger sessions.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use divan::{Bencher, black_box};
use ferros_core::arch::{self, Arch};
use ferros_core::backend::mock::arm64_registers;
use ferros_core::error::DebuggerError;
use ferros_core::objfile::RunTimeEndian;
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::runtime::MemoryAccess;
use ferros_core::symbols::{BinaryImage, ImageDescriptor, SymbolCache};
use ferros_core::test_util::{StackUnwinder, TypeId, TypeTable, ValueFormatter, ValueView};
use ferros_core::types::{Address, Architecture, Registers, ThreadId};
use ferros_core::values::FormatOptions;

mod sample;

fn main()
{
    LazyLock::force(&SAMPLE);
    divan::main();
}

static SAMPLE: LazyLock<PathBuf> = LazyLock::new(sample::load);

fn descriptor() -> ImageDescriptor
{
    ImageDescriptor {
        path: SAMPLE.clone(),
        load_address: sample::LOAD_ADDRESS,
    }
}

/// A fresh cache holding the sample image, nothing indexed yet.
fn cold_image() -> (SymbolCache, Arc<BinaryImage>)
{
    let mut cache = SymbolCache::new(MockObjectFormat::shared());
    let image = cache.load_image(descriptor()).expect("load the bench sample");
    (cache, image)
}

/// The sample with its line, function and type indexes built.
static WARM: LazyLock<(SymbolCache, Arc<BinaryImage>)> = LazyLock::new(|| {
    let (cache, image) = cold_image();
    image.line_at_address(Address::new(sample::LOAD_ADDRESS)).expect("line index");
    image.types().expect("type table");
    for pc in pcs() {
        cache.symbolicate(pc);
        image.statement_at_address(pc).expect("statement");
    }
    (cache, image)
});

/// Pcs spread over the whole image, one per unit, at varying rows.
fn pcs() -> Vec<Address>
{
    (0..sample::UNITS)
        .map(|unit| {
            let function = (unit * 7) % sample::FUNCTIONS_PER_UNIT;
            let row = unit % sample::ROWS_PER_FUNCTION;
            Address::new(sample::runtime_function(unit, function) + row * 4)
        })
        .collect()
}

// ---- DWARF ----

mod dwarf
{
    use super::*;

    /// Open the sample file and load its DWARF sections (no index yet).
    #[divan::bench]
    fn load_image(bencher: Bencher<'_, '_>)
    {
        bencher.bench(|| {
            let mut cache = SymbolCache::new(MockObjectFormat::shared());
            black_box(cache.load_image(descriptor()).expect("load"))
        });
    }

    /// First line lookup on a fresh image: builds the function and line indexes.
    #[divan::bench]
    fn line_index_build(bencher: Bencher<'_, '_>)
    {
        let pc = Address::new(sample::runtime_function(0, 0));
        bencher.with_inputs(cold_image).bench_local_values(|(cache, image)| {
            let line = image.line_at_address(pc).expect("lookup");
            black_box((line, cache))
        });
    }

    /// First type lookup on a fresh image: builds the type table.
    #[divan::bench]
    fn type_table_build(bencher: Bencher<'_, '_>)
    {
        bencher.with_inputs(cold_image).bench_local_values(|(cache, image)| {
            let found = image.types().expect("types").type_named("bench::Segment");
            black_box((found, cache))
        });
    }
}

// ---- line lookup ----

mod line_lookup
{
    use super::*;

    /// `line_at_address` over warm indexes, one pc per unit.
    #[divan::bench]
    fn line_at_address(bencher: Bencher<'_, '_>)
    {
        let image = &WARM.1;
        let pcs = pcs();
        bencher.counter(pcs.len()).bench(|| {
            for &pc in &pcs {
                black_box(image.line_at_address(black_box(pc)).expect("lookup"));
            }
        });
    }

    /// `statement_at_address` (the source-step query) over warm indexes.
    #[divan::bench]
    fn statement_at_address(bencher: Bencher<'_, '_>)
    {
        let image = &WARM.1;
        let pcs = pcs();
        bencher.counter(pcs.len()).bench(|| {
            for &pc in &pcs {
                black_box(image.statement_at_address(black_box(pc)).expect("lookup"));
            }
        });
    }

    /// `file:line` to addresses (a line breakpoint) over warm indexes.
    #[divan::bench]
    fn line_addresses(bencher: Bencher<'_, '_>)
    {
        let image = &WARM.1;
        let file = format!("src/m{}.rs", sample::UNITS / 2);
        let line = u32::try_from(sample::line_of(5, 3)).expect("line");
        bencher.bench(|| black_box(image.line_addresses(black_box(&file), black_box(line)).expect("lookup")));
    }

    /// `SymbolCache::symbolicate` (function, file and line) over a warm cache.
    #[divan::bench]
    fn symbolicate(bencher: Bencher<'_, '_>)
    {
        let cache = &WARM.0;
        let pcs = pcs();
        bencher.counter(pcs.len()).bench(|| {
            for &pc in &pcs {
                black_box(cache.symbolicate(black_box(pc)));
            }
        });
    }
}

// ---- unwind ----

mod unwind
{
    use super::*;

    /// A stack of little-endian words; anything else is unreadable.
    struct Stack(HashMap<u64, u64>);

    impl MemoryAccess for Stack
    {
        fn read_u64(&self, address: Address) -> ferros_core::Result<u64>
        {
            self.0
                .get(&address.value())
                .copied()
                .ok_or_else(|| DebuggerError::InvalidArgument(format!("unreadable {address}")))
        }
    }

    const STACK_POINTER: u64 = 0x7000_0000;

    /// Registers stopped inside the recursive function, and a stack of `depth - 1`
    /// return addresses back into it; the outermost frame returns to 0, ending the walk.
    fn recursion(arch: &dyn Arch, depth: u64) -> (Registers, Stack)
    {
        let function = sample::RECURSIVE + sample::SLIDE;
        let mut words = HashMap::new();
        for frame in 0..depth {
            let return_address = if frame + 1 < depth { function + 0x20 } else { 0 };
            words.insert(STACK_POINTER + 16 * frame + 8, return_address);
        }
        let mut regs: Registers = arm64_registers();
        regs.pc = Address::new(function + 0x10);
        regs.sp = Address::new(STACK_POINTER);
        arch.set_fp(&mut regs, Address::ZERO);
        arch.set_link_register(&mut regs, Address::new(function + 0x20)).expect("lr");
        (regs, Stack(words))
    }

    /// Unwind a recursion `depth` frames deep through the hinted `eh_frame` FDE, with
    /// symbolication of every frame.
    #[divan::bench(args = [8, 64])]
    fn cfi_recursion(bencher: Bencher<'_, '_>, depth: u64)
    {
        let arch = arch::for_architecture(Architecture::Arm64).expect("arm64");
        let (regs, stack) = recursion(arch, depth);
        let unwinder = StackUnwinder::new(arch, &WARM.0, &stack);
        let max = usize::try_from(depth).expect("depth") + 1;
        let frames = unwinder.unwind(ThreadId::from(1), &regs, max).expect("unwind");
        assert_eq!(frames.len() as u64, depth, "every recursive frame is found");
        bencher
            .counter(frames.len())
            .bench(|| black_box(unwinder.unwind(ThreadId::from(1), black_box(&regs), max).expect("unwind")));
    }
}

// ---- values ----

mod values
{
    use super::*;

    /// Base of the formatted values in the fake target memory.
    const DATA: u64 = 0x5000_0000;

    fn types() -> &'static TypeTable
    {
        WARM.1.types().expect("types")
    }

    fn type_named(name: &str) -> TypeId
    {
        types().type_named(name).unwrap_or_else(|| panic!("{name} in the sample"))
    }

    /// `count` points `{ x: i, y: -i }` back to back, in target byte order.
    fn points(count: i64) -> Vec<u8>
    {
        (0..count)
            .flat_map(|i| i.to_le_bytes().into_iter().chain((-i).to_le_bytes()))
            .collect()
    }

    fn format(ty: TypeId, bytes: &[u8]) -> String
    {
        let mut read = |address: Address, len: usize| -> ferros_core::Result<Vec<u8>> {
            Err(DebuggerError::InvalidArgument(format!(
                "no memory at {address} ({len} bytes)"
            )))
        };
        let mut formatter = ValueFormatter::new(types(), RunTimeEndian::Little, FormatOptions::default(), &mut read);
        formatter.format(ValueView {
            ty,
            bytes,
            address: Some(Address::new(DATA)),
        })
    }

    /// A two-field struct of integers.
    #[divan::bench]
    fn struct_point(bencher: Bencher<'_, '_>)
    {
        let ty = type_named("bench::Point");
        let bytes = points(1);
        assert_eq!(format(ty, &bytes), "bench::Point { x: 0, y: 0 }");
        bencher.bench(|| black_box(format(ty, black_box(&bytes))));
    }

    /// Nested structs, an integer and a C-like enum.
    #[divan::bench]
    fn struct_nested(bencher: Bencher<'_, '_>)
    {
        let ty = type_named("bench::Segment");
        let mut bytes = points(2);
        bytes.extend(7_u32.to_le_bytes());
        bytes.extend([2, 0, 0, 0]);
        let text = format(ty, &bytes);
        assert!(text.contains("Blue"), "{text}");
        bencher.bench(|| black_box(format(ty, black_box(&bytes))));
    }

    /// An array of sixteen structs (all shown: the default element limit is 16).
    #[divan::bench]
    fn array_of_structs(bencher: Bencher<'_, '_>)
    {
        let ty = type_named("[bench::Point; 16]");
        let bytes = points(16);
        let text = format(ty, &bytes);
        assert!(text.contains("x: 15"), "{text}");
        bencher.bench(|| black_box(format(ty, black_box(&bytes))));
    }
}
