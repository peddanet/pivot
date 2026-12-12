# Private quality gates for this fork

This orphan branch (`tooling/gates`) holds the quality gates used while working on this fork.
It shares no history with the project, so nothing of it can enter a pull request to the upstream
project. The upstream project's own rules (its CI: `cargo build --release --locked`,
`cargo test --locked`, `cargo clippy --locked -- -D warnings`) always win.

The gates follow the dev-conventions bundle v29 (https://github.com/peddanet/dev-conventions)
where they do not contradict the upstream project.

## Setup (once per clone, normal user)

~~~bash
cd ~/Projects/pivot && \
git fetch origin tooling/gates && \
git worktree add ../pivot-gates tooling/gates && \
git config core.hooksPath "$HOME/Projects/pivot-gates/hooks" && \
cargo install cargo-audit --locked
~~~

The pre-push hook then runs `check.sh` before every push. Never bypass it with `--no-verify`.
Run it by hand any time:

~~~bash
~/Projects/pivot-gates/check.sh
~~~

## Gates

| Gate | Tool | Pass |
|---|---|---|
| privacy | `privacy_scan.py` (bundle v29, adapted) | no private term in the lines and files added since `upstream/main`, in own commit messages; own identities no-reply |
| shell | shellcheck | no finding in `dist/*.sh` and in the scripts of this branch |
| format | `git diff --check` | no whitespace error in own changes since `upstream/main` |
| lint | `cargo clippy --locked --all-targets -- -D warnings` | no warning (upstream CI checks without `--all-targets`) |
| types | `cargo build --locked --release` | builds; the compiler is the type check |
| security | `cargo audit` | no RustSec vulnerability that `upstream/main`'s `Cargo.lock` does not already have; inherited ones are listed as notes |
| tests | `cargo test --locked` | all pass |

## Deviations from the dev-conventions, and why

| Bundle rule | Here | Reason |
|---|---|---|
| format: pycodestyle, line length 120 | `git diff --check` only | The upstream code is not formatted with rustfmt; reformatting it would bury the real change in the pull request. Own code follows the style of the surrounding upstream code. |
| tests: branch coverage >= 90 % | not measured | Most of the code drives a Wayland compositor and runs only under one. Pure logic (layout, configuration) has unit tests. |
| privacy: every file and identity of the repository | own changes only (`--own-since upstream/main`): added lines, new or changed files, own commits | Upstream's files, screenshots and addresses are theirs to publish; private terms can only enter through our changes. |
| CHANGELOG, `release.sh`, tags, `install.sh` of the bundle | not used | Releases are the upstream project's business; the fork only offers pull requests. The project installs with its own `dist/install.sh`. |
| README section "How this project is built" | not added | It would change the upstream README. |

## Files

| File | Origin |
|---|---|
| `output.sh` | byte copy of `tools/output.sh`, bundle v29 |
| `privacy_scan.py` | `scripts/privacy_scan.py`, bundle v29, plus `--repo` and `--own-since` |
| `check.sh` | adapted from `templates/check.sh`, bundle v29 |
| `hooks/pre-push` | runs `check.sh` |

Local files of the developer (not in any repository), as in bundle v29 ("one shared list for all
projects"): the shared deny list, allow list and term sources in `~/.config/dev-conventions/privacy/`
and, if needed, this project's own `~/.config/pivot/privacy/denylist.txt` and `allowlist.txt`. The
lists of other tools are not read. Samples: the bundle's `examples/privacy/`.

Wording rule (bundle v29): the two ambiguous English words for the upper and the lower end never
stand alone in our changes (code, comments, commit messages); use start/end, first/last,
upper/lower, head/tail.
