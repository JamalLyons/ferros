// Counts the repository's tests at build time, so the landing page chart never drifts.
// A test is a `#[test]` attribute. Integration tests live in crates/ferros-tests/tests;
// unit tests are the ones under each crate's src/. ferros-tests is counted with the integration suite.

import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative, resolve, sep } from 'node:path';

const crates = resolve(process.cwd(), '../crates');
const integrationRoot = join(crates, 'ferros-tests/tests');

function rustFiles(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) out.push(...rustFiles(path));
    else if (name.endsWith('.rs')) out.push(path);
  }
  return out;
}

const count = (file: string) => (readFileSync(file, 'utf8').match(/#\[test\]/g) ?? []).length;

// Every file under crates/ferros-tests/tests is named here, anchored to its path (relative to
// that directory, without `.rs`), so a substring cannot file a test in the wrong area. A new
// file that holds a test and matches no area fails the website build instead of disappearing.
const under = (dir: string) => new RegExp(`^${dir}/`);
const files = (...names: string[]) => new RegExp(`^(?:${names.join('|')})\\.rs$`);

const areas: { label: string; match: RegExp }[] = [
  { label: 'Engine on a scripted backend', match: under('portable/backend_mock') },
  { label: 'Terminal UI', match: under('native/tui') },
  {
    label: 'Processes, signals, memory',
    match: files(
      'native/lifecycle/[a-z_]+',
      'native/(?:signal_tracing|stdio_capture|stdio_pty|smoke|exit_watcher|process_group|process_list)',
      'native/(?:macos_crate|memory_reads|code_writes|launch_errors|resign|threads_names|threads_stops)',
      'exceptions',
    ),
  },
  {
    label: 'CLI, JSON and DAP',
    match: files(
      'native/(?:cli|cli_json|cli_rpc|repl_pty|non_ascii_input|stop_at_main|error_codes|error_remedies)',
      'native/dap(?:_[a-z]+)?',
      'native/(?:cargo_targets|setup|mcp|token_budget)',
      'portable/error_code_page',
      'portable/public_enums',
    ),
  },
  {
    label: 'Breakpoints, stepping, watchpoints',
    match: files(
      'native/single_step/[a-z_]+',
      'native/(?:stepping|breakpoints|conditional_breakpoints|live_breakpoints|source_breakpoints)',
      'native/(?:dlopen_breakpoints|shared_lib_breakpoints|non_local_exits|watchpoints|panics)',
      'native/hardware_breakpoints',
    ),
  },
  { label: 'Async tasks', match: files('native/async_[a-z_]+') },
  {
    label: 'Symbols and unwinding',
    match: files(
      'native/(?:debuginfo|backtrace|symbols|symbols_index|no_debug_info|universal_images|disassemble)',
      'images',
      'portable/unwind_eh_frame',
    ),
  },
  { label: 'Values and types', match: files('native/values(?:_[a-z_]+)?', 'native/(?:types|frames)') },
  {
    label: 'Harness, SDK, recording',
    match: files('native/(?:harness|fixtures|fixture_staging|sdk|recording|replay)'),
  },
];

const totals = new Map(areas.map((a) => [a.label, 0]));
let integration = 0;
const unfiled: string[] = [];
for (const file of rustFiles(integrationRoot)) {
  const n = count(file);
  if (n === 0) continue;
  integration += n;
  const rel = relative(integrationRoot, file).split(sep).join('/');
  const area = areas.find((a) => a.match.test(rel));
  if (area) totals.set(area.label, (totals.get(area.label) ?? 0) + n);
  else unfiled.push(`${rel} (${n})`);
}
if (unfiled.length > 0) {
  throw new Error(`website/src/data/tests.ts: no test area matches ${unfiled.join(', ')}. Add each file to an area.`);
}
const filed = [...totals.values()].reduce((sum, n) => sum + n, 0);
if (filed !== integration) {
  throw new Error(`website/src/data/tests.ts: areas count ${filed} of ${integration} integration tests.`);
}

let unit = 0;
for (const name of readdirSync(crates)) {
  if (name === 'ferros-tests') continue;
  const src = join(crates, name, 'src');
  try {
    if (statSync(src).isDirectory()) for (const f of rustFiles(src)) unit += count(f);
  } catch {
    // A crate with no src/ directory has no unit tests.
  }
}

export const testAreas = [...totals]
  .map(([label, n]) => ({ label, n }))
  .filter((a) => a.n > 0)
  .sort((a, b) => b.n - a.n);
export const integrationTests = integration;
export const unitTests = unit;
