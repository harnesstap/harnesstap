# Pending README text

`README.md` and the site-rendered docs describe only the latest published release. Text for behaviour that is on `main` but not yet in the latest npm release goes in this file instead. The Tag release workflow folds it into the target files (`scripts/fold-unreleased-readme.ts`) and then empties this file back to this header. Write in the present tense with no version references (version-gated notes fail the G7 guard).

Format. One level-2 section per target. The heading names where the text goes, and the first line of the body is a mode marker. Both are required; a section without a marker fails the fold and G7 with an error naming the section.

```markdown
## Install
<!-- replace -->
New text for the Install section of README.md.

## docs/cli/command-reference.md > plugin (`l`) > Important options
<!-- append -->
- `plugin list --remote` adds catalog results.
```

- Heading: `## <heading text>` targets a heading in `README.md`. `## <path>.md > <heading text>` targets another file; the path must be `README.md` or a page under `docs/`. Chain parent headings with ` > ` to disambiguate repeated headings such as `Commands` (the target must match exactly one heading). Heading text is compared exactly, including backticks.
- `<!-- replace -->` replaces the target's text (everything under the heading up to the next heading or `---` rule).
- `<!-- append -->` adds the body after the target's existing text.
- `<!-- insert-after -->` adds a whole new section after the target section ends (its subsections included). The body may contain headings, written at `###` or deeper; the fold shifts them so the shallowest becomes the target's own level.
- Only `insert-after` bodies may contain headings. Do not use level-1 or level-2 headings inside a body.

## Features
<!-- replace -->
`harnesstap` keeps assistant configuration in one place and writes the files each harness expects.

| Capability | What it does |
| --- | --- |
| **Scan & import** | Detect Claude Code, Codex, Cursor, Copilot, Goose, and other project or home layouts |
| **Canonical library** | Store imported configuration as resources in local SQLite |
| **Plugins** | Group resources into versioned plugins with dependencies and environments |
| **Profiles** | Switch a machine-wide setup (`ht profile use work` or `ht work`) |
| **Multi-harness apply** | Materialize a plugin to a project or to home paths, with environment cascade |
| **Snapshots & drift** | Snapshot tracked projects before apply, inspect drift, revert when needed |
| **Cloud catalog** | Search, pull, and publish shared plugins through HarnessTap Cloud |
| **Machine transfer** | Export the local library and harness preferences for another machine |
| **Desktop** | Browse plugins, profiles, and apply from a local app that shares the CLI library |

**45 harnesses** are registered today. Native serializers: Claude Code, Cursor, Codex, Goose, OpenCode, GitHub Copilot, Copilot CLI, Gemini CLI, Grok Build, DeepSeek Harness, Muse Code, MiniMax Code, Hermes Agent. The rest use a path-driven serializer. Full matrix: [Supported harnesses](docs/supported-harnesses.md).

## Desktop
<!-- append -->
Library lists skills found in Codync, labelled Codync. Add to profile copies the skill into the library and onto the profile you pick. HarnessTap reads Codync's skill folder and does not write it.

On macOS, Windows and the Linux AppImage, Desktop updates itself: open **Update available** and choose **Update and restart**. It installs only updates signed with the HarnessTap updater key. `.deb` and `.rpm` installs take the new package from GitHub Releases. The `ht` CLI upgrades separately, with `brew upgrade harnesstap` or npm.

