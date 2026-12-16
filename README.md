<h1 align="center">Orcastrate</h1>

<p align="center">
  Manage shared GitHub Actions templates across repositories and open pull requests when workflows drift.
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="#cli-usage">CLI</a> ·
  <a href="#authentication">Authentication</a>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

<p align="center">
  <img src=".github/images/thumbnail.png" alt="Orcastrate — GitHub Actions Orchestrator for Organizations" width="800">
</p>

## How it works

```
orchestrator repo
├── orchestrator.toml          # which repos to manage
├── templates/
│   ├── rust-ci.yml            # Tera-powered workflow templates
│   ├── node-ci.yml
│   └── pr-title.yml
└── .github/workflows/
    └── sync.yml               # scheduled Action that runs orcastrate
```

Orcastrate runs as a scheduled GitHub Action in your central orchestrator repo. On each run it:

1. Reads your repo list from `orchestrator.toml`
2. Scans each repo's `.github/workflows/` for files with `@orcastrate` frontmatter
3. Renders the referenced template with the declared params
4. Compares the rendered output against the current file
5. Opens one PR per drifted workflow

## Managed workflow frontmatter

Workflow files opt in to management via a comment block at the top:

```yaml
# @orcastrate
# template: rust-ci
# params:
#   toolchain: stable
#   features: ["serde", "async"]
# @end-orcastrate

name: CI
on: [push]
# ... rest of workflow managed by orcastrate
```

Only files with this block are touched. Everything else is ignored.

## Quick start

### 1. Create the orchestrator repo

Create a new repo in your org (e.g. `myorg/workflow-orchestrator`).

### 2. Add config

```toml
# orchestrator.toml

[orchestrator]
templates_dir = "templates"

[[repos]]
name = "myorg/service-api"

[[repos]]
name = "myorg/service-web"
```

### 3. Add a template

```yaml
# templates/rust-ci.yml

name: CI
on:
  push:
    branches: [{{ default_branch | default(value="main") }}]
  pull_request:
    branches: [{{ default_branch | default(value="main") }}]

jobs:
  test:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@{{ toolchain | default(value="stable") }}
      - run: cargo test --all-features
```

### 4. Set up the scheduled Action

```yaml
# .github/workflows/sync.yml

name: Orcastrate Sync
on:
  schedule:
    - cron: "0 8 * * 1-5"
  workflow_dispatch:

permissions:
  contents: write
  pull-requests: write

jobs:
  sync:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: michidk/orcastrate@v0
        with:
          orcastrate-token: ${{ secrets.ORCASTRATE_TOKEN }}
          github-token: ${{ secrets.GITHUB_TOKEN }}
```

### 5. Add frontmatter to target repos

In each managed repo, add the frontmatter block to workflow files:

```yaml
# @orcastrate
# template: rust-ci
# params:
#   toolchain: stable
# @end-orcastrate

name: CI
# ... orcastrate will manage the rest
```

## CLI usage

```
orcastrate sync                  # sync all repos, open PRs for drift
orcastrate sync --dry-run        # see what would change without modifying anything
orcastrate sync --repo org/repo  # sync a single repo
orcastrate sync --resync conflicting  # only refresh conflicting open sync PRs
orcastrate validate              # check config + templates are valid
orcastrate render workflow.yml   # render a local managed workflow to stdout
orcastrate drift                 # check drift status without creating PRs
orcastrate list-repos            # show configured + discovered repos
orcastrate list-templates        # show available templates
```

Verbosity: `-v` for debug, `-vv` for trace, `-q` for quiet.

Use `render` with a workflow containing Orcastrate frontmatter to validate its
parameters and rendered YAML without GitHub credentials. Pipe its output to
`actionlint -` to check GitHub Actions syntax. `validate` checks template syntax
only; it cannot validate every possible parameter combination.

The GitHub Action downloads `ghcr.io/michidk/orcastrate:main`, which is built
and tested on pushes to `main`. Consumer workflows do not compile Orcastrate.
The image tag is mutable: pinning the Action revision does not pin its runtime.

## Configuration

### `orchestrator.toml`

```toml
[orchestrator]
templates_dir = "templates"        # where templates live
branch_prefix = "orcastrate/sync"  # PR branch prefix
pr_label = "orcastrate"            # label added to PRs
dry_run = false                    # global dry-run toggle
ignore_action_versions = true      # leave action refs and Renovate-annotated values to Renovate (default)
resync = "all"                     # refresh open sync PRs: never, conflicting, or all
extra_files = ["cliff.toml"]       # also manage these files when they exist (default: none)

[[repos]]
name = "myorg/repo-a"

[[repos]]
name = "myorg/repo-b"
enabled = false                    # temporarily skip

# auto-discover repos by org topic
[discovery]
org = "myorg"
topic = "managed-workflows"
```

