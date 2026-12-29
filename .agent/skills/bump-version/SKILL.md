---
name: bump-version
description: >-
  Bumps workspace crate versions, writes user-facing CHANGELOG.md release notes
  in Simplified Technical English (ASD-STE100), and updates AUTHORS for external
  contributors. Use when the user asks to bump the version or prepare a release
  (for example, /bump-version v1.0.0). Don't use for git commits or tags unless
  explicitly requested.
---

# Bump Version Skill

## 1. Verify the New Version

Check that the user provided a valid semantic version (strip any leading `v`,
such as `v1.0.0` -> `1.0.0`). If the user omitted the version, ask for
clarification first.

## 2. Update Cargo.toml, Cargo.lock, Copyright Year & ROADMAP.md

Update the `version` field in all four publishable workspace manifests:

- Root `Cargo.toml`:
  - Update `[package].version`.
  - Update `regenerator2000-core` and `regenerator2000-tui` in `[dependencies]`.
  - Update `regenerator2000-unpacker` in `[dev-dependencies]`.
- `crates/regenerator2000-unpacker/Cargo.toml`:
  - Update `[package].version`.
- `crates/regenerator2000-core/Cargo.toml`:
  - Update `[package].version`.
  - Update `regenerator2000-unpacker` in `[dependencies]`.
- `crates/regenerator2000-tui/Cargo.toml`:
  - Update `[package].version`.
  - Update `regenerator2000-core` and `regenerator2000-unpacker` in `[dependencies]`.

Run `cargo check --workspace --all-features` so `Cargo.lock` updates to the new version.

Check copyright year and roadmap metadata:

- `crates/regenerator2000-tui/src/ui/dialog_about.rs`: update the copyright year
  (for example, `(c) Ricardo Quesada YYYY`) if the release year changed.
- `mkdocs.yml`: update the year in `copyright:` if the release year changed.
- `ROADMAP.md`: update the current release stage header and release checklist
  items if the release transitions a milestone (for example, `v1.0.0-rc2` ->
  `v1.0.0`).

## 3. Review Recent Changes & Track Feature Lifecycle

List all commits since the previous release tag in chronological order so you
can trace when each feature first appeared:

```bash
git log --reverse $(git describe --tags --abbrev=0)..HEAD --format='=== %h %aN <%aE> %s ===%n%b'
```

Track every feature across the release cycle before drafting `CHANGELOG.md`:

1. **List new features added in this cycle**: Record each feature introduced
   after the previous release tag.
2. **Classify every fix against the previous release**:
   - **Fixed bug existed in the previous release tag**: Keep it under
     `### Fixes`.
   - **Fixed bug belongs to a feature added in this same cycle**: Do **not**
     list it under `### Fixes`. Users never shipped the unreleased code, so
     mentioning fixes to brand-new features adds noise. Fold any extra
     capability into the feature's `### Features` bullet instead.
3. **Group by user impact**: Consolidate related commits into clear
   user-facing bullets rather than writing one bullet per commit.

## 4. Update CHANGELOG.md (User-Facing "What" + ASD-STE100)

Insert `## [x.y.z] - YYYY-MM-DD` (with the current date) above the previous
release header in `CHANGELOG.md`. Group entries under `### Features`,
`### Fixes`, `### Performance`, or `### Documentation`.

Apply the `asd-ste100` skill (when available) and enforce both rules below:

1. **Focus on "What", Not "How"**: `CHANGELOG.md` serves users of Regenerator
   2000, not maintainers who read `git log`. State user-visible capabilities,
   supported formats or protocols, UI behavior, keyboard shortcuts, MCP tools,
   and fixed symptoms. Omit internal Rust struct names, helper functions,
   module paths, and implementation mechanics.
2. **Use ASD-STE100 Simplified Technical English**:
   - Start entries with active imperative verbs (`Support`, `Add`, `Sync`,
     `Fix`, `Keep`).
   - Keep sentences short (`<= 20` words for actions, `<= 25` words for
     descriptions), with one main idea per sentence.
   - Use simple tenses only. Avoid `-ing` participles, passive voice, phrasal
     verbs (`fall back`, `spin up`), prose semicolons, and filler adjectives
     (`comprehensive`, `seamless`, `robust`).

### Example

- **Avoid ("how" + internal symbols)**:
  `Add startup probing in terminal_graphics with Iterm2CellProtocol Retina 2x
  OSC 1337 PNGs and KittyDoubleBufferProtocol ID flips.`
- **Prefer ("what" + ASD-STE100)**:
  `Support Kitty, iTerm2, and Sixel terminal graphics so the About dialog and
  Bitmap pane display high-resolution images.`

## 5. Update AUTHORS (External Contributors)

Check all commit authors and `Co-authored-by:` trailers since the previous
release tag:

```bash
git log $(git describe --tags --abbrev=0)..HEAD --format='%aN <%aE>' | sort -u
git log $(git describe --tags --abbrev=0)..HEAD --format='%(trailers:key=Co-authored-by,valueonly)' | sort -u
```

- Ignore the main author (**Ricardo Quesada**, across any email address such as
  `ricardoquesada@gmail.com` or `ricardoq@google.com`) and automated bots (for
  example, `Claude`, `dependabot`, or `github-actions`).
- If no other human contributors committed since the previous tag, leave
  `AUTHORS` unchanged.
- If external contributors exist, add any new contributors (or new major
  contributions for existing ones) under `Contributors:` in `AUTHORS`, matching
  the existing format:

```text
Contributor Name <contact-or-url>
 * Brief summary of contribution
```

## 6. Update Version Snippets & Regenerate Examples

- Check `crates/regenerator2000-unpacker/README.md` and `docs/unpacker.md` and
  update their dependency version snippet if the major/minor version changed.
- Re-run `./tools/export_to_html.sh` after bumping versions so
  `docs/examples/*.html` reflects the new release version.

## 7. Verify and Notify User

1. Verify that no previous version strings remain in `Cargo.toml` or
   `Cargo.lock`, and that all publishable workspace crates and internal
   dependency requirements match the new version.
2. Check that `CHANGELOG.md` contains no `### Fixes` entries for features
   introduced in this same release cycle, and check `AUTHORS` when external
   contributors exist.
3. Check `mkdocs.yml`, `crates/regenerator2000-tui/src/ui/dialog_about.rs`, and
   `ROADMAP.md` for stale version or copyright strings.
4. Summarize the updated files, and do not commit or tag unless asked.
