// The recorded `dispatch` run as chart geometry and as text. One unit is one stop across and
// one lane down; tasks that wait share a lane, each on its own line.
import dispatch from '../data/recordings/dispatch.json';
import { fromRelease } from '../data/site';

const recording = fromRelease(dispatch);

interface Frame {
  function: string;
  state: string;
  at?: string;
}
interface TaskAt {
  id: number;
  state: string;
  worker?: number;
  chain: Frame[];
}

export const stops = recording.stops as { tasks: TaskAt[] }[];
export const workers = recording.workers;
export const ids = [...new Set(stops.flatMap((s) => s.tasks.map((t) => t.id)))].sort((a, b) => a - b);

export const width = stops.length;
export const height = workers + 1.6;

const at = (id: number, stop: number) => stops[stop].tasks.find((t) => t.id === id);
const y = (t: TaskAt) => (t.worker === undefined ? workers + 0.35 + 0.3 * ids.indexOf(t.id) : t.worker + 0.5);

export const lines = ids.map((id) => {
  const points = stops
    .map((_, i) => ({ i, task: at(id, i) }))
    .filter((p) => p.task)
    .map((p) => ({ x: p.i + 0.5, y: y(p.task!), running: p.task!.worker !== undefined }));
  let path = `M${points[0].x} ${points[0].y}`;
  for (let i = 1; i < points.length; i++) {
    const [a, b] = [points[i - 1], points[i]];
    const mid = (a.x + b.x) / 2;
    path += a.y === b.y ? `H${b.x}` : `C${mid} ${a.y} ${mid} ${b.y} ${b.x} ${b.y}`;
  }
  return {
    id,
    path,
    // Zero-length strokes with round caps: dots that stay round however the chart stretches.
    dots: points.filter((p) => p.running).map((p) => `M${p.x} ${p.y}h0`).join(''),
    label: { x: points[0].x, y: points[0].y },
  };
});

const escape = (s: string) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;');

/** What the chart opens on: the first stop where a task that waited at the start runs, deep in its await chain. */
export const picked = (() => {
  const waited = stops[0].tasks.filter((t) => t.worker === undefined).map((t) => t.id);
  for (let stop = 1; stop < stops.length; stop++) {
    const task = stops[stop].tasks.find((t) => waited.includes(t.id) && t.worker !== undefined && t.chain.length > 2);
    if (task) return { id: task.id, stop };
  }
  throw new Error('No task in the dispatch recording waits and then runs three calls deep. Record again: tools/demo/capture/README.md');
})();

/** What ferros says about one task at one stop: `tasks`, then `bt --async <id>`. */
export function describe(id: number, stop: number): string {
  const task = at(id, stop);
  if (!task) return `<p>Task ${id} has finished.</p>`;
  const where = task.worker === undefined ? `is ${task.state}, on no thread` : `is running on worker ${task.worker + 1}`;
  const frames = task.chain
    .map(
      (f) =>
        `<li><b>${escape(f.function.replace(/^dispatch::/, '').replace(/^tokio::sync::semaphore::/, 'Semaphore::'))}</b> ` +
        `<span class="state">${f.state}</span>${f.at ? ` <span class="at">${escape(f.at.replace('src/', '').replace('sync/', ''))}</span>` : ''}</li>`,
    )
    .join('');
  return `<p>Task ${id} ${where}.</p><ol start="0">${frames}</ol>`;
}

/** Every answer the chart can ask for, rendered at build time. */
export const answers = Object.fromEntries(ids.map((id) => [id, stops.map((_, i) => describe(id, i))]));
