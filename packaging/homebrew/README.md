# Homebrew Packaging

[`ferros.rb`](./ferros.rb) is the source of truth for the `jamallyons/tap/ferros` Homebrew formula.

## How syncing works

[`.github/workflows/homebrew-tap.yml`](../../.github/workflows/homebrew-tap.yml) mirrors this formula to `Formula/ferros.rb` in `JamalLyons/homebrew-tap`:

- **On a published GitHub Release** (or manual `workflow_dispatch` with a `tag` input): downloads the release tag's source tarball, computes its SHA-256, resolves the tag's commit, updates `url`, `sha256` and the `FERROS_GIT_COMMIT` commit (printed by `ferros report`; the tarball carries no git metadata) via [`scripts/update-homebrew-formula.sh`](../../scripts/update-homebrew-formula.sh), and commits the updated `Formula/ferros.rb` to `JamalLyons/homebrew-tap`.
- **On a push to `trunk` touching `packaging/homebrew/ferros.rb`** (or manual `workflow_dispatch` without `tag`): syncs formula changes (`install`, `caveats`, `test`, dependencies) while preserving the tap's currently published `url`, `sha256` and commit, so `trunk` edits never downgrade a published release.

## Testing locally

```sh
brew install --build-from-source ./packaging/homebrew/ferros.rb
brew test ./packaging/homebrew/ferros.rb
brew audit --strict ./packaging/homebrew/ferros.rb
```
