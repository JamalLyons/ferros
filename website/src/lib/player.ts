// The recorded shipyard session, for the build. What the browser needs is in player-view.ts.
import shipyard from '../data/recordings/shipyard.json';
import { fromRelease } from '../data/site';
import type { Session, Stop } from './player-view';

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
