// Two clients for the capture scripts: a `ferros rpc` session and an MCP session with
// `ferros-mcp`. Both speak one JSON object per line over stdio.
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

function lineClient(command, args, options) {
  const child = spawn(command, args, { stdio: ['pipe', 'pipe', 'inherit'], ...options });
  const inbox = [];
  let wake = () => {};
  let closed = false;
  createInterface({ input: child.stdout })
    .on('line', (line) => {
      inbox.push(JSON.parse(line));
      wake();
    })
    .on('close', () => {
      closed = true;
      wake();
    });
  let id = 0;
  return {
    child,
    /** Messages without the id someone waited for: notifications, in order. */
    events: [],
    send(message) {
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', ...message })}\n`);
    },
    async next() {
      while (inbox.length === 0) {
        if (closed) throw new Error(`${command} closed its output`);
        await new Promise((resolve) => (wake = resolve));
      }
      return inbox.shift();
    },
    async request(method, params = {}) {
      const mine = ++id;
      this.send({ id: mine, method, params });
      for (;;) {
        const message = await this.next();
        if (message.id !== mine) {
          this.events.push(message);
          continue;
        }
        if (message.error) throw new Error(`${method}: ${JSON.stringify(message.error)}`);
        return message.result;
      }
    },
  };
}

/** Launches `program` under `ferros rpc`, stopped at its entry. */
export function rpc(ferros, program, args, cwd) {
  const client = lineClient(ferros, ['rpc', 'launch', program, '--', ...args], { cwd });
  const isStop = (e) => e.method === 'event/stopped' || e.method === 'event/exited';
  return {
    ask: async (method, params) => (await client.request(method, params)).data,
    /** Resumes with `continue`, `next`, `step` or `finish`; resolves at the stop it leads to. */
    async resume(method) {
      await client.request(method);
      for (;;) {
        const i = client.events.findIndex(isStop);
        if (i >= 0) {
          const [event] = client.events.splice(i, 1);
          return { exited: event.method === 'event/exited', ...event.params };
        }
        client.events.push(await client.next());
      }
    },
    /** What the program has printed so far. */
    output: () => client.events.filter((e) => e.method === 'event/output').map((e) => e.params),
    async quit() {
      await client.request('quit').catch(() => {});
      client.child.stdin.end();
    },
  };
}

export async function mcp(server, cwd) {
  const client = lineClient(server, [], { cwd });
  await client.request('initialize', {
    protocolVersion: '2025-06-18',
    capabilities: {},
    clientInfo: { name: 'ferros-website-capture', version: '1' },
  });
  client.send({ method: 'notifications/initialized' });
  return {
    tool: (name, args = {}) => client.request('tools/call', { name, arguments: args }),
    async quit() {
      await client.request('tools/call', { name: 'quit', arguments: {} }).catch(() => {});
      client.child.stdin.end();
    },
  };
}
