# Ferros website

The public site for Ferros: a custom landing page at `/`, a blog at `/blog` (with RSS at `/blog/rss.xml`), and Starlight docs at `/docs`. One Astro project, built to static HTML and deployed to [GitHub Pages](https://docs.github.com/en/pages) at `ferros.jamallyons.com`.

It stays outside the Cargo workspace. pnpm is the package manager (`pnpm-lock.yaml`).

## Scripts

From `website/`:

| Script | What it does |
| --- | --- |
| `pnpm dev` | Astro dev server |
| `pnpm build` | Static build into `dist/` |
| `pnpm preview` | Serve `dist/` locally |
| `pnpm check` | Run `astro sync`, TypeScript typechecking (`tsc --noEmit`), and `scripts/gen-llms.mjs --check` (every `llms.txt` link resolves) |

`just website-dev`, `just website-build`, `just website-preview`, and `just website-check` run the same commands from the repository root (`pnpm` has to be on `PATH`). Run `just gen-docs` to regenerate the code-derived workspace crate map in `docs/guide/architecture.md` and CLI/REPL tables in `docs/guide/cli.md`.

`pnpm preview` serves the built `dist/` the way GitHub Pages will. Check a change there before pushing: pull requests get a build check but no preview deployment.

## Layout

```text
docs/guide/                   # Canonical published docs (loaded directly by Starlight at /docs/...)
website/
  astro.config.mjs            # Starlight, sitemap, sidebar
  src/content.config.ts       # Loads ../docs/guide and ./src/content/blog via Astro's glob loader
  src/content/blog/           # Blog posts (.md/.mdx); _template.md and _topics.md are ignored by the loader
  src/lib/blog.ts             # Blog collection filtering (hides draft: true in prod) and formatting
  src/pages/index.astro       # Landing page. Not a Starlight page.
  src/pages/blog/             # /blog/, /blog/<slug>/, and /blog/rss.xml
  src/data/landing.ts         # Landing copy: comparison table, testimonials (approved only), FAQ
  src/data/compare-sources.md # Internal: a source for every comparison cell (not published)
  src/data/tests.ts           # Counts #[test]s in ../crates at build time for the test chart
  public/llms.txt             # Hand-written index for LLM tools (llmstxt.org)
  public/social-preview.png   # Link-preview image (og:image); a copy of assets/social-preview/social-preview.png
  public/demo.webm, demo-poster.jpg # TUI demo video and poster; refresh with tools/demo/README.md
  public/llms-full.txt        # Generated, gitignored: every guide page as markdown
scripts/gen-llms.mjs          # Writes llms-full.txt and checks every llms.txt link
```

`pnpm dev` and `pnpm build` run `scripts/gen-llms.mjs` first, so `llms-full.txt` always matches `docs/guide/`; never edit it by hand. `pnpm check` fails if a link in `llms.txt` names a guide page, public file, or repository file that does not exist. When you add a guide page an agent needs, add it to `llms.txt` too.

The docs are whatever is deployed from `trunk`.

`docs/guide/` is the single canonical source of truth for user and public architecture documentation. Starlight loads those files directly via `website/src/content.config.ts` with no copy or sync script. Internal engineering docs (`docs/adr/`, `docs/design/`, `docs/reviews/`) stay outside `docs/guide/` and are not published to the website.

## Blog

Posts live in `website/src/content/blog/` as Markdown or MDX files and are served at `/blog/<slug>/` with a list at `/blog/` and an RSS 2.0 feed at `/blog/rss.xml`. Files starting with `_` (`_template.md`, `_topics.md`) are skipped by the content loader. With no published posts, `/blog/` shows an empty-state message and `/blog/rss.xml` is a valid feed with no items.

- **Drafts:** Set `draft: true` in frontmatter until Jamal has rewritten and approved the final text. Production builds (`pnpm build`) exclude `draft: true` posts from `/blog/`, `/blog/<slug>/`, and `/blog/rss.xml`, so unapproved drafts are never deployed on pushes to `trunk`. Preview drafts locally with `pnpm dev` or `SHOW_DRAFTS=1 pnpm build && pnpm preview`.
- **New posts:** Copy `website/src/content/blog/_template.md` and check `website/src/content/blog/_topics.md` for planned topics. The first real `.md` or `.mdx` file in that directory (no leading underscore) is enough for `/blog/`, `/blog/<slug>/`, and RSS to pick it up.
- **Release posts:** Credit contributors in the `contributors` frontmatter array (`name`, optional `url`) so the post renders the Contributors section.

## Testimonials

The landing page shows only real quotes. A quote goes on the site only after both:

1. The person consented to show it, with the name and role used. The [testimonial issue form](../.github/ISSUE_TEMPLATE/testimonial.yml) has a required consent checkbox; a quote from anywhere else (Discord #showcase, email) needs the same consent in writing.
2. Jamal approved it.

Then add it to `testimonials` in `src/data/landing.ts`, with `source` linking to the consent. Never invent a quote or a name, even as a layout placeholder. With no approved quotes, the homepage omits the Testimonials section. The footer still links the form ("Add a testimonial"). If someone withdraws consent, remove their quote.

## Versions

There is no version menu. Releases use semver tags (the first is the `0.1.0-beta.1` pre-release), but the docs track `trunk` and nothing else; a per-release docs selector is tracked in #504.

When versioned docs land, add [`starlight-versions`](https://github.com/HiDeoo/starlight-versions) and archive the docs at a stable release commit with a numbered slug such as `0.1` (label `v0.1`). Do not archive a snapshot for a commit that is not a release.

## Deploy

`.github/workflows/website.yml` builds the site and deploys it to GitHub Pages. It uses the Pages artifact flow (`actions/upload-pages-artifact` and `actions/deploy-pages`), not a `gh-pages` branch.

- **Pull requests** that touch `website/`, `docs/guide/`, `Cargo.toml`, or the workflow run `pnpm check` and `pnpm build`. Nothing is deployed.
- **Pushes to `trunk`** with those paths build the site, upload `dist/` as the Pages artifact, and deploy it to the `github-pages` environment. Deploys run one at a time; a newer push waits for the running one.
- **Run workflow** on the Actions tab (`workflow_dispatch`) redeploys `trunk` by hand.

Node comes from `website/.nvmrc` (26) and pnpm from `packageManager` in `package.json`. Nothing deploys from a local machine, and no tokens are stored: the deploy job uses the workflow's OIDC token (`id-token: write`, `pages: write`).

The site is served from the domain root, so `astro.config.mjs` sets `site` and no `base`. Do not add a `base` while the custom domain is in place; every link assumes `/`.
