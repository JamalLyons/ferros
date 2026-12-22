// The site's visual theme: a folder in `themes/`. Change this one value to switch.
// Colors, shader and stills all come from it: `@theme/*` resolves here, and
// `src/styles/tokens.css` gets its color values from the folder's `theme.json`.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const theme = 'bore';

export const themeDir = fileURLToPath(new URL(`./themes/${theme}/`, import.meta.url));
/** Colors of code and debugger output, in the landing page's player and in the docs. */
const code = {
  dark: {
    codeBg: '#0e1113',
    codeType: '#92b4d3',
    codeValue: '#b7cf9c',
    codeKeyword: '#c3b1dc',
    codeError: '#e69a8d',
  },
  light: {
    codeBg: '#f3f5f5',
    codeType: '#28567d',
    codeValue: '#3d5a1c',
    codeKeyword: '#5f4384',
    codeError: '#a02c1c',
  },
};

const tokensFile = fileURLToPath(new URL('./src/styles/tokens.css', import.meta.url));

const kebab = (name) => name.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);
const declarations = (tokens) =>
  Object.entries(tokens)
    .map(([name, value]) => `  --${kebab(name)}: ${value};`)
    .join('\n');

const colors = (scheme) => ({
  ...JSON.parse(readFileSync(`${themeDir}theme.json`, 'utf8'))[scheme],
  ...code[scheme],
});

/** The same colors as a Shiki theme, for the docs' code blocks. */
export function codeTheme(scheme) {
  const c = colors(scheme);
  const rule = (scope, foreground, fontStyle) => ({ scope, settings: { foreground, fontStyle } });
  return {
    name: `ferros-${scheme}`,
    type: scheme,
    colors: { 'editor.background': c.codeBg, 'editor.foreground': c.ink },
    settings: [
      { settings: { foreground: c.ink, background: c.codeBg } },
      rule(['comment', 'punctuation.definition.comment', 'meta.prompt', 'meta.location'], c.dim),
      rule(['keyword', 'storage', 'constant.language', 'variable.language'], c.codeKeyword),
      rule(['string', 'constant.numeric', 'constant.character', 'markup.value'], c.codeValue),
      // Shell arguments are words, not strings.
      rule(['string.unquoted', 'string.unquoted.argument'], c.ink),
      rule(['entity.name.type', 'support.type', 'entity.name.tag', 'support.type.property-name'], c.codeType),
      rule(['invalid', 'markup.error'], c.codeError),
      rule(['markup.stop'], c.accent, 'bold'),
      rule(['markup.command'], c.ink, 'bold'),
    ],
  };
}

/**
 * Debugger transcripts (```ferros fences): the prompt recedes, what someone typed is bold,
 * copper marks the stop, and `name: type = value` has the colors of the player.
 */
export const transcriptLanguage = {
  name: 'ferros',
  scopeName: 'text.ferros',
  patterns: [
    { match: '^(\\((?:ferros|lldb)\\)|\\$) (.*)$', captures: { 1: { name: 'meta.prompt' }, 2: { name: 'markup.command' } } },
    { match: '^stopped: .*$', name: 'markup.stop' },
    { match: '^(?:error|hint): .*$', name: 'markup.error' },
    { match: ' at \\S+:\\d+$', name: 'meta.location' },
    { match: '^ +\\d+ {2,}(.*)$', name: 'meta.source' },
    {
      match: '^(\\S+(?: \\(static [^)]*\\))?): (.+?) = (.*?)( #\\d+| @ 0x[0-9a-f]+)?$',
      captures: {
        2: { name: 'entity.name.type' },
        3: { name: 'markup.value' },
        4: { name: 'meta.prompt' },
      },
    },
  ],
};

/** Vite plugin: replaces the `@theme dark;` and `@theme light;` lines of tokens.css. */
export function themeTokens() {
  return {
    name: 'ferros-theme-tokens',
    enforce: 'pre',
    transform(source, id) {
      if (id.split('?')[0] !== tokensFile) return;
      this.addWatchFile(`${themeDir}theme.json`);
      return source.replace(/^\s*@theme (dark|light);$/gm, (_, scheme) => declarations(colors(scheme)));
    },
  };
}
