// The site's visual theme: a folder in `themes/`. Change this one value to switch.
// Colors, shader and stills all come from it: `@theme/*` resolves here, and
// `src/styles/tokens.css` gets its color values from the folder's `theme.json`.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const theme = 'bore';

export const themeDir = fileURLToPath(new URL(`./themes/${theme}/`, import.meta.url));
const tokensFile = fileURLToPath(new URL('./src/styles/tokens.css', import.meta.url));

const kebab = (name) => name.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);
const declarations = (tokens) =>
  Object.entries(tokens)
    .map(([name, value]) => `  --${kebab(name)}: ${value};`)
    .join('\n');

/** Vite plugin: replaces the `@theme dark;` and `@theme light;` lines of tokens.css. */
export function themeTokens() {
  return {
    name: 'ferros-theme-tokens',
    enforce: 'pre',
    transform(code, id) {
      if (id.split('?')[0] !== tokensFile) return;
      this.addWatchFile(`${themeDir}theme.json`);
      const json = JSON.parse(readFileSync(`${themeDir}theme.json`, 'utf8'));
      return code.replace(/^\s*@theme (dark|light);$/gm, (_, scheme) => declarations(json[scheme]));
    },
  };
}
