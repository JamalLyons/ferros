---
title: 'Post title'
description: 'One-sentence summary shown on /blog, in RSS, and in link previews.'
pubDate: 2027-01-01
# updatedDate: 2027-01-15
author: 'Jamal Lyons'
tags: ['deep-dive']
draft: true
# For release posts, credit every contributor here. The template renders a Contributors section.
# contributors:
#   - name: '@handle'
#     url: 'https://github.com/handle'
---

<!--
First-post template. Copy this file to `website/src/content/blog/<slug>.md` (no leading underscore).
Keep `draft: true` until Jamal has rewritten and approved the final text.

Preview drafts locally:
  cd website && pnpm dev
  SHOW_DRAFTS=1 pnpm build && pnpm preview

Publish:
  1. Verify every claim against the current code and docs.
  2. Set `pubDate` to the publish date and flip `draft: false`.
  3. Push to `trunk` (GitHub Actions builds and deploys automatically).
-->

Opening paragraph: name the concrete problem, what Ferros does, and why it matters.

## Background

Explain the constraint or mechanism before showing code or commands. Link the relevant guide pages
(for example, [Processes and sessions](/docs/processes/) or [Architecture](/docs/architecture/)).

## How Ferros does it

Walk through the real implementation, citing crate and module paths where helpful. Keep code blocks
short and faithful to the repository.

```rust
// Example snippet
```

## Trade-offs and edge cases

Cover the subtle failure modes that forced the design — the details a reader would otherwise hit
only by building it themselves.

## Try it

Point readers at the [install guide](/docs/installation/) and the relevant docs page.
