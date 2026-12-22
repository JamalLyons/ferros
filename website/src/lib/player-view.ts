// The HTML of the player's panes. The page renders the first stop with these functions at
// build time and the player calls the same ones in the browser. The recording itself is in
// `player.ts`, which only the build imports: the page carries the data as inline JSON.

export interface Value {
  name: string;
  type: string;
  value?: string;
  children?: Value[];
}
export type Command = 'next' | 'step' | 'continue';
export interface Stop {
  reason: string;
  breakpoint?: number;
  detail?: string;
  function: string;
  file: string;
  line: number;
  locals: number[];
  stack: { function?: string; at?: string; selected?: boolean; hidden?: number }[];
  output: string;
  next?: Record<Command, number>;
}
export interface Session {
  trees: Value[];
  stops: Stop[];
}

/** Rows open at the start. A row someone opens stays open across stops, as in the terminal UI. */
export const openAtStart = ['item'];

const escape = (text: string) => text.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/"/g, '&quot;');

export const isBug = (v: Value) => v.name === 'qty' && v.value?.startsWith('-');

function row(v: Value, path: string, open: Set<string>, changed: (path: string, v: Value) => boolean): string {
  const kinds = ['value', isBug(v) && 'bug', changed(path, v) && 'changed'].filter(Boolean).join(' ');
  const text =
    `<span class="name">${escape(v.name)}</span>: <span class="type">${escape(v.type)}</span>` +
    (v.value === undefined ? '' : ` = <span class="${kinds}">${escape(v.value)}</span>`);
  if (!v.children) return `<li class="leaf">${text}</li>`;
  const rows = v.children.map((child) => row(child, `${path}.${child.name}`, open, changed)).join('');
  return `<li><details data-path="${escape(path)}"${open.has(path) ? ' open' : ''}><summary>${text}</summary><ul>${rows}</ul></details></li>`;
}

function leaves(session: Session, stop: Stop): Map<string, string | undefined> {
  const out = new Map<string, string | undefined>();
  const walk = (v: Value, path: string) => {
    if (v.children) for (const child of v.children) walk(child, `${path}.${child.name}`);
    else out.set(path, v.value);
  };
  for (const i of stop.locals) walk(session.trees[i], session.trees[i].name);
  return out;
}

export function variablesHtml(session: Session, stop: Stop, open: Set<string>, before?: Stop): string {
  const old = before && before.function === stop.function ? leaves(session, before) : undefined;
  const changed = (path: string, v: Value) => !!old && !v.children && old.get(path) !== v.value;
  return `<ul>${stop.locals.map((i) => row(session.trees[i], session.trees[i].name, open, changed)).join('')}</ul>`;
}

export function stackHtml(stop: Stop): string {
  const rows = stop.stack.map((f) =>
    f.hidden
      ? `<li class="hidden-frames">${f.hidden} library frames</li>`
      : `<li${f.selected ? ' class="selected"' : ''}><span>${escape(f.function!).replaceAll('::', '::<wbr>')}</span> <span class="at">${escape(f.at!.replace('src/', ''))}</span></li>`,
  );
  return `<ol>${rows.join('')}</ol>`;
}

export function reasonText(stop: Stop): string {
  if (stop.reason === 'panic') return `Panicked: ${stop.detail}`;
  const where = `${stop.file.replace('src/', '')}:${stop.line}`;
  return stop.reason === 'breakpoint' ? `Stopped at breakpoint ${stop.breakpoint}, ${where}` : `Stepped to ${where}`;
}
