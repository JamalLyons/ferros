//! The pinned projects, how each is built, and what ferros must manage in it.
//!
//! Line numbers and names belong to the pinned commits. A new commit needs them checked again
//! and, for a project with a file in `corpus/locks/`, a new lock file.

/// One row of the table. A project with two rows is built once per row.
#[derive(Clone, Copy, Debug)]
pub struct Project
{
    pub name: &'static str,
    pub source: Source,
    /// A toolchain other than the one in `rust-toolchain.toml`, when the project pins one.
    pub toolchain: Option<&'static str>,
    /// `cargo` and these arguments build it. `--locked --offline` is added.
    pub cargo: &'static [&'static str],
    /// Where `Cargo.toml` is in the source.
    pub manifest: &'static str,
    /// Added to the build's environment.
    pub environment: &'static [(&'static str, &'static str)],
    /// What a clone and a build take on disk, in GB, rounded up.
    pub disk_gb: u64,
    pub program: Program,
    /// The program's arguments. `{src}`, `{target}`, `{work}` (an empty directory of the run)
    /// and `{port}` (a free port) are filled in, here and in `files`.
    pub arguments: &'static [&'static str],
    /// Files to write into `{work}` first. The one named `stdin` is the program's stdin.
    pub files: &'static [(&'static str, &'static str)],
    /// What to send to the program's TCP port while it runs.
    pub request: Option<Request>,
    pub expect: Expect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source
{
    /// A commit of a GitHub repository. `locked` says whether it has a `Cargo.lock`; the
    /// others use `corpus/locks/<directory>.lock`.
    Git
    {
        repository: &'static str,
        commit: &'static str,
        locked: bool,
    },
    /// `corpus/proc_macro_demo` in this crate.
    ProcMacroDemo,
}

#[derive(Clone, Copy, Debug)]
pub enum Program
{
    /// A path under the target directory.
    Built(&'static str),
    /// The unit-test binary `cargo test --lib --no-run` reports.
    UnitTests,
    /// The build script of a package.
    BuildScript(&'static str),
    /// `python3`, with this library copied to `{work}/<module>.so`.
    Python
    {
        library: &'static str, module: &'static str
    },
    /// The `rustc` that built the project. `{macro}` in the arguments is the procedural macro's
    /// library, whose file name starts with this.
    Rustc
    {
        macro_library: &'static str
    },
}

#[derive(Clone, Copy, Debug)]
pub struct Request
{
    /// `None`: the free port of `{port}`.
    pub port: Option<u16>,
    pub bytes: &'static str,
}

/// What a run must show. Anything else fails the row.
#[derive(Clone, Copy, Debug)]
pub struct Expect
{
    /// `file.rs:line` of the first stop, whose time the table shows.
    pub first: &'static str,
    /// Commands between setting that breakpoint and continuing to it.
    pub before: &'static [&'static str],
    /// The function of the first stop contains this.
    pub function: &'static str,
    /// Variables with a value at the first stop, and what the value contains. That text must
    /// follow from the row's input or the project's source, never from what ferros printed;
    /// it is empty where neither says. No variables for a build without them in its debug info.
    pub locals: &'static [(&'static str, &'static str)],
    /// Frames in the backtrace of the first stop, at least.
    pub frames: usize,
    /// Resuming commands after the first stop, none of which may end the program.
    pub steps: &'static [&'static str],
    /// More breakpoints, each of which must stop the program after the first stop.
    pub then: &'static [&'static str],
    /// `tasks` lists at least one Tokio task at the first stop.
    pub tasks: bool,
    /// The exit status, or `None` to end the session instead: a server or a window.
    pub exit: Option<i64>,
}

const DEFAULTS: Project = Project {
    name: "",
    source: Source::ProcMacroDemo,
    toolchain: None,
    cargo: &["build"],
    manifest: "Cargo.toml",
    environment: &[],
    disk_gb: 1,
    program: Program::UnitTests,
    arguments: &[],
    files: &[],
    request: None,
    expect: Expect {
        first: "",
        before: &[],
        function: "",
        locals: &[],
        frames: 1,
        steps: &["next", "next", "next", "step", "step", "finish"],
        then: &[],
        tasks: false,
        exit: Some(0),
    },
};

const RIPGREP: Project = Project {
    name: "ripgrep",
    source: Source::Git {
        repository: "BurntSushi/ripgrep",
        commit: "669cb4c755db20b26c3af3d923c042ae224c7496",
        locked: true,
    },
    program: Program::Built("debug/rg"),
    arguments: &["-j1", "--line-number", "fn search", "{src}/crates/core/main.rs"],
    expect: Expect {
        first: "main.rs:108",
        function: "rg::search",
        locals: &[
            ("args", "implicit: grep_searcher::searcher::BinaryDetection(Quit(0))"),
            ("mode", "Standard"),
        ],
        frames: 4,
        then: &["SearchWorkerBuilder::build"],
        ..DEFAULTS.expect
    },
    ..DEFAULTS
};

