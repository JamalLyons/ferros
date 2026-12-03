# Ferros website

The public site for Ferros: a custom landing page at `/` and Starlight docs at `/docs`. One Astro project, built to static HTML and deployed as [Workers static assets](https://developers.cloudflare.com/workers/static-assets/) on the existing Cloudflare Worker named `ferros`.

This directory replaces the old Vite landing page. It stays outside the Cargo workspace. pnpm is the package manager (`pnpm-lock.yaml`); the repo already used it for the previous site.

## Scripts

From `website/`:

| Script | What it does |
| --- | --- |
| `pnpm dev` | Sync the walkthrough, then Astro dev server |
| `pnpm build` | Sync the walkthrough, then static build into `dist/` |
| `pnpm preview` | Serve `dist/` locally |
| `pnpm deploy` | Build, then `wrangler deploy` |
| `pnpm check` | Fail if the walkthrough page drifted from `docs/walkthrough.md` |
| `pnpm sync-docs` | Regenerate the walkthrough page |

`just website-dev`, `just website-build`, `just website-preview`, and `just website-check` run the same commands from the repository root. pnpm has to be on `PATH`.

`pnpm exec wrangler dev` (after a build) serves the Worker asset bundle the way Cloudflare will. `pnpm preview` is the plain static server.

## Layout

```
website/
  astro.config.mjs          # Starlight, starlight-versions, sitemap
  wrangler.jsonc            # Worker name `ferros`, static assets from dist/
  src/pages/index.astro     # Landing page. Not a Starlight page.
  src/content/docs/docs/    # Latest docs. URLs are /docs/...
  src/content/docs/<slug>/  # Archived docs snapshot. Created by the plugin.
  scripts/sync-docs.mjs     # Copies docs/walkthrough.md into the site
```

Latest is whatever is deployed from `trunk`, aside from the archived snapshot directories. There is no separate "latest" folder.

Canonical docs stay in the repository. The walkthrough page is generated from `docs/walkthrough.md`. Architecture, the roadmap, the CLI, and signing are written for the site and link back to `docs/architecture.md`, `ROADMAP.md`, `crates/ferros/README.md`, and `CONTRIBUTING.md`. Edit those files when the facts change, then update the site page that summarizes them. For the walkthrough, edit the repository file and run `pnpm sync-docs`.

## Versions

`starlight-versions` (HiDeoo) adds the version menu. The current label is **Latest**. Ferros is pre-1.0, so there is no release version. `2026-12-03` is a snapshot of the docs from when this site was added, so the menu has a real archived copy. It is not a release and its pages are not a second product version. Its getting-started page says it is that snapshot. The plugin copies Latest verbatim, so recreating the directory would need that sentence updated again. Delete the directory and its config entry once a real release snapshot replaces it, if you do not want it in the menu.

### Snapshot a version at release time

Do this when a release is cut, from a commit that matches the release. Do not invent a slug for a release that has not been tagged.

1. In `website/astro.config.mjs`, add the new version at the top of `versions`:

   ```js
   versions: [
     { slug: '0.1', label: '0.1' },
     { slug: '2026-12-03', label: '2026-12-03' },
   ],
   ```

   The slug is the URL prefix (`/0.1/docs/...`). One new slug per run. The plugin refuses two new directories at once.

2. From `website/`, run `pnpm dev` and stop it after it logs `Created new version '0.1'.` The same copy runs on `pnpm build`. The plugin writes `src/content/docs/0.1/` (pages, and the sidebar it archived). It does not modify Latest.

3. Commit the new directory and the config change. Latest (`src/content/docs/docs/`) keeps tracking `trunk`. The archived directory stays as it was at the snapshot.

4. Deploy. A push to `trunk` runs the workflow below when the Cloudflare secrets exist, or run `pnpm deploy` locally.

## Deploy

The Worker already exists. `wrangler.jsonc` sets `name` to `ferros` and `account_id` to the production account. There is no Worker script and no SSR adapter. `pnpm deploy` builds `dist/` and uploads it with `wrangler deploy`.

You need a Cloudflare API token that can edit this Worker, and the account id. Wrangler reads `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` from the environment. This repo does not contain the token.

```bash
cd website
export CLOUDFLARE_API_TOKEN=...
export CLOUDFLARE_ACCOUNT_ID=05bf3277d1ecd07960d2c8049a0ad5c5
pnpm deploy
```

`pnpm exec wrangler deploy --dry-run` reads `dist/` and prints the asset upload without contacting the API. A real deploy needs the token.

GitHub Actions (`.github/workflows/website.yml`) builds the site on pull requests that touch it, and on every push to `trunk`. The trunk job deploys only when both `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` are set as repository secrets. If either is missing, the job logs that and exits successfully.

### Cut over ferros.jamallyons.com

The live site is still the Vercel project `ferros` (root directory `website`). Vercel preview checks on pull requests come from that GitHub app. This change does not remove the Vercel project. After the Worker deploy looks right:

1. In the Cloudflare dashboard, attach `ferros.jamallyons.com` to the `ferros` Worker (Workers & Pages → ferros → Settings → Domains & Routes), or add a route once you have the zone id. Workers.dev (`ferros.<subdomain>.workers.dev`) is available as soon as `wrangler deploy` succeeds.
2. Point the domain's DNS at Cloudflare if it is not already, and remove the domain from the Vercel project so Vercel stops answering it.
3. Disconnect or pause the Vercel project when you no longer want preview deployments of `website/`. Until then, Vercel will also try to build this Astro app, because the project root is still `website/`.
