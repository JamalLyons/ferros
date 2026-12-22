#!/usr/bin/env node
// Generates website/public/llms-full.txt from docs/guide/ and checks website/public/llms.txt.
//
// Run by `pnpm build` and `pnpm dev` in website/ (see website/package.json), so the
// published llms-full.txt always matches the guide it was built from. The output is
// gitignored: never edit it by hand.
//
// llms-full.txt: every guide page as markdown, in sidebar order (pages missing from the
// sidebar follow, sorted by path). Frontmatter becomes a heading, MDX imports are dropped,
// Starlight components become plain markdown, and site-relative links become absolute.
//
// llms.txt is hand-written. This script fails if any of its links to the site's /docs/
// pages names a page that docs/guide/ does not have, if a link to another page or file of the
// site has none behind it, or if a link into this repository names a file that does not exist.
//
// Usage: node scripts/gen-llms.mjs [--check]
//   --check  validate llms.txt and generate into memory only; write nothing.

import { existsSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';

const SITE = 'https://ferros.jamallyons.com';
const REPO_BLOB = 'https://github.com/JamalLyons/ferros/blob/trunk/';
const REPO_TREE = 'https://github.com/JamalLyons/ferros/tree/trunk/';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const guideDir = join(root, 'docs/guide');
const publicDir = join(root, 'website/public');
const configPath = join(root, 'website/astro.config.mjs');
const checkOnly = process.argv.includes('--check');

function walk(dir) {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return walk(path);
    return /\.mdx?$/.test(name) && !name.startsWith('_') ? [path] : [];
  });
}

// Same id rule as website/src/content.config.ts.
function slugOf(path) {
  const rel = relative(guideDir, path)
    .replace(/\.mdx?$/i, '')
    .replace(/(^|\/)index$/i, '');
  return rel ? `docs/${rel}` : 'docs';
}

const pages = new Map(walk(guideDir).map((path) => [slugOf(path), path]));

// Sidebar order, read from the `slug:` entries in astro.config.mjs.
const sidebar = [...readFileSync(configPath, 'utf8').matchAll(/slug:\s*'([^']+)'/g)].map((m) => m[1]);
for (const slug of sidebar) {
  if (!pages.has(slug)) throw new Error(`astro.config.mjs sidebar names ${slug}, which docs/guide/ lacks`);
}
const order = [...new Set(sidebar), ...[...pages.keys()].filter((s) => !sidebar.includes(s)).sort()];

function parseFrontmatter(text) {
  const m = text.match(/^---\n([\s\S]*?)\n---\n?/);
  if (!m) return { data: {}, body: text };
  const data = {};
  for (const line of m[1].split('\n')) {
    const kv = line.match(/^(\w+):\s*(.*)$/);
    if (kv) data[kv[1]] = kv[2].replace(/^(['"])(.*)\1$/, '$2');
  }
  return { data, body: text.slice(m[0].length) };
}

function attr(tag, name) {
  return tag.match(new RegExp(`${name}="([^"]*)"`))?.[1];
}

const absolute = (line) => line.replace(/\]\(\//g, `](${SITE}/`);

// Rewrites MDX-only lines outside code fences; fenced code passes through untouched.
function toMarkdown(body) {
  const out = [];
  let fence = null;
  for (const line of body.split('\n')) {
    const trimmed = line.trim();
    const open = trimmed.match(/^(`{3,}|~{3,})/);
    if (fence) {
      out.push(line);
      if (open && trimmed.startsWith(fence) && trimmed.replace(/[`~]/g, '') === '') fence = null;
      continue;
    }
    if (open) {
      fence = open[1];
      // `ferros` fences are debugger transcripts, a name only this site's highlighter knows.
      out.push(line.replace(/^(\s*`{3,})ferros$/, '$1text'));
      continue;
    }
    if (/^import\s.+\sfrom\s.+;?$/.test(trimmed)) continue;
    if (/^<\/?(Steps|Tabs|CardGrid)>$/.test(trimmed) || /^<\/(Aside|TabItem)>$/.test(trimmed)) continue;
    if (/^<Aside\b/.test(trimmed)) {
      const kind = attr(trimmed, 'type') ?? 'note';
      const title = attr(trimmed, 'title');
      out.push(`**${kind[0].toUpperCase()}${kind.slice(1)}${title ? `: ${title}` : ''}.**`);
      continue;
    }
    if (/^<TabItem\b/.test(trimmed)) {
      out.push(`**${attr(trimmed, 'label')}:**`);
      continue;
    }
    if (/^<LinkCard\b/.test(trimmed)) {
      const desc = attr(trimmed, 'description');
      out.push(absolute(`- [${attr(trimmed, 'title')}](${attr(trimmed, 'href')})${desc ? `: ${desc}` : ''}`));
      continue;
    }
    // A capture's alt text says what it shows; the picture itself is not in this file.
    const image = trimmed.match(/^!\[([^\]]+)\]\([^)]+\)$/);
    if (image) {
      out.push(`${line.match(/^\s*/)[0]}Image: ${image[1]}`);
      continue;
    }
    out.push(absolute(line));
  }
  return out.join('\n').replace(/\n{3,}/g, '\n\n').trim();
}

const sections = order.map((slug) => {
  const { data, body } = parseFrontmatter(readFileSync(pages.get(slug), 'utf8'));
  const head = [`# ${data.title ?? slug}`, '', `Source: ${SITE}/${slug}/`];
  if (data.description) head.push('', `> ${data.description}`);
  return `${head.join('\n')}\n\n${toMarkdown(body)}\n`;
});

const full = [
  '# Ferros documentation (full text)',
  '',
  `> Every page of the Ferros guide (${SITE}/docs/) as markdown, in sidebar order.`,
  '> Generated from docs/guide/ by scripts/gen-llms.mjs at site build time. The index is /llms.txt.',
  '',
  sections.join('\n---\n\n'),
].join('\n');

// Every link in llms.txt must resolve.
const llms = readFileSync(join(publicDir, 'llms.txt'), 'utf8');
const broken = [];
for (const [, url] of llms.matchAll(/\]\((\S+?)\)/g)) {
  const target = url.split('#')[0];
  if (target.startsWith(`${SITE}/docs`)) {
    const slug = target.slice(SITE.length + 1).replace(/\/$/, '');
    if (!pages.has(slug)) broken.push(url);
  } else if (target.startsWith(`${SITE}/`)) {
    const file = target.slice(SITE.length + 1);
    const page = join(root, 'website/src/pages', `${file.replace(/\/$/, '')}.astro`);
    if (file && file !== 'llms-full.txt' && !existsSync(join(publicDir, file)) && !existsSync(page)) broken.push(url);
  } else if (target.startsWith(REPO_BLOB) || target.startsWith(REPO_TREE)) {
    const file = target.slice(REPO_BLOB.length);
    if (!existsSync(join(root, file))) broken.push(url);
  } else if (!target.startsWith('https://')) {
    broken.push(url);
  }
}
if (broken.length) {
  console.error(`website/public/llms.txt has links that do not resolve:\n  ${broken.join('\n  ')}`);
  process.exit(1);
}

if (!checkOnly) {
  writeFileSync(join(publicDir, 'llms-full.txt'), full);
  console.log(`gen-llms: wrote website/public/llms-full.txt (${order.length} pages, ${full.length} bytes)`);
} else {
  console.log(`gen-llms: llms.txt links resolve; llms-full.txt would have ${order.length} pages`);
}