/// Every row, in the order they run.
pub const PROJECTS: &[Project] = &[
    RIPGREP,
    Project {
        name: "ripgrep-release",
        cargo: &["build", "--release"],
        environment: &[("CARGO_PROFILE_RELEASE_DEBUG", "2")],
        program: Program::Built("release/rg"),
        expect: Expect {
            // `mode` is optimized out, and stepping in optimized code moves further.
            locals: &[("args", "implicit: grep_searcher::searcher::BinaryDetection(Quit(0))")],
            steps: &["next", "step", "finish"],
            then: &[],
            ..RIPGREP.expect
        },
        ..RIPGREP
    },
    Project {
        name: "bat",
        source: Source::Git {
            repository: "sharkdp/bat",
            commit: "a1a7917e6bdceb8ba0563254b339935df914c9db",
            locked: true,
        },
        program: Program::Built("debug/bat"),
        arguments: &["--paging=never", "--color=never", "--style=numbers", "{src}/Cargo.toml"],
        expect: Expect {
            first: "controller.rs:46",
            function: "run",
            locals: &[("self", ""), ("inputs", "OrdinaryFile("), ("output_handle", "None")],
            frames: 5,
            steps: &["step", "next", "next"],
            then: &["print_file"],
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        // `tasks` cannot read this project's Tokio 1.32 (#1408): set `tasks` here when it can.
        name: "mini-redis",
        source: Source::Git {
            repository: "tokio-rs/mini-redis",
            commit: "3d93b42bc363220f85af4fc9e1bebd35b588a4a3",
            locked: true,
        },
        program: Program::Built("debug/mini-redis-server"),
        arguments: &["--port", "{port}"],
        request: Some(Request {
            port: None,
            bytes: "*3\r\n$3\r\nset\r\n$3\r\nfoo\r\n$3\r\nbar\r\n",
        }),
        expect: Expect {
            first: "set.rs:130",
            function: "mini_redis::cmd::set::Set>::apply",
            locals: &[("self", "Set { key: \"foo\""), ("db", "")],
            frames: 20,
            steps: &["step", "next", "finish"],
            then: &["mini_redis::connection::Connection::write_frame"],
            exit: None,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "axum",
        source: Source::Git {
            repository: "tokio-rs/axum",
            commit: "c59208c86fded335cd85e388030ad59347b0e5ae",
            locked: true,
        },
        cargo: &["build", "-p", "example-key-value-store"],
        program: Program::Built("debug/example-key-value-store"),
        request: Some(Request {
            port: Some(3000),
            bytes: "POST /mykey HTTP/1.1\r\nHost: localhost\r\nContent-Length: 5\r\n\r\nhello",
        }),
        expect: Expect {
            first: "main.rs:105",
            function: "example_key_value_store::kv_set",
            locals: &[("key", "\"mykey\""), ("state", "db: {}"), ("bytes", "len: 5,")],
            frames: 30,
            then: &[],
            tasks: true,
            exit: None,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "rust-analyzer",
        source: Source::Git {
            repository: "rust-lang/rust-analyzer",
            commit: "93f48034d8e96a3428438ad77da548025550bf84",
            locked: true,
        },
        cargo: &["build", "-p", "rust-analyzer"],
        disk_gb: 5,
        program: Program::Built("debug/rust-analyzer"),
        arguments: &["parse"],
        files: &[(
            "stdin",
            "struct Point { x: i32, y: i32 }\nfn add(a: i32, b: i32) -> i32 {\n    let p = Point { x: a, y: b };\n    p.x \
             + p.y\n}\n",
        )],
        expect: Expect {
            // `debug = 1` in the project's dev profile: lines, no variables.
            first: "cli/parse.rs:31",
            function: "run",
            frames: 5,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "ruff",
        source: Source::Git {
            repository: "astral-sh/ruff",
            commit: "9c57bfb5156c57d704518ceee4fbbc39545a5ace",
            locked: true,
        },
        toolchain: Some("1.100.0"),
        cargo: &["build", "-p", "ruff"],
        disk_gb: 4,
        program: Program::Built("debug/ruff"),
        arguments: &["check", "--no-cache", "{work}/clean.py"],
        files: &[("clean.py", "def greet(name):\n    return f\"hello {name}\"\n")],
        expect: Expect {
            // `debug = "line-tables-only"` in the project's dev profile.
            first: "check.rs:43",
            function: "check",
            frames: 4,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "rayon",
        source: Source::Git {
            repository: "rayon-rs/rayon",
            commit: "c9ced185ae3508246a9eb70c8407a1199bb1b77f",
            locked: false,
        },
        cargo: &["build", "-p", "rayon-demo"],
        program: Program::Built("debug/rayon-demo"),
        arguments: &["quicksort", "bench", "--size", "50000"],
        expect: Expect {
            first: "quicksort/mod.rs:79",
            function: "rayon_demo::quicksort::quick_sort",
            locals: &[("v", "")],
            frames: 4,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "rusqlite",
        source: Source::Git {
            repository: "rusqlite/rusqlite",
            commit: "2bf39cdd95c32d5eb83dd98acda531ac9acbd1b4",
            locked: false,
        },
        cargo: &["test", "--lib", "--features", "bundled functions"],
        arguments: &["test_function_half", "--nocapture", "--test-threads=1"],
        expect: Expect {
            // Rust called from C (`sqlite3_step`), itself called from Rust.
            first: "functions.rs:900",
            function: "half",
            locals: &[("ctx", "")],
            frames: 12,
            then: &["sqlite3_step"],
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "pyo3",
        source: Source::Git {
            repository: "PyO3/pyo3",
            commit: "f168538672f2c32e32f7c1b702a502ee92de1edf",
            locked: false,
        },
        manifest: "examples/word-count/Cargo.toml",
        // Python itself provides the interpreter's symbols when it loads the library.
        environment: &[("RUSTFLAGS", "-Clink-arg=-undefined -Clink-arg=dynamic_lookup")],
        program: Program::Python {
            library: "debug/libword_count.dylib",
            module: "word_count",
        },
        arguments: &[
            "-c",
            "import sys; sys.path.insert(0, '{work}'); import word_count; print(word_count.search_sequential('hello world \
             hello', 'hello'))",
        ],
        expect: Expect {
            first: "word-count/src/lib.rs:26",
            // Homebrew's `python3` replaces itself with the real interpreter.
            before: &["continue"],
            function: "count_line",
            locals: &[("line", "\"hello world hello\""), ("needle", "\"hello\"")],
            frames: 8,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "egui",
        source: Source::Git {
            repository: "emilk/egui",
            commit: "4c9460b644b27168d16fdadf646f4390aab2250f",
            locked: true,
        },
        toolchain: Some("1.95.0"),
        cargo: &["build", "-p", "hello_world_simple"],
        disk_gb: 3,
        program: Program::Built("debug/hello_world_simple"),
        expect: Expect {
            first: "main.rs:15",
            function: "hello_world_simple::main",
            locals: &[("options", "x: 320.0, y: 240.0")],
            frames: 4,
            // The next line runs the event loop, which calls back into the closure at line 20.
            steps: &["next"],
            then: &["main.rs:20"],
            exit: None,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "heapless",
        source: Source::Git {
            repository: "rust-embedded/heapless",
            commit: "ca95c4beaf7340d678acefe44817e87547a9b8b4",
            locked: false,
        },
        cargo: &["test", "--lib"],
        arguments: &["string::tests::from_panic", "--test-threads=1"],
        expect: Expect {
            first: "string/mod.rs:1211",
            function: "from_panic",
            frames: 6,
            // The test is one statement that panics on purpose.
            before: &["catch panic"],
            steps: &["next"],
            then: &["rust_panic"],
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "just",
        source: Source::Git {
            repository: "casey/just",
            commit: "debd90f78f42da6b74bfd405435ed4c9fe5d84dd",
            locked: true,
        },
        program: Program::Built("debug/just"),
        // The recipe starts a shell and another `just`: children run without the debugger.
        arguments: &["--justfile", "{work}/justfile"],
        files: &[(
            "justfile",
            "default:\n    @echo one\n    @{target}/debug/just --justfile {work}/justfile sub\n\nsub:\n    @echo two\n",
        )],
        expect: Expect {
            first: "recipe.rs:461",
            function: "just::recipe::Recipe>::run_shell",
            locals: &[("self", ""), ("command", "\"echo one\""), ("line_number", "2")],
            frames: 6,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "proc-macro",
        program: Program::Rustc {
            macro_library: "libmy_macro",
        },
        arguments: &[
            "--edition=2021",
            "--extern",
            "my_macro={macro}",
            "-o",
            "{work}/app",
            "{src}/app/src/main.rs",
        ],
        expect: Expect {
            first: "lib.rs:6",
            // `rustc` signals its own threads, and ferros stops at that signal by default.
            before: &["handle SIGUSR1 pass"],
            function: "my_macro::compute_answer",
            locals: &[("base", "16")],
            frames: 6,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
    Project {
        name: "build-script",
        environment: &[("CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG", "2")],
        program: Program::BuildScript("app"),
        expect: Expect {
            first: "build.rs:26",
            function: "main",
            locals: &[("map", "{}"), ("cfg", "Config { name: \"ferros\", items: [10, 20, 30]")],
            frames: 4,
            ..DEFAULTS.expect
        },
        ..DEFAULTS
    },
];
