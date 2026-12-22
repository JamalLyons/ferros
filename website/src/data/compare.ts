// The table on /compare/.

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
      { text: 'MCP server (ferros-mcp), ferros rpc and --json', tone: 'good' },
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
