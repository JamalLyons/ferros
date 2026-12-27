//! The program generator. `build.rs` includes this file too, so it uses only `std`.
//!
//! [`generate`] turns a seed into one Rust source file. Each of its functions computes
//! locals in three stages and ends every stage in a call to `emit`, which prints the values.
//! The same seed always gives the same bytes: the generator has its own random numbers and
//! reads nothing else.
//!
//! About a third of the locals are *hidden*: the program computes them and never prints
//! them, so the optimizer may drop them or keep them only in a register. Built with
//! `--cfg truth`, the same source prints them as well. That build, unoptimized, says what
//! every variable holds.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The optimization levels every program is built at.
pub static LEVELS: [&str; 5] = ["0", "1", "2", "3", "s"];

/// The program the integration tests check; `just generated-check` checks more seeds.
pub const SUITE_SEED: u64 = 1;

/// Functions in every recorded program.
pub const FUNCTIONS: u32 = 25;

/// Locals a function computes before each call to `emit`, at most.
const STAGES: u32 = 3;

static INTEGERS: [&str; 7] = ["u8", "i16", "u32", "i32", "u64", "i64", "usize"];
static OTHERS: [&str; 9] = [
    "bool",
    "f64",
    "char",
    "Pt",
    "(u8, i32)",
    "Option<i32>",
    "Sh",
    "String",
    "Vec<i32>",
];

const PRELUDE: &str = r#"use std::hint::black_box as bb;
#[derive(Debug, Clone, Copy, PartialEq)] pub struct Pt { x: i32, y: u64 }
#[derive(Debug, Clone, PartialEq)] pub enum Sh { Unit, Num(u32), Rec { a: i16, b: bool } }
#[inline(never)] pub fn emit(tag: u32, text: &str) { println!("@{tag} {text}"); bb(tag); }
"#;

/// A generated program.
#[derive(Debug, PartialEq, Eq)]
pub struct Program
{
    pub source: String,
    /// The line that formats the text of each `emit` call, and that call's tag. Every
    /// variable of the stage has its final value there.
    pub stages: Vec<Stage>,
}

/// One stage of one function.
#[derive(Debug, PartialEq, Eq)]
pub struct Stage
{
    pub tag: u32,
    pub line: u32,
    /// The variables the program computes here or before and does not print.
    pub hidden: Vec<String>,
}

/// `SplitMix64`: small, and the same on every machine and release.
struct Random(u64);

impl Random
{
    fn next(&mut self) -> u64
    {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        mixed ^ (mixed >> 31)
    }

    /// A number from `low` to `high`, both included.
    fn range(&mut self, low: i64, high: i64) -> i64
    {
        let span = high.abs_diff(low) + 1;
        low.wrapping_add_unsigned(self.next() % span)
    }

