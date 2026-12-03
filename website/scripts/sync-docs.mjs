// Regenerates the Starlight walkthrough from the repository's canonical file.
// Edit docs/walkthrough.md, then run `pnpm sync-docs` in website/.

import { existsSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const website = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const source = resolve(website, '../docs/walkthrough.md');
const dest = resolve(website, 'src/content/docs/docs/walkthrough.md');

const raw = readFileSync(source, 'utf8');
const body = raw.replace(/^# [^\n]+\n+/, '').trim();
const page = `---
title: Walkthrough
description: A complete debugging session on macOS arm64, from a small example through breakpoints, stepping, and values.
editUrl: https://github.com/JamalLyons/ferros/edit/trunk/docs/walkthrough.md
sidebar:
  order: 3
---

The session on this page is generated from [\`docs/walkthrough.md\`](https://github.com/JamalLyons/ferros/blob/trunk/docs/walkthrough.md) in the Ferros repository. That file is the source of truth. Change it there, then run \`pnpm sync-docs\` in \`website/\`.

${body}
`;

const check = process.argv.includes('--check');
if (check) {
  const current = existsSync(dest) ? readFileSync(dest, 'utf8') : '';
  if (current !== page) {
    console.error('walkthrough page is out of date with docs/walkthrough.md. Run pnpm sync-docs in website/.');
    process.exit(1);
  }
  console.log('walkthrough page matches docs/walkthrough.md');
} else {
  writeFileSync(dest, page);
  console.log('wrote src/content/docs/docs/walkthrough.md');
}
