// The recorded shipyard session, for the build. What the browser needs is in player-view.ts.
import shipyard from '../data/recordings/shipyard.json';
import { fromRelease } from '../data/site';
import type { Session, Stop, Value } from './player-view';

const recording = fromRelease(shipyard);

/** Lines of source on screen. Every stop fits without scrolling. */
export const SOURCE_ROWS = 22;

export const session: Session = { trees: recording.trees, stops: recording.stops as Stop[] };

/** One window per file that holds every line the session stops on. */
export const sources = Object.entries(recording.files as Record<string, string[]>).map(([file, lines]) => {
  const first = Math.min(...session.stops.filter((s) => s.file === file).map((s) => s.line));
  const start = Math.max(1, Math.min(first - 4, lines.length - SOURCE_ROWS + 1));
  return { file, start, code: lines.slice(start - 1, start - 1 + SOURCE_ROWS).join('\n') };
});

/** Numbers, indents and marks the lines of a source window. `current` is a line of the file. */
export function codeLines(start: number, current?: number) {
  return {
    line(this: { source: string }, node: { properties: Record<string, unknown> }, row: number) {
      const indent = this.source.split('\n')[row - 1].search(/\S|$/);
      node.properties.style = `--indent:${indent}`;
      if (current !== undefined && row === current - start + 1) node.properties.class = 'line current';
    },
  };
}

/** The first stop of a kind in a function. Fails the build when a new recording lacks it. */
export function recorded(reason: string, fn: string): Stop {
  const stop = session.stops.find((s) => s.reason === reason && s.function === fn);
  if (!stop) throw new Error(`shipyard.json has no ${reason} stop in ${fn}`);
  return stop;
}

/** The stopped line and the lines after it, `count` in all, without the indent they share. */
export function linesFrom(stop: Stop, count: number): string {
  const lines = (recording.files as Record<string, string[]>)[stop.file].slice(stop.line - 1, stop.line - 1 + count);
  const indent = Math.min(...lines.map((l) => l.search(/\S|$/)));
  return lines.map((l) => l.slice(indent)).join('\n');
}

/** A value inside a local of `stop`, with its path written the way Ferros takes one. */
export function valueAt(stop: Stop, local: string, child: string): { path: string; type: string; value: string } {
  const parent = stop.locals.map((i) => session.trees[i]).find((v) => v.name === local);
  const found: Value | undefined = parent?.children?.find((v) => v.name === child);
  if (found?.value === undefined) throw new Error(`shipyard.json has no value for ${child} in ${local}`);
  return { path: child.startsWith('"') ? `${local}[${child}]` : `${local}.${child}`, type: found.type, value: found.value };
}