    /// True `percent` times in a hundred.
    fn chance(&mut self, percent: i64) -> bool
    {
        self.range(1, 100) <= percent
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T
    {
        let last = i64::try_from(items.len()).expect("a short list") - 1;
        &items[usize::try_from(self.range(0, last)).expect("an index")]
    }
}

struct Variable
{
    name: String,
    kind: &'static str,
    hidden: bool,
}

impl Variable
{
    fn new(name: &str, kind: &'static str, hidden: bool) -> Self
    {
        Self {
            name: name.to_owned(),
            kind,
            hidden,
        }
    }

    fn is_integer(&self) -> bool
    {
        INTEGERS.contains(&self.kind)
    }
}

/// The source of the program for `seed`, with `functions` functions.
///
/// # Panics
///
/// Panics for a program too large to number its lines and tags with 32 bits.
#[must_use]
pub fn generate(seed: u64, functions: u32) -> Program
{
    let mut random = Random(seed);
    let mut source = PRELUDE.to_owned();
    let mut stages = Vec::new();
    for index in 0..functions {
        function(&mut random, index, &mut source, &mut stages);
    }
    source.push_str("fn main() {\n    let mut acc = 0u64;\n");
    for index in 0..functions {
        let arguments = arguments(&mut random, "bb");
        let _ = writeln!(source, "    acc ^= f{index}({arguments});");
    }
    source.push_str("    println!(\"{acc}\");\n}\n");
    Program { source, stages }
}

/// Arguments for a call of a generated function, each passed through `wrap`.
fn arguments(random: &mut Random, wrap: &str) -> String
{
    format!(
        "{wrap}({}), {wrap}({}), {wrap}(Pt {{ x: {}, y: {} }}), {wrap}({}.25)",
        random.range(0, 500),
        random.range(-500, 500),
        random.range(-90, 90),
        random.range(0, 900),
        random.range(-40, 40),
    )
}

fn function(random: &mut Random, index: u32, source: &mut String, stages: &mut Vec<Stage>)
{
    let inline = *random.pick(&["#[inline(never)]", "#[inline]", "#[inline(always)]"]);
    let _ = writeln!(
        source,
        "{inline} pub fn f{index}(p0: u32, p1: i64, p2: Pt, p3: f64) -> u64 {{"
    );
    let mut variables = vec![
        Variable::new("p0", "u32", false),
        Variable::new("p1", "i64", random.chance(30)),
        Variable::new("p2", "Pt", random.chance(30)),
        Variable::new("p3", "f64", random.chance(30)),
    ];
    let mut mutable: Vec<(String, &'static str)> = Vec::new();
    for stage in 0..STAGES {
        // Every third function calls the one before it, so an inlined call can sit in
        // another inlined call.
        if stage == 1 && index % 3 == 2 {
            let arguments = arguments(random, "");
            let _ = writeln!(source, "    let c0: u64 = f{}({arguments});", index - 1);
            variables.push(Variable::new("c0", "u64", false));
        }
        for position in 0..random.range(2, 3) {
            let name = format!("v{stage}{position}");
            let kind = if random.chance(45) {
                *random.pick(&INTEGERS)
            } else {
                *random.pick(&OTHERS)
            };
            let changes = INTEGERS.contains(&kind) && random.chance(50);
            let value = expression(random, &variables, kind);
            let keyword = if changes { "let mut" } else { "let" };
            let _ = writeln!(source, "    {keyword} {name}: {kind} = {value};");
            if changes {
                mutable.push((name.clone(), kind));
            }
            variables.push(Variable::new(&name, kind, random.chance(35)));
        }
        // Not more often: LLVM unrolls such a loop and can lose the variable's last value, one
        // compiler error (`compiler_errors.rs`) that says nothing new each time.
        if !mutable.is_empty() && random.chance(20) {
            let (name, kind) = random.pick(&mutable).clone();
            let bound = integer(random, &variables, Some(&name));
            let _ = writeln!(
                source,
                "    for k in 0..({bound} as u32 % 5) {{ {name} = {name}.wrapping_mul(3).wrapping_add(k as {kind}); }}"
            );
        }
        let tag = index * 10 + stage;
        let line = u32::try_from(source.lines().count()).expect("a short program") + 1;
        stages.push(Stage {
            tag,
            line,
            hidden: variables
                .iter()
                .filter(|variable| variable.hidden)
                .map(|variable| variable.name.clone())
                .collect(),
        });
        let printed: Vec<&Variable> = variables.iter().filter(|variable| !variable.hidden).collect();
        let printed = format_call(&printed, |variable| {
            // A block copies the variable, so nothing takes its address and it can stay in
            // a register.
            let scalar = !matches!(variable.kind, "Sh" | "String" | "Vec<i32>");
            scalar && random.chance(50)
        });
        let all = format_call(&variables.iter().collect::<Vec<_>>(), |_| false);
        let _ = writeln!(source, "    #[cfg(not(truth))] let text = {printed};");
        let _ = writeln!(source, "    #[cfg(truth)] let text = {all};");
        let _ = writeln!(source, "    emit({tag}, &text);");
    }
    // Some hidden integers reach the result and some have no use at all.
    let result: Vec<String> = variables
        .iter()
        .filter(|variable| variable.is_integer())
        .filter(|variable| !variable.hidden || random.chance(30))
        .map(|variable| format!("({} as u64)", variable.name))
        .collect();
    let _ = writeln!(source, "    {}\n}}", result.join(" ^ "));
}

/// `format!("a={:?} ; b={:?}", a, b)`, with the arguments `copied` picks wrapped in a block.
fn format_call(variables: &[&Variable], mut copied: impl FnMut(&Variable) -> bool) -> String
{
    let names: Vec<String> = variables.iter().map(|variable| format!("{}={{:?}}", variable.name)).collect();
    let values: Vec<String> = variables
        .iter()
        .map(|variable| {
            if copied(variable) {
                format!("{{ {} }}", variable.name)
            } else {
                variable.name.clone()
            }
        })
        .collect();
    format!("format!(\"{}\", {})", names.join(" ; "), values.join(", "))
}

/// The name of an integer variable other than `except`.
fn integer(random: &mut Random, variables: &[Variable], except: Option<&str>) -> String
{
    let integers: Vec<&Variable> = variables
        .iter()
        .filter(|variable| variable.is_integer() && Some(variable.name.as_str()) != except)
        .collect();
    random.pick(&integers).name.clone()
}

/// An expression of type `kind` over one integer variable.
fn expression(random: &mut Random, variables: &[Variable], kind: &str) -> String
{
    let a = integer(random, variables, None);
    match kind {
        "bool" => format!("({a} as i64) % {} == 1", random.range(2, 5)),
        "f64" => format!("({a} as u16 as f64) * {}", random.pick(&["0.5", "1.25", "2.0"])),
        "char" => format!("(b'a' + (({a} as u8) % 26)) as char"),
        "Pt" => format!(
            "Pt {{ x: {a} as i32, y: ({a} as u64).wrapping_add({}) }}",
            random.range(1, 50)
        ),
        "(u8, i32)" => format!("({a} as u8, ({a} as i32).wrapping_sub({}))", random.range(1, 9)),
        "Option<i32>" => format!("if ({a} as u32) % 2 == 0 {{ Some({a} as i32) }} else {{ None }}"),
        "Sh" => format!(
            "match ({a} as u32) % 3 {{ 0 => Sh::Unit, 1 => Sh::Num({a} as u32), _ => Sh::Rec {{ a: {a} as i16, b: ({a} as \
             u32) % 2 == 0 }} }}"
        ),
        "String" => format!("format!(\"s{{}}\", {a})"),
        "Vec<i32>" => format!("(0..({a} as u32 % 4)).map(|q| (q as i32).wrapping_mul({a} as i32)).collect()"),
        integer => format!(
            "({a} as {integer}).wrapping_mul({}).wrapping_add({})",
            random.range(2, 9),
            random.range(1, 99)
        ),
    }
}

/// How one source file is built: at an optimization level, or to print the truth.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Build
{
    Level(&'static str),
    /// Unoptimized with `--cfg truth`: prints the hidden variables too.
    Truth,
}

impl Build
{
    /// The program's file name in the directory of its source. `just kill-fixtures` and the
    /// integration tests' leak check recognize the prefix.
    #[must_use]
    pub fn file_name(self) -> String
    {
        match self {
            Self::Level(level) => format!("ferros-fixture-generated_opt_{level}"),
            Self::Truth => "ferros-fixture-generated_truth".to_owned(),
        }
    }

    /// `rustc` arguments that build `source` into `directory`. The recorded counts depend on them.
    #[must_use]
    pub fn rustc_arguments(self, source: &Path, directory: &Path) -> Vec<OsString>
    {
        let mut arguments: Vec<OsString> = ["--crate-name", "generated", "--edition", "2024", "--cap-lints", "allow"]
            .map(OsString::from)
            .to_vec();
        match self {
            Self::Level(level) => {
                arguments.extend(["-g", "-Csplit-debuginfo=packed"].map(OsString::from));
                arguments.push(format!("-Copt-level={level}").into());
            }
            Self::Truth => arguments.extend(["--cfg", "truth", "-Copt-level=0"].map(OsString::from)),
        }
        arguments.push(source.into());
        arguments.push("-o".into());
        arguments.push(self.path_in(directory).into());
        arguments
    }

    #[must_use]
    pub fn path_in(self, directory: &Path) -> PathBuf
    {
        directory.join(self.file_name())
    }

    /// Every build of one program.
    pub fn all() -> impl Iterator<Item = Self>
    {
        LEVELS.into_iter().map(Self::Level).chain([Self::Truth])
    }
}
