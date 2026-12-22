#!/usr/bin/env node
// Records the debugger sessions the website shows, from a released ferros, as static JSON in
// website/src/data/recordings/. See README.md next to this file.
//
//   node tools/demo/capture/capture.mjs [shipyard] [dispatch] [agent]
//
// FERROS_BIN and FERROS_MCP_BIN name the binaries (default: `ferros` and `ferros-mcp` on
// PATH). The version must be the one in website/src/data/site.ts.
//
// Values are recorded as ferros printed them. What is trimmed is noise that differs on every
// run or machine: memory addresses, thread numbers, and the directory in front of a file
// name. Type names lose their module paths and default parameters, as in the terminal UI.
// `HashMap` entries are sorted by key, because every process gets its own random order, and
// the hidden iterator of a `for` loop (two pointers) is left out.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { mcp, rpc } from './session.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const demo = join(here, '..');
const repo = join(demo, '../..');
const out = join(repo, 'website/src/data/recordings');
const ferros = process.env.FERROS_BIN ?? 'ferros';
const ferrosMcp = process.env.FERROS_MCP_BIN ?? 'ferros-mcp';

const release = readFileSync(join(repo, 'website/src/data/site.ts'), 'utf8').match(/release = '(.+)'/)[1];
const version = execFileSync(ferros, ['--version'], { encoding: 'utf8' }).trim().replace(/^ferros /, '');
if (version !== release) throw new Error(`${ferros} is ${version}; the website shows ${release}`);

