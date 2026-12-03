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
| `pnpm run deploy` | Build, then `wrangler deploy`. Optional local deploy |
| `pnpm check` | Fail if the walkthrough page drifted from `docs/walkthrough.md` |
| `pnpm sync-docs` | Regenerate the walkthrough page |

`just website-dev`, `just website-build`, `just website-preview`, and `just website-check` run the same commands from the repository root. pnpm has to be on `PATH`.

`pnpm exec wrangler dev` (after a build) serves the Worker asset bundle the way Cloudflare will. `pnpm preview` is the plain static server.

## Layout

```
website/
  astro.config.mjs          # Starlight, sitemap
  wrangler.jsonc            # Worker name `ferros`, static assets from dist/
  src/pages/index.astro     # Landing page. Not a Starlight page.
  src/content/docs/docs/    # Docs. URLs are /docs/...
  scripts/sync-docs.mjs     # Copies docs/walkthrough.md into the site
```

The docs are whatever is deployed from `trunk`.

Canonical docs stay in the repository. The walkthrough page is generated from `docs/walkthrough.md`. Architecture, the roadmap, the CLI, and signing are written for the site and link back to `docs/architecture.md`, `ROADMAP.md`, `crates/ferros/README.md`, and `CONTRIBUTING.md`. Edit those files when the facts change, then update the site page that summarizes them. For the walkthrough, edit the repository file and run `pnpm sync-docs`.

## Versions

There is no version menu. Ferros has no tagged release (every crate is `0.0.0`), so the docs track `trunk` and nothing else.

Releases will use semver (`0.1.0`, `0.2.0`, ...), not calendar versions. When the first release is tagged, add [`starlight-versions`](https://github.com/HiDeoo/starlight-versions) and archive the docs at that commit with a numbered slug such as `0.1` (label `v0.1`). Do not archive a snapshot for a commit that is not a release.

## Deploy

Pushes to `trunk` deploy through Cloudflare Workers Builds, which is already connected to this repository for the `ferros` Worker. There is no GitHub Actions deploy job. `.github/workflows/website.yml` only checks that the site builds.

`wrangler.jsonc` names the Worker `ferros` and serves `./dist`, which is the Astro output. There is no Worker script and no SSR adapter. Workers Builds does not read a `build.command` from that file, so the dashboard build command is what compiles the site.

Confirm these settings under Workers & Pages → `ferros` → Settings → Build. They are stored in Workers Builds, not in the repo:

| Setting | Value |
| --- | --- |
| Production branch | `trunk`. The dashboard default is `main`. |
| Root directory | `website` |
| Build command | `pnpm build` |
| Deploy command | `npx wrangler deploy` |
| Node.js | `26`, from `website/.nvmrc`. That overrides the build image default, which is currently 24. `NODE_VERSION=26` under Build variables and secrets is the same pin. |
| pnpm | `10.33.4`, from `packageManager` in `website/package.json`. The `pnpm-lock.yaml` selects pnpm for the install Workers Builds runs before the build command. |

Leave the deploy command as `npx wrangler deploy`. `pnpm run deploy` also runs `astro build`, and Workers Builds would compile the site twice. The install step is automatic; the build command does not need `pnpm install`.

Build watch paths default to the whole repository. Keep that, or include both `website/*` and `docs/walkthrough.md`. The walkthrough page is generated from `docs/walkthrough.md`, which sits outside `website/`.

### Manual deploy

`pnpm deploy` is pnpm's workspace command, so the script is `pnpm run deploy`. It builds `dist/` and runs `wrangler deploy`. Wrangler uses the Cloudflare credentials on the machine. This repo does not store them.

```bash
cd website
pnpm run deploy
```

`pnpm exec wrangler deploy --dry-run` reads `dist/` and prints the asset upload without contacting the API.

### Cut over ferros.jamallyons.com

The live site is still the Vercel project `ferros` (root directory `website`). Vercel preview checks on pull requests come from that GitHub app. This change does not remove the Vercel project. After the Worker deploy looks right:

1. In the Cloudflare dashboard, attach `ferros.jamallyons.com` to the `ferros` Worker (Workers & Pages → ferros → Settings → Domains & Routes), or add a route once you have the zone id. Workers.dev (`ferros.<subdomain>.workers.dev`) is available as soon as `wrangler deploy` succeeds.
2. Point the domain's DNS at Cloudflare if it is not already, and remove the domain from the Vercel project so Vercel stops answering it.
3. Disconnect or pause the Vercel project when you no longer want preview deployments of `website/`. Until then, Vercel will also try to build this Astro app, because the project root is still `website/`.
