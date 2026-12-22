import { fileURLToPath } from 'node:url';
import sitemap from '@astrojs/sitemap';
import starlight from '@astrojs/starlight';
import { defineConfig, fontProviders } from 'astro/config';
import { themeDir, themeTokens } from './theme.mjs';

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
      description: 'A debugger for Rust, written in Rust, from the syscall up.',
      logo: {
        src: './src/assets/ferros-logo-128.png',
        alt: '',
      },
      favicon: '/favicon-48.png',
      customCss: ['./src/styles/starlight.css'],
      components: {
        MarkdownContent: './src/components/MarkdownContent.astro',
      },
      social: [
        { icon: 'github', label: 'GitHub', href: 'https://github.com/JamalLyons/ferros' },
        { icon: 'x.com', label: 'X', href: 'https://x.com/ferros_rs' },
        { icon: 'discord', label: 'Discord', href: 'https://discord.gg/THJnqmUSuC' },
      ],
      editLink: {
        // Starlight resolves `new URL(baseUrl + entry.filePath)` where `entry.filePath` is
        // `../docs/guide/...` relative to `website/`, yielding `/edit/trunk/docs/guide/...`.
        baseUrl: 'https://github.com/JamalLyons/ferros/edit/trunk/website/',
      },
      sidebar: [
        {
          label: 'Start',
          items: [
            { label: 'Introduction', slug: 'docs' },
            { label: 'Install and build', slug: 'docs/installation' },
            { label: 'Signing and permissions', slug: 'docs/signing' },
            { label: 'Walkthrough', slug: 'docs/walkthrough' },
          ],
        },
        {
          label: 'Guides',
          items: [
            { label: 'Breakpoints', slug: 'docs/breakpoints' },
            { label: 'Stepping', slug: 'docs/stepping' },
            { label: 'Inspecting values', slug: 'docs/values' },
            { label: 'Async debugging', slug: 'docs/async' },
            { label: 'Processes and sessions', slug: 'docs/processes' },
            { label: 'Terminal UI', slug: 'docs/tui' },
            { label: 'Coding agents', slug: 'docs/agents' },
          ],
        },
        {
          label: 'Editors',
          items: [
            { label: 'Overview', slug: 'docs/editors' },
            { label: 'VS Code', slug: 'docs/editors/vscode' },
            { label: 'Zed', slug: 'docs/editors/zed' },
            { label: 'Neovim (nvim-dap)', slug: 'docs/editors/nvim-dap' },
          ],
        },
        {
          label: 'Reference',
          items: [
            { label: 'Command reference', slug: 'docs/cli' },
            { label: 'Configuration', slug: 'docs/configuration' },
            { label: 'Error codes', slug: 'docs/error-codes' },
            { label: 'Platform support', slug: 'docs/platforms' },
            { label: 'Known issues', slug: 'docs/known-issues' },
            { label: 'Roadmap', slug: 'docs/roadmap' },
          ],
        },
        {
          label: 'Internals',
          items: [
            { label: 'Architecture', slug: 'docs/architecture' },
            { label: 'Object files and DWARF', slug: 'docs/object-files' },
            { label: 'Unwinding', slug: 'docs/unwinding' },
          ],
        },
      ],
      expressiveCode: {
        themes: ['vitesse-dark', 'vitesse-light'],
        useStarlightUiThemeColors: false,
        styleOverrides: {
          borderRadius: '6px',
          borderWidth: '1px',
          borderColor: 'var(--ferros-rule)',
          codeFontFamily: 'var(--__sl-font-mono)',
          codeFontSize: '0.8125rem',
          codeLineHeight: '1.7',
          codePaddingBlock: '0.9rem',
          codePaddingInline: '1.1rem',
          codeBackground: 'var(--ferros-code-bg)',
          uiFontFamily: 'var(--__sl-font)',
          uiFontSize: '0.75rem',
          focusBorder: 'var(--ferros-copper)',
          scrollbarThumbColor: 'var(--ferros-rule)',
          scrollbarThumbHoverColor: 'var(--ferros-faint)',
          frames: {
            shadowColor: 'transparent',
            frameBoxShadowCssValue: 'none',
            editorBackground: 'var(--ferros-code-bg)',
            editorTabBarBackground: 'var(--ferros-code-bar)',
            editorActiveTabBackground: 'var(--ferros-code-bg)',
            editorActiveTabForeground: 'var(--ferros-dim)',
            editorActiveTabBorderColor: 'transparent',
            editorActiveTabIndicatorTopColor: 'var(--ferros-copper)',
            editorActiveTabIndicatorBottomColor: 'transparent',
            editorTabBarBorderBottomColor: 'var(--ferros-rule)',
            terminalBackground: 'var(--ferros-code-bg)',
            terminalTitlebarBackground: 'var(--ferros-code-bar)',
            terminalTitlebarForeground: 'var(--ferros-dim)',
            terminalTitlebarBorderBottomColor: 'var(--ferros-rule)',
            terminalTitlebarDotsForeground: 'var(--ferros-rule)',
            terminalTitlebarDotsOpacity: '1',
            inlineButtonBackground: 'var(--ferros-dim)',
            inlineButtonForeground: 'var(--ferros-ink)',
            inlineButtonBorder: 'var(--ferros-rule)',
            tooltipSuccessBackground: 'var(--ferros-copper-deep)',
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
          attrs: { property: 'og:image', content: 'https://ferros.jamallyons.com/social-preview.png' },
        },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1280' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '640' } },
        { tag: 'meta', attrs: { name: 'twitter:card', content: 'summary_large_image' } },
        {
          tag: 'meta',
          attrs: { name: 'twitter:image', content: 'https://ferros.jamallyons.com/social-preview.png' },
        },
      ],
    }),
    sitemap(),
  ],
});
