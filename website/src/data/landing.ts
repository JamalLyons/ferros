// Content for the landing page sections that are long enough to crowd index.astro.

// How Ferros compares with the debuggers Rust developers use today. Every cell has a
// source or a test transcript in compare-sources.md next to this file (internal, not
// published). Change a cell only together with its entry there, and update the date.
export const compareChecked = 'December 2026';

export const tools = [
  { name: 'Ferros', note: 'this project' },
  { name: 'LLDB', note: 'rust-lldb' },
  { name: 'GDB', note: 'rust-gdb' },
  { name: 'CodeLLDB', note: 'VS Code' },
  { name: 'RustRover', note: 'JetBrains' },
];

// `good` marks a cell as a strength, `gap` as a missing feature. Plain cells are neutral.
type Cell = string | { text: string; tone: 'good' | 'gap' };

export const compareRows: { label: string; cells: Cell[] }[] = [
  {
    label: 'Debugger engine',
    cells: [
      { text: 'Its own, in Rust', tone: 'good' },
      'Its own, in C++',
      'Its own, in C++',
      'Bundled LLDB, Rust adapter',
      'Bundled LLDB or GDB',
    ],
  },
  {
    label: 'Apple Silicon Mac',
    cells: [
      { text: 'Yes', tone: 'good' },
      { text: 'Yes', tone: 'good' },
      { text: 'No native support', tone: 'gap' },
      { text: 'Yes', tone: 'good' },
      { text: 'Yes, through LLDB', tone: 'good' },
    ],
  },
  {
    label: 'Linux and Windows',
    cells: [
      { text: 'Planned', tone: 'gap' },
      { text: 'Yes', tone: 'good' },
      { text: 'Yes', tone: 'good' },
      { text: 'Yes', tone: 'good' },
      { text: 'Yes', tone: 'good' },
    ],
  },
  {
    label: 'Rust value printing',
    cells: [
      { text: 'Built into the engine', tone: 'good' },
      'Python scripts shipped with Rust',
      'Python scripts shipped with Rust',
      'Python scripts shipped with Rust',
      'Its own renderers',
    ],
  },
  {
    label: 'Expressions',
    cells: [
      'Paths only: fields, indexes, map keys, *. No arithmetic or calls',
      'C++ syntax: arithmetic and calls work, Rust indexing does not',
      'Rust syntax, with limits',
      'Its own simple syntax, or LLDB’s',
      'Rust, compiled to MIR',
    ],
  },
  {
    label: 'Editor protocol (DAP)',
    cells: [
      { text: 'Built in: breakpoints, stepping, variables, hovers', tone: 'good' },
      { text: 'lldb-dap', tone: 'good' },
      { text: 'Built in since GDB 14', tone: 'good' },
      { text: 'Is an adapter', tone: 'good' },
      'An IDE, not an adapter',
    ],
  },
  {
    label: 'Terminal UI',
    cells: [
      { text: 'Built in: source, variables, stack, threads, breakpoints, output', tone: 'good' },
      'gui command, basic',
      'TUI mode, where GDB runs',
      'No, runs in VS Code',
      'No, an IDE',
    ],
  },
  {
    label: 'Stop on panic',
    cells: [
      { text: 'catch panic', tone: 'good' },
      'By hand: br s -r rust_panic',
      'By hand: rbreak rust_panic',
      { text: 'Yes, a Rust: on panic filter', tone: 'good' },
      { text: 'Yes, a Break on panic setting', tone: 'good' },
    ],
  },
  {
    label: 'Coding agents, JSON-RPC',
    cells: [
      { text: 'ferros rpc and --json, one JSON object per line', tone: 'good' },
      'MCP server since LLVM 21, Python API',
      'GDB/MI machine interface',
      'Through VS Code',
      'Not documented',
    ],
  },
  {
    label: 'Watchpoints',
    cells: [
      { text: 'Yes, in hardware', tone: 'good' },
      { text: 'Yes', tone: 'good' },
      { text: 'Yes, where GDB runs', tone: 'good' },
      { text: 'Yes', tone: 'good' },
      'Not documented',
    ],
  },
  {
    label: 'License',
    cells: [
      'Apache-2.0',
      'Apache-2.0 with LLVM exception',
      'GPL-3.0 or later',
      'MIT',
      'Proprietary, free for non-commercial use',
    ],
  },
];

export type Testimonial = { quote: string; name: string; role?: string; source: string };

// Real quotes only. A quote goes here after its author consented through the
// testimonial issue form (or in writing elsewhere) and Jamal approved it.
// `source` links that consent. An empty list omits the Testimonials section;
// the footer still links the form. See website/README.md, "Testimonials".
export const testimonials: Testimonial[] = [];

export const faq: { q: string; a: string }[] = [
  {
    q: 'Why build a new debugger when LLDB and GDB exist?',
    a: 'Both are large C and C++ codebases with Rust support added on through Python scripts. Ferros is Rust from the kernel interface up, so the engine understands Rust types directly and anyone who writes Rust can read, fix and extend it.',
  },
  {
    q: 'Does it run on Linux, Windows or Intel Macs?',
    a: 'Not yet. Ferros is verified on macOS with Apple Silicon. The engine has no OS code in it, which CI enforces, so Linux and Windows backends can be added without touching it. Intel Mac code is carried but untested.',
  },
  {
    q: 'How do I install it?',
    a: 'On an Apple Silicon Mac, run `brew install jamallyons/tap/ferros`, then `ferros report`, which checks the signature and Developer Mode and prints a fix for anything that fails. The formula builds from source and signs the binary for you.',
  },
  {
    q: 'Do I need sudo?',
    a: 'Not to run Ferros. macOS lets a process debug another only if it is signed with the debugger entitlement, and the Homebrew formula signs the binary when it installs it (so does a Cargo build in the repository). A new Mac also has Developer Mode off: `ferros report` flags it and prints the one-time fix, `sudo DevToolsSecurity -enable`. After that, no `sudo`.',
  },
  {
    q: 'Can I use it from my editor?',
    a: '`ferros dap` is a Debug Adapter Protocol server. Launch, attach, breakpoints, stepping, the stack and variables views, and hovers work today, with setups for [VS Code, Zed and Neovim](/docs/editors/) in the docs. There is no published VS Code extension yet.',
  },
  {
    q: 'Can it evaluate expressions?',
    a: '`print` reads a local or a static and follows fields, tuple indexes, enum variants, list indexes, map keys and `*`. Arithmetic, function calls and a full `expr` command are not built yet.',
  },
  {
    q: 'Which Rust versions does it support?',
    a: 'Standard library values print as Rust for releases from about one year back to the newest stable. Code from an older compiler shows its raw fields and a note naming the release, rather than a pretty form that might be wrong.',
  },
  {
    q: 'Can I debug async code?',
    a: 'You can break and step in it like any code in the beta. On trunk, Ferros also prints futures by state, lists Tokio tasks, shows await-aware backtraces and steps across an `.await`, in the REPL, the terminal UI and editors. That work is not in 0.1.0-beta.1 and ships in the next release. [Async debugging](/docs/async/) has the details.',
  },
  {
    q: 'How do I contribute?',
    a: 'Read [CONTRIBUTING.md](https://github.com/JamalLyons/ferros/blob/trunk/CONTRIBUTING.md), pick an [open issue](https://github.com/JamalLyons/ferros/issues), and land your change with an integration test that fails without it. That rule is how the test suite got to its current size.',
  },
];
