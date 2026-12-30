import { fileURLToPath } from 'node:url';
import sitemap from '@astrojs/sitemap';
import starlight from '@astrojs/starlight';
import { defineConfig, fontProviders } from 'astro/config';
import { shareImage, shareImageAlt } from './src/data/site.ts';
import { codeTheme, themeDir, themeTokens, transcriptLanguage } from './theme.mjs';

// The fonts are npm packages; Astro copies the files, writes the `@font-face` rules and adds
// fallback faces with matching metrics, so text does not move when a font arrives.
const latin =
  'U+0000-00FF, U+0131, U+0152-0153, U+02BB-02BC, U+02C6, U+02DA, U+02DC, U+0304, U+0308, U+0329, U+2000-206F, U+20AC, U+2122, U+2191, U+2193, U+2212, U+2215, U+FEFF, U+FFFD';
const fontFile = (name) => `./node_modules/@fontsource-variable/${name}.woff2`;

// One Astro project. `src/pages/index.astro` is the marketing page at `/`.
// Starlight loads canonical docs directly from `../docs/guide/` (see `src/content.config.ts`),
// with URLs starting at `/docs/`.
// The docs track trunk. There is no version menu yet; see README.md (Versions).
export default defineConfig({
  site: 'https://ferros.jamallyons.com',
  trailingSlash: 'always',
  fonts: [
    {
      name: 'Schibsted Grotesk Variable',
      cssVariable: '--font-sans',
      provider: fontProviders.local(),
      fallbacks: ['sans-serif'],
      options: {
        variants: [
          {
            src: [fontFile('schibsted-grotesk/files/schibsted-grotesk-latin-wght-normal')],
            weight: '400 900',
            style: 'normal',
            unicodeRange: [latin],
          },
        ],
      },
    },
    {
      name: 'Martian Mono Variable',
      cssVariable: '--font-mono',
      provider: fontProviders.local(),
      fallbacks: ['monospace'],
      options: {
        variants: [
          {
            src: [fontFile('martian-mono/files/martian-mono-latin-wdth-normal')],
            weight: '100 800',
            stretch: '75% 112.5%',
            style: 'normal',
            unicodeRange: [latin],
          },
        ],
      },
    },
  ],
  vite: {
    plugins: [themeTokens()],
    resolve: {
      alias: [
        { find: /^@theme\//, replacement: themeDir },
        // MDX files in `../docs/guide/` sit outside `website/`, so Node resolution does not
        // walk into `website/node_modules/`. Point Starlight component imports there explicitly.
        {
          find: /^@astrojs\/starlight\/components$/,
          replacement: fileURLToPath(
            new URL('./node_modules/@astrojs/starlight/dist/components.ts', import.meta.url),
          ),
        },
      ],
    },
    server: {
      fs: {
        allow: ['.', '../docs/guide'],
      },
    },
  },
  integrations: [
    starlight({
      title: 'Ferros',
      description: 'The debugger that understands Rust, for macOS on Apple Silicon.',
      favicon: '/favicon.svg',
      customCss: ['./src/styles/tokens.css', './src/styles/header.css', './src/styles/starlight.css'],
      components: {
        Head: './src/components/docs/Head.astro',
        Header: './src/components/docs/Header.astro',
        MarkdownContent: './src/components/MarkdownContent.astro',
        MobileMenuFooter: './src/components/docs/MobileMenuFooter.astro',
        ThemeProvider: './src/components/docs/ThemeProvider.astro',
        ThemeSelect: './src/components/docs/ThemeSelect.astro',
      },
      editLink: {
        // Starlight resolves `new URL(baseUrl + entry.filePath)` where `entry.filePath` is
        // `../docs/guide/...` relative to `website/`, yielding `/edit/trunk/docs/guide/...`.
        baseUrl: 'https://github.com/JamalLyons/ferros/edit/trunk/website/',
      },
      sidebar: [
        {
          label: 'Start',
          items: [
            { label: 'Start here', slug: 'docs' },
            { label: 'Install', slug: 'docs/installation' },
            { label: 'Walkthrough', slug: 'docs/walkthrough' },
            { label: 'Signing and permissions', slug: 'docs/signing' },
          ],
        },
        {
          label: 'Debug a program',
          items: [
            { label: 'Breakpoints and panics', slug: 'docs/breakpoints' },
            { label: 'Stepping', slug: 'docs/stepping' },
            { label: 'Inspecting values', slug: 'docs/values' },
            { label: 'Async code', slug: 'docs/async' },
            { label: 'Processes and sessions', slug: 'docs/processes' },
          ],
        },
        {
          label: 'Terminal UI',
          items: [
            { label: 'Getting started', slug: 'docs/tui' },
            { label: 'Launch and attach', slug: 'docs/tui/launch' },
            { label: 'Panes, layout and colors', slug: 'docs/tui/screen' },
            { label: 'Program output and input', slug: 'docs/tui/output' },
            { label: 'Keys and commands', slug: 'docs/tui/keys' },
          ],
        },
        {
          label: 'Editors and agents',
          items: [
            { label: 'Coding agents', slug: 'docs/agents' },
            { label: 'Editors', slug: 'docs/editors' },
            { label: 'VS Code', slug: 'docs/editors/vscode' },
            { label: 'Zed', slug: 'docs/editors/zed' },
            { label: 'Neovim', slug: 'docs/editors/nvim-dap' },
          ],
        },
        {
          label: 'Reference',
          items: [
            { label: 'Commands and flags', slug: 'docs/cli' },
            { label: 'Configuration', slug: 'docs/configuration' },
            { label: 'Error codes', slug: 'docs/error-codes' },
            { label: 'What v0.1 promises', slug: 'docs/contract' },
            { label: 'Known issues', slug: 'docs/known-issues' },
            { label: 'Platform support', slug: 'docs/platforms' },
            { label: 'Common questions', slug: 'docs/faq' },
            { label: 'Roadmap', slug: 'docs/roadmap' },
          ],
        },
        {
          label: 'How Ferros works',
          collapsed: true,
          items: [
            { label: 'Architecture', slug: 'docs/architecture' },
            { label: 'Object files and DWARF', slug: 'docs/object-files' },
            { label: 'Unwinding', slug: 'docs/unwinding' },
          ],
        },
      ],
      expressiveCode: {
        themes: [codeTheme('dark'), codeTheme('light')],
        shiki: { langs: [transcriptLanguage] },
        useStarlightUiThemeColors: false,
        styleOverrides: {
          borderRadius: '6px',
          borderWidth: '1px',
          borderColor: 'var(--rule)',
          codeFontFamily: 'var(--__sl-font-mono)',
          codeFontSize: '0.8125rem',
          codeLineHeight: '1.7',
          codePaddingBlock: '0.9rem',
          codePaddingInline: '1.1rem',
          codeBackground: 'var(--code-bg)',
          uiFontFamily: 'var(--__sl-font)',
          uiFontSize: '0.75rem',
          focusBorder: 'var(--accent)',
          scrollbarThumbColor: 'var(--rule)',
          scrollbarThumbHoverColor: 'var(--dim)',
          frames: {
            shadowColor: 'transparent',
            frameBoxShadowCssValue: 'none',
            editorBackground: 'var(--code-bg)',
            editorTabBarBackground: 'var(--surface)',
            editorActiveTabBackground: 'var(--code-bg)',
            editorActiveTabForeground: 'var(--dim)',
            editorActiveTabBorderColor: 'transparent',
            editorActiveTabIndicatorTopColor: 'transparent',
            editorActiveTabIndicatorBottomColor: 'transparent',
            editorTabBarBorderBottomColor: 'var(--rule)',
            terminalBackground: 'var(--code-bg)',
            terminalTitlebarBackground: 'var(--surface)',
            terminalTitlebarForeground: 'var(--dim)',
            terminalTitlebarBorderBottomColor: 'var(--rule)',
            // No window dots: a code block is not a window.
            terminalTitlebarDotsForeground: 'transparent',
            inlineButtonBackground: 'var(--dim)',
            inlineButtonForeground: 'var(--ink)',
            inlineButtonBorder: 'var(--rule)',
            tooltipSuccessBackground: 'var(--accent-fill)',
            tooltipSuccessForeground: '#ffffff',
          },
        },
      },
      head: [
        {
          tag: 'link',
          attrs: {
            rel: 'alternate',
            type: 'application/rss+xml',
            title: 'Ferros Blog',
            href: '/blog/rss.xml',
          },
        },
        {
          tag: 'meta',
          attrs: { property: 'og:image', content: shareImage },
        },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1280' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '640' } },
        { tag: 'meta', attrs: { property: 'og:image:alt', content: shareImageAlt } },
        { tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
        {
          tag: 'meta',
          attrs: { name: 'twitter:image', content: shareImage },
        },
      ],
    }),
    sitemap(),
  ],
});
