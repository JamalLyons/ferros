// Counts the repository's tests at build time, so the landing page chart never drifts.
// A test is a `#[test]` attribute. Integration tests live in crates/ferros-tests/tests;
// unit tests are the ones under each crate's src/. The parked ferros-ui crate is skipped.

import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';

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

// First matching rule wins. Paths are relative to crates/ferros-tests/tests.
const areas: { label: string; match: RegExp }[] = [
  { label: 'Engine on a scripted backend', match: /^backend_mock\// },
  { label: 'Processes, signals, memory', match: /lifecycle\/|signal|stdio|smoke|exit_watcher|process_group|macos_crate|memory_reads|code_writes|exceptions/ },
  { label: 'CLI, JSON and DAP', match: /cli|repl_pty|error_codes|dap/ },
  { label: 'Breakpoints and stepping', match: /single_step\/|stepping|breakpoints|non_local_exits/ },
  { label: 'Symbols and unwinding', match: /debuginfo|backtrace|symbols|images|no_debug_info|unwind/ },
  { label: 'Values and types', match: /values|types|frames/ },
];

const totals = new Map(areas.map((a) => [a.label, 0]));
let integration = 0;
for (const file of rustFiles(integrationRoot)) {
  const n = count(file);
  integration += n;
  const rel = relative(integrationRoot, file);
  const area = areas.find((a) => a.match.test(rel));
  if (area) totals.set(area.label, (totals.get(area.label) ?? 0) + n);
}

let unit = 0;
for (const name of readdirSync(crates)) {
  if (name === 'ferros-ui' || name === 'ferros-tests') continue;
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
