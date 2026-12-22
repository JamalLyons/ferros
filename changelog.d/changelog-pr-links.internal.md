---
pr: 1381
part-of: 1123
---
`just changelog` links each entry to the pull request that merged it, also when the branch had commits after the fragment's; it used to link the issue number from the commit subject. An issue number is no longer accepted as the pull request, and `release` names every entry it found none for. `just changelog verify` compares every link with GitHub before a release.
