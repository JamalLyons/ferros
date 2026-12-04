# Ferros website

The public site for Ferros: a custom landing page at `/` and Starlight docs at `/docs`. One Astro project, built to static HTML and deployed to [GitHub Pages](https://docs.github.com/en/pages) at `ferros.jamallyons.com`.

This directory replaces the old Vite landing page. It stays outside the Cargo workspace. pnpm is the package manager (`pnpm-lock.yaml`); the repo already used it for the previous site.

## Scripts

From `website/`:

| Script | What it does |
| --- | --- |
| `pnpm dev` | Sync the walkthrough, then Astro dev server |
| `pnpm build` | Sync the walkthrough, then static build into `dist/` |
| `pnpm preview` | Serve `dist/` locally |
| `pnpm check` | Fail if the walkthrough page drifted from `docs/walkthrough.md` |
| `pnpm sync-docs` | Regenerate the walkthrough page |

`just website-dev`, `just website-build`, `just website-preview`, and `just website-check` run the same commands from the repository root. pnpm has to be on `PATH`.

`pnpm preview` serves the built `dist/` the way GitHub Pages will. Check a change there before pushing: pull requests get a build check but no preview deployment.

## Layout

```
website/
  astro.config.mjs          # Starlight, sitemap
  src/pages/index.astro     # Landing page. Not a Starlight page.
  src/data/landing.ts       # Landing copy: comparison table, testimonials (mock, #508), FAQ
  src/data/compare-sources.md # Internal: a source for every comparison cell (not published)
  src/data/tests.ts         # Counts #[test]s in ../crates at build time for the test chart
  src/content/docs/docs/    # Docs. URLs are /docs/...
  scripts/sync-docs.mjs     # Copies docs/walkthrough.md into the site
```

The docs are whatever is deployed from `trunk`.

Canonical docs stay in the repository. The walkthrough page is generated from `docs/walkthrough.md`. Architecture, the roadmap, the CLI, and signing are written for the site and link back to `docs/architecture.md`, `ROADMAP.md`, `crates/ferros/README.md`, and `CONTRIBUTING.md`. Edit those files when the facts change, then update the site page that summarizes them. For the walkthrough, edit the repository file and run `pnpm sync-docs`.

## Versions

There is no version menu. Ferros has no tagged release (every crate is `0.0.0`), so the docs track `trunk` and nothing else.

Releases will use semver (`0.1.0`, `0.2.0`, ...), not calendar versions. When the first release is tagged, add [`starlight-versions`](https://github.com/HiDeoo/starlight-versions) and archive the docs at that commit with a numbered slug such as `0.1` (label `v0.1`). Do not archive a snapshot for a commit that is not a release.

## Deploy

`.github/workflows/website.yml` builds the site and deploys it to GitHub Pages. It uses the Pages artifact flow (`actions/upload-pages-artifact` and `actions/deploy-pages`), not a `gh-pages` branch.

- **Pull requests** that touch `website/`, `docs/walkthrough.md` or the workflow run `pnpm check` and `pnpm build`. Nothing is deployed.
- **Pushes to `trunk`** with those paths build the site, upload `dist/` as the Pages artifact, and deploy it to the `github-pages` environment. Deploys run one at a time; a newer push waits for the running one.
- **Run workflow** on the Actions tab (`workflow_dispatch`) redeploys `trunk` by hand.

Node comes from `website/.nvmrc` (26) and pnpm from `packageManager` in `package.json`. Nothing deploys from a local machine, and no tokens are stored: the deploy job uses the workflow's OIDC token (`id-token: write`, `pages: write`).

The site is served from the domain root, so `astro.config.mjs` sets `site` and no `base`. Do not add a `base` while the custom domain is in place; every link assumes `/`.

### One-time setup

In the repository settings, after this workflow is on `trunk`:

1. **Settings → Pages → Build and deployment → Source:** choose **GitHub Actions**.
2. **DNS:** add `ferros CNAME jamallyons.github.io` at the DNS provider for `jamallyons.com`.
3. **Settings → Pages → Custom domain:** enter `ferros.jamallyons.com` and save. GitHub checks the DNS record and issues a certificate. When it is ready, tick **Enforce HTTPS**. Set the domain here, not with a `CNAME` file: Actions deploys ignore that file.
4. Optional, recommended: verify `jamallyons.com` under your account's **Settings → Pages**, so no other account can claim the subdomain.

### Retire the old hosts

Do this after the first Pages deploy serves the site:

1. **Vercel:** remove `ferros.jamallyons.com` from the `ferros` project, then disconnect or delete the project so it stops building pull requests.
2. **Cloudflare:** disconnect Workers Builds from this repository (Workers & Pages → `ferros` → Settings → Build), or delete the `ferros` Worker, so pushes stop triggering a Cloudflare build.