const shortType = (text) =>
  text.replace(/\b(?:[a-z_][a-z0-9_]*::)+(?=[A-Z{[&(])/g, '').replace(/, (?:RandomState|Global)(?=[,>])/g, '');
const noAddress = (text) => text.replace(/^0x[0-9a-f]+ -> /, '');
const lineOf = (file, text) => {
  const at = readFileSync(join(demo, file), 'utf8').split('\n').findIndex((l) => l.includes(text));
  if (at < 0) throw new Error(`${file} has no line with ${text}`);
  return at + 1;
};
const shortFile = (file) => file.replace(/^.*\/(?=src\/|tokio-)/, '');

function save(name, data) {
  mkdirSync(out, { recursive: true });
  const text = JSON.stringify(data, null, 1);
  if (/\/Users\/|\/home\/|0x[0-9a-f]{6}/.test(text)) throw new Error(`${name}: a home path or an address is left in`);
  writeFileSync(join(out, `${name}.json`), `${text}\n`);
  console.log(`wrote website/src/data/recordings/${name}.json (${text.length} bytes)`);
}

/** A variable with everything under it, read with `expand_value`. */
async function tree(session, v) {
  const node = { name: v.name, type: shortType(v.type_name) };
  // A long value repeats what its children say; the page shows it as an openable row.
  const value = shortType(noAddress(v.value ?? v.unavailable_reason));
  if (!v.has_children || value.length <= 60) node.value = value;
  if (!v.has_children) return node;
  const { children } = await session.ask('expand_value', { handle: v.children_handle, start: 0, count: 64 });
  // A reference has one child, the value it points to: show that value's own parts.
  if (children.length === 1 && children[0].name === '*') return { ...(await tree(session, children[0])), ...node };
  node.children = [];
  for (const child of children) node.children.push(await tree(session, child));
  if (node.type.includes('HashMap<')) node.children.sort((a, b) => a.name.localeCompare(b.name));
  return node;
}

/** The program's own frames; runs of library frames become a count, as in the terminal UI. */
async function stack(session) {
  const { frames } = await session.ask('backtrace');
  const rows = [];
  for (const f of frames) {
    if (f.origin === 'user') {
      rows.push({
        function: f.function.replace(/^shipyard::(?!main)/, ''),
        at: `${shortFile(f.location.file)}:${f.location.line}`,
        selected: f.selected,
      });
    } else if (rows.at(-1)?.hidden) rows.at(-1).hidden++;
    else rows.push({ hidden: 1 });
  }
  return rows;
}

// ---- shipyard: the player ----

async function shipyardAt(path) {
  const session = rpc(ferros, join(demo, 'target/debug/shipyard'), ['orders.csv'], demo);
  await session.ask('break', { file: 'main.rs', line: lineOf('src/main.rs', 'let rush_total = ') });
  await session.ask('break', { function: 'shipyard::pricing::price_order', condition: 'order.id == 1042' });
  await session.ask('catch', { args: 'panic' });
  await session.ask('step-filter', { args: 'deps' });
  let stop = await session.resume('continue');
  for (const command of path) stop = await session.resume(command);
  return { session, stop };
}

async function shipyard() {
  const trees = [];
  const keep = (node) => {
    const text = JSON.stringify(node);
    const at = trees.findIndex((t) => JSON.stringify(t) === text);
    return at >= 0 ? at : trees.push(node) - 1;
  };
  const stops = [];
  const paths = [];
  // What makes two stops the same place: reason, line, and every value in the frame.
  const identity = (s) => JSON.stringify([s.reason, s.function, s.line, s.locals]);

  async function visit(path) {
    const { session, stop } = await shipyardAt(path);
    if (stop.exited) throw new Error(`the program exited after ${path.join(' ')}`);
    const locals = [];
    for (const v of (await session.ask('locals')).variables) {
      if (v.name !== 'iter') locals.push(keep(await tree(session, v)));
    }
    // The program's last lines can arrive just after the stop they belong to.
    await new Promise((resolve) => setTimeout(resolve, 150));
    await session.ask('threads');
    const entry = {
      reason: stop.reason === 'single_step' ? 'step' : stop.reason,
      breakpoint: stop.breakpoint_id ?? undefined,
      detail: stop.detail ?? undefined,
      function: stop.location.function.replace(/^shipyard::/, ''),
      file: shortFile(stop.location.file),
      line: stop.location.line,
      locals,
      stack: await stack(session),
      output: session
        .output()
        .map((o) => o.text)
        .join('')
        .replace(/0x[0-9a-f]+ -> /g, '')
        .replace(/thread '<unnamed>' \(\d+\)/, "thread '<unnamed>'")
        .trimEnd(),
    };
    await session.quit();
    const known = stops.findIndex((s) => identity(s) === identity(entry));
    if (known >= 0) return known;
    paths.push(path);
    return stops.push(entry) - 1;
  }

  await visit([]);
  // Breadth first over real runs: every button at every stop is a fresh launch that
  // replays the way there and then presses it. A panic is where the recording ends.
  for (let i = 0; i < stops.length; i++) {
    if (stops[i].reason === 'panic') continue;
    stops[i].next = {};
    for (const command of ['next', 'step', 'continue']) {
      stops[i].next[command] = await visit([...paths[i], command]);
    }
    if (stops.length > 40) throw new Error('the session does not converge');
  }

  const files = {};
  for (const file of new Set(stops.map((s) => s.file))) files[file] = readFileSync(join(demo, file), 'utf8').trimEnd().split('\n');
  save('shipyard', {
    ferros: version,
    program: 'tools/demo (shipyard)',
    command: 'ferros launch target/debug/shipyard -- orders.csv',
    setup: [
      `break main.rs:${lineOf('src/main.rs', 'let rush_total = ')}`,
      'break price_order if order.id == 1042',
      'catch panic',
      'step-filter deps',
      'continue',
    ],
    files,
    trees,
    stops,
  });
}

// ---- dispatch: tasks on worker threads ----

async function dispatch() {
  const dir = join(here, 'dispatch');
  const session = rpc(ferros, join(dir, 'target/debug/dispatch'), [], dir);
  await session.ask('break', { function: 'dispatch::weigh' });
  const workers = [];
  const stops = [];
  for (;;) {
    const stop = await session.resume('continue');
    if (stop.exited) break;
    const { tasks } = await session.ask('tasks');
    const entry = { tasks: [] };
    for (const t of tasks) {
      if (t.thread_id && !workers.includes(t.thread_id)) workers.push(t.thread_id);
      const { frames } = await session.ask('async_backtrace', { task_id: t.id });
      entry.tasks.push({
        id: t.id,
        state: t.state,
        worker: t.thread_id ? workers.indexOf(t.thread_id) : undefined,
        stopped: t.thread_id === stop.thread_id || undefined,
        chain: frames.map((f) => ({
          function: f.function.replace(/::\{impl#\d+\}/, ''),
          state: f.polling ? 'running' : f.state.kind,
          at: f.await_location ? `${shortFile(f.await_location.file)}:${f.await_location.line}` : undefined,
        })),
      });
    }
    stops.push(entry);
  }
  await session.quit();
  save('dispatch', {
    ferros: version,
    program: 'tools/demo/capture/dispatch',
    command: 'ferros launch target/debug/dispatch',
    setup: ['break dispatch::weigh', 'continue, then tasks and bt --async <id>, at every stop'],
    workers: workers.length,
    stops,
  });
}

// ---- agent: the same panic through ferros-mcp ----

async function agent() {
  const session = await mcp(ferrosMcp, demo);
  await session.tool('launch', { program: 'target/debug/shipyard', args: ['orders.csv'] });
  const calls = [];
  for (const [name, args] of [
    ['command', { command: 'catch', args: 'panic' }],
    ['continue', {}],
    ['print', { expression: 'order.items[2]' }],
  ]) {
    const { structuredContent } = await session.tool(name, args);
    // As in the player: no hidden iterator of a `for` loop, no pointer addresses.
    if (structuredContent.stopped?.locals) {
      structuredContent.stopped.locals = structuredContent.stopped.locals.filter((local) => local.name !== 'iter');
    }
    // Null fields and per-run numbers say nothing about the program.
    const text = JSON.stringify(structuredContent, (key, value) =>
      value === null || ['pc', 'address', 'thread_id', 'children_handle'].includes(key) ? undefined : value,
    );
    const result = JSON.parse(
      text
        .replace(/"\/[^"]*\/(src\/[^"]+)"/g, '"$1"')
        .replace(/0x[0-9a-f]+ -> /g, '')
        .replace(/thread '<unnamed>' \(\d+\)/, "thread '<unnamed>'"),
    );
    calls.push({ tool: name, arguments: args, result });
  }
  await session.quit();
  save('agent', { ferros: version, program: 'tools/demo (shipyard)', command: 'ferros-mcp', calls });
}

const all = { shipyard, dispatch, agent };
const wanted = process.argv.slice(2);
for (const name of wanted.length ? wanted : Object.keys(all)) {
  if (!all[name]) throw new Error(`unknown recording ${name}: ${Object.keys(all).join(', ')}`);
  await all[name]();
}