### Template params

Templates use [Tera](https://keats.github.io/tera/) (Jinja2-style) syntax. Params declared in frontmatter are injected at render time:

```yaml
# @orcastrate
# template: rust-ci
# params:
#   toolchain: nightly
#   features: ["serde", "tokio"]
#   default_branch: develop
# @end-orcastrate
```

Templates can use defaults: `{{ toolchain | default(value="stable") }}`

### Files outside workflows

`extra_files` lists repository-relative paths that are managed like workflows
when they exist and start with the same frontmatter block. Templates ending in
`.toml` are validated as TOML instead of YAML; a template name without its
extension picks the `.toml` template when one exists. Wrap text that is itself
Tera syntax, such as a git-cliff changelog body, in `{% raw %}...{% endraw %}`.

```toml
# @orcastrate
# template: presets/cliff
# @end-orcastrate

[changelog]
# ...
```

### Action versions and Renovate

By default, Orcastrate preserves existing action tags, SHA pins, and comments
on `uses:` lines. Version-only differences do not create drift, and PRs for
other workflow changes keep those refs. This also applies to reusable workflow
refs. New actions and changes to an action's repository or path still use the
template's ref.

Set `ignore_action_versions = false` under `[orchestrator]` to apply template
versions, including intentional upgrades or downgrades. The setting applies to
sync, issue, and drift-check modes. The `render` command still outputs template
versions so you can apply them manually.

Refs match by job and action path; repeated uses of the same action match by
step ID when available, otherwise in order. Preservation requires single-line,
block-style `uses:` fields. If a workflow's layout cannot be matched safely,
Orcastrate reports an error and
skips it rather than risking a version rollback. Container images and versions
in `with:`, `env:`, or `run:` remain managed by the template unless marked as
described below.

### Preserving other values

Templates can mark single-line values whose repository copy should win:

```yaml
jobs:
  test:
    # renovate: datasource=github-runners depName=ubuntu
    runs-on: ubuntu-24.04
    timeout-minutes: 30 # orcastrate:preserve
```

- A `# renovate:` comment on the line before a value keeps the repository's
  value when the two differ only in version numbers, so Renovate bumps such as
  `ubuntu-24.04` to `ubuntu-26.04` or `1.4.4` to `1.4.5` do not create drift,
  while a parameter change such as a custom runner still applies. The same
  comment lets a Renovate regex manager update the template itself. It follows
  `ignore_action_versions`.
- `# orcastrate:preserve`, either on the line before or at the end of the line,
  always keeps the repository's value.

Values match by job, key, and position among lines with the same key in that
job. When the template adds or removes such a line in that job, or the value is
a block scalar, the template value applies.

## Authentication

Orcastrate uses two tokens for different operations:

| Operation | Token | Why |
|---|---|---|
| Git writes (tree, commit, ref) | `ORCASTRATE_TOKEN` | Needs `workflows` scope for `.github/workflows/` files |
| PR creation, labels | `GITHUB_TOKEN` | PRs appear as `github-actions[bot]` |

### Setup

1. Create a **fine-grained PAT** with permissions: Contents (R/W), Pull requests (R/W), Workflows (R/W)
2. Add it as a repo secret named `ORCASTRATE_TOKEN`
3. `GITHUB_TOKEN` is provided automatically by GitHub Actions

### GitHub App (recommended for orgs)

For org-wide use, create a GitHub App instead of a PAT:

- **Repository contents**: Read & Write
- **Pull requests**: Read & Write
- **Workflows**: Read & Write

Install it on your org, then set:
- `ORCASTRATE_APP_ID`
- `ORCASTRATE_PRIVATE_KEY`
- `ORCASTRATE_INSTALLATION_ID`

## What gets PRed

When orcastrate detects drift, it opens **one PR per workflow file**:
- Branch: `orcastrate/sync/{workflow-name}` (e.g. `orcastrate/sync/pr-title`)
- Title: ``chore(ci): sync `pr-title` from template `pr-title` ``
- Unified diff in the PR body
- The `orcastrate` label for easy filtering

If a PR already exists for the same workflow, it updates the existing PR instead of creating a new one.

### Example PR

See [#6](https://github.com/michidk/orcastrate/pull/6) for a real example.

[![Example PR](.github/images/screenshot.png)](https://github.com/michidk/orcastrate/pull/6)

## License

MIT
