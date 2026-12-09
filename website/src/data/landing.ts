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
      'Paths: fields, indexes, map keys, *',
      { text: 'C++ syntax, not Rust', tone: 'gap' },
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
    label: 'Watchpoints',
    cells: [
      { text: 'Not yet', tone: 'gap' },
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

// MOCK DATA. These people and quotes are invented to show the section's layout.
// Replace them with real, attributed quotes before launch: issue #508.
export const testimonials = [
  {
    quote:
      'I opened the engine to see why a step landed where it did, and the answer was forty lines of Rust I could actually follow.',
    name: 'Priya Natarajan',
    role: 'Systems engineer',
  },
  {
    quote:
      'Printing a HashMap and getting the map back, not a wall of raw buckets, is the thing I didn’t know I was missing.',
    name: 'Tomás Ferreira',
    role: 'Backend developer',
  },
  {
    quote:
      'Every engine change ships with a test against a real process. That is why I trust it with my own crashes.',
    name: 'Hannah Okafor',
    role: 'Embedded Rust contributor',
  },
];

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
    q: 'Do I need sudo?',
    a: 'No. macOS lets a process debug another only if it is signed with the debugger entitlement. When you build with Cargo, the repository signs the binary for you; for a binary you copied elsewhere, signing is one command.',
  },
  {
    q: 'Can I use it from my editor?',
    a: '`ferros dap` is a Debug Adapter Protocol server. Launch, attach, breakpoints, stepping, the stack and variables views, and hovers work today. There is no published VS Code extension yet.',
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
    a: 'You can break and step in it like any code. Seeing pending tasks and stepping across an `.await` is planned after the editor integration.',
  },
  {
    q: 'How do I contribute?',
    a: 'Read CONTRIBUTING.md in the repository, pick an open issue, and land your change with an integration test that fails without it. That rule is how the test suite got to its current size.',
  },
];
