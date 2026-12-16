# Homebrew Packaging

[`ferros.rb`](./ferros.rb) is the source of truth for the `jamallyons/tap/ferros` Homebrew formula.

## How syncing works

[`.github/workflows/homebrew-tap.yml`](../../.github/workflows/homebrew-tap.yml) mirrors this formula to `Formula/ferros.rb` in `JamalLyons/homebrew-tap`:

- **On a published GitHub Release** (or manual `workflow_dispatch` with a `tag` input): downloads the release tag's source tarball, computes its SHA-256, updates `url` and `sha256` via [`scripts/update-homebrew-formula.sh`](../../scripts/update-homebrew-formula.sh), and commits the updated `Formula/ferros.rb` to `JamalLyons/homebrew-tap`.
- **On a push to `trunk` touching `packaging/homebrew/ferros.rb`** (or manual `workflow_dispatch` without `tag`): syncs formula changes (`install`, `caveats`, `test`, dependencies) while preserving the tap's currently published `url` and `sha256`, so `trunk` edits never downgrade a published release.

## One-time repository secret

The sync workflow requires a `HOMEBREW_TAP_TOKEN` repository secret in `JamalLyons/ferros`:

1. Create a fine-grained Personal Access Token scoped to `JamalLyons/homebrew-tap` with **Contents: Read and write**.
2. Add it to `JamalLyons/ferros` under **Settings -> Secrets and variables -> Actions -> New repository secret** as `HOMEBREW_TAP_TOKEN`.

## Testing locally

```sh
brew install --build-from-source ./packaging/homebrew/ferros.rb
brew test ./packaging/homebrew/ferros.rb
brew audit --strict ./packaging/homebrew/ferros.rb
```
