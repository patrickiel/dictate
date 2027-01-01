---
name: release
description: Release a new version of Dictate - version, notes and tag; GitHub Actions then builds it for Ubuntu and Windows and publishes it. Only when the user types /release.
disable-model-invocation: true
argument-hint: "[patch | minor | major | 1.2.3]"
---

# Releasing Dictate

Arguments: `$ARGUMENTS`. A pushed tag `vX.Y.Z` starts `.github/workflows/build.yml`, which tests, builds both
platforms and publishes the release. The tag's message has the notes. Build and upload nothing by hand.

Stop and tell the user at the first thing that is wrong. Do not work around it.

1. **Check**: `git fetch origin --tags`. On `main`, working tree clean, not behind `origin/main`.
2. **Version**: use the one given. Otherwise raise the higher of the newest `v*` tag and `.build-version` (the counter
   of local builds; may be missing) by the given step, patch if there is none. It must be higher than both.
3. **Notes**: read `git log <newest tag>..HEAD`, and the diff where a message is unclear. If that tag is not in the
   history of `HEAD`, take the commits after the tag's date. Write a few bullets in plain words for the people who use
   Dictate: what is new, what is fixed, what they must do. Leave out refactors, tests and CI. Never credit Claude.
4. **Ask once**: show the version, the notes and the commits that will be pushed, and ask whether to release. Nothing
   has left the computer or changed up to here.
5. **On a yes**
   - Only if major or minor differ from `version` in `Cargo.toml`: set it to `X.Y.0` there, run
     `cargo update --workspace --offline`, and commit both files as `chore: release vX.Y.Z`.
   - Write the notes to a temporary file: the line `Dictate X.Y.Z`, an empty line, the bullets. Then
     `git tag -a vX.Y.Z --cleanup=whitespace -F <file>` and `git push --atomic origin main vX.Y.Z`.
   - `echo X.Y.Z > .build-version`, so that later local builds count on from here.
6. **Follow the run** in the background: find it with `gh run list --workflow build.yml --branch vX.Y.Z`, then
   `gh run watch <id> --exit-status`. Report the link of the release (`gh release view vX.Y.Z`) and its files: a `.deb`,
   a `.tar.gz`, a `Setup.exe` and a `Portable.zip`.
   If it failed, show the failing step (`gh run view <id> --log-failed`). A network failure can be repeated with
   `gh run rerun <id> --failed`. Anything else needs a fix and a new version: never move or reuse a pushed tag.
