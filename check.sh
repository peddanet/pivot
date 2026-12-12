#!/usr/bin/env bash
# check.sh - private quality gates for a fork of someone else's Rust project.
#
# Usage:  check.sh [--fast] [--only GATE]
#
#   --fast       skip the gate "tests"
#   --only GATE  run one gate only
#   -h, --help   this text
#
# Adapted from templates/check.sh of the dev-conventions bundle v29. It lives on
# the orphan branch tooling/gates of the fork, checked out as its own worktree,
# so nothing of it ever enters a pull request to the upstream project. It checks
# the main worktree of the repository (the one with Cargo.toml).
#
# Gates, in this order (upstream rules win where the bundle's would contradict):
#   privacy   privacy_scan.py: files, paths; messages and identities of own commits
#   shell     shellcheck: dist/*.sh of the project and the scripts of this branch
#   format    git diff --check of own changes (rustfmt: upstream does not use it)
#   lint      cargo clippy --locked --all-targets -- -D warnings (upstream CI)
#   types     cargo build --locked --release: the compiler is the type check (upstream CI)
#   security  cargo audit: RustSec vulnerabilities in Cargo.lock that upstream/main's
#             Cargo.lock does not have (inherited ones are shown as notes)
#   tests     cargo test --locked (coverage not measured: Wayland code needs a compositor)
#
# Every gate prints one result line (PASS / FAIL / SKIP, one fact, duration); the
# first failing gate stops the run and shows the end of its output.
# Check cache (bundle v23): a gate that passed for exactly this content (tree of
# the working copy incl. uncommitted files), this rustc and this gates commit is
# skipped; privacy and shell always run. CHECK_FULL=1 runs every gate.
# Exit code: 0 all passed, 1 a gate failed, 2 wrong usage or missing tool/file.
# Runs as a normal user; it only reads the working copy (cargo writes target/).
set -euo pipefail
# A git hook runs with GIT_DIR (and possibly GIT_WORK_TREE, GIT_INDEX_FILE) of the
# repository being pushed; they would override every "git -C <path>" below.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_PREFIX
# no bytecode next to the scripts of this branch
export PYTHONDONTWRITEBYTECODE=1
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ ! -f "$HERE/output.sh" ]]; then
    echo "check.sh: output.sh is missing next to this script" >&2
    exit 2
fi
# shellcheck source=output.sh disable=SC1091  # path chosen at run time
source "$HERE/output.sh"

UPSTREAM_REF="${UPSTREAM_REF:-upstream/main}"
# project name for the privacy lists: ~/.config/dev-conventions/privacy/ (shared)
# plus ~/.config/$TOOL/privacy/ (this project), bundle v29
TOOL="${PRIVACY_TOOL:-pivot}"
PROJECT="$(git -C "$HERE" worktree list --porcelain | awk '/^worktree /{print $2; exit}')"
[[ -f "$PROJECT/Cargo.toml" ]] || { echo "check.sh: no Cargo.toml in the main worktree $PROJECT" >&2; exit 2; }
cd "$PROJECT"
git rev-parse --verify --quiet "$UPSTREAM_REF" >/dev/null \
    || { echo "check.sh: $UPSTREAM_REF unknown - git fetch upstream" >&2; exit 2; }

GATES=(privacy shell format lint types security tests)
declare -A ABOUT=(
    [privacy]="privacy_scan.py · own commits since $UPSTREAM_REF"
    [shell]="shellcheck"
    [format]="git diff --check · rustfmt not used upstream"
    [lint]="cargo clippy -D warnings"
    [types]="cargo build --release --locked"
    [security]="cargo audit · RustSec"
    [tests]="cargo test --locked"
)

FAST=false
ONLY=""
while (($#)); do
    case "$1" in
        --fast) FAST=true ;;
        --only) ONLY="${2:-}"; shift ;;
        -h|--help) sed -n '2,/^set -euo/p' "$0" | sed '$d; s/^# \{0,1\}//'; exit 0 ;;
        *) echo "check.sh: unknown argument $1" >&2; exit 2 ;;
    esac
    shift
done
if [[ -n "$ONLY" && -z "${ABOUT[$ONLY]:-}" ]]; then
    echo "check.sh: unknown gate '$ONLY' - one of: ${GATES[*]}" >&2
    exit 2
fi

# --- the gates: each prints its own output; its last line is the fact -------------
need() {  # need TOOL HINT - a missing tool fails the gate instead of skipping it
    command -v "$1" >/dev/null 2>&1 && return 0
    echo "$1 is missing - $2"
    return 2
}
privacy() {
    # set -e does not act inside "run_gate || code=$?": every step returns on failure itself
    python3 "$HERE/privacy_scan.py" --tool "$TOOL" --repo "$PROJECT" --own-since "$UPSTREAM_REF" || return
    python3 "$HERE/privacy_scan.py" --tool "$TOOL" --repo "$HERE" --own-since "$UPSTREAM_REF"
}
shell_scripts() {
    local files=()
    need shellcheck "sudo apt install shellcheck" || return
    mapfile -t files < <(git ls-files 'dist/*.sh'; git -C "$HERE" ls-files '*.sh' 'hooks/*' | sed "s|^|$HERE/|")
    ((${#files[@]})) || { echo "no shell scripts found"; return 1; }
    shellcheck -x "${files[@]}" || return
    echo "${#files[@]} scripts, no finding"
}
whitespace() {
    local base
    base="$(git merge-base "$UPSTREAM_REF" HEAD)" || return
    git diff --check "$base" -- . && echo "own changes since $(git rev-parse --short "$base"): no whitespace error"
}
# advisory_ids LOCKFILE - IDs of the RustSec vulnerabilities of a Cargo.lock, one per line
advisory_ids() {
    # cargo audit exits 1 when it finds something; the JSON is read either way, and
    # python3 fails if there is no valid report at all
    { cargo audit --json --file "$1" 2>/dev/null || true; } \
        | python3 -c 'import json, sys; [print(v["advisory"]["id"], v["package"]["name"], v["package"]["version"]) for v in json.load(sys.stdin)["vulnerabilities"]["list"]]'
}
# Vulnerabilities that upstream's Cargo.lock already has are reported, not failed:
# fixing them is a change of its own (a separate pull request). New ones fail.
audit() {
    local own base new inherited
    need cargo-audit "cargo install cargo-audit --locked" || return
    base="$(mktemp)"
    git show "$UPSTREAM_REF:Cargo.lock" >"$base" || return
    own="$(advisory_ids Cargo.lock | sort)" || return
    inherited="$(advisory_ids "$base" | sort)" || return
    rm -f "$base"
    new="$(comm -23 <(printf '%s\n' "$own") <(printf '%s\n' "$inherited") | sed '/^$/d')"
    if [[ -n "$new" ]]; then
        cargo audit
        echo "new advisories: $(wc -l <<<"$new")"
        return 1
    fi
    [[ -z "$own" ]] || sed '/^$/d; s/^/INHERITED /' <<<"$own" >>"$NOTES"
    echo "no new advisory ($(sed '/^$/d' <<<"$own" | wc -l) inherited)"
}
run_gate() {
    case "$1" in
        privacy)  privacy ;;
        shell)    shell_scripts ;;
        format)   whitespace ;;
        lint)     cargo clippy --locked --all-targets -- -D warnings && echo "no finding" ;;
        types)    cargo build --locked --release && echo "release build" ;;
        security) audit ;;
        tests)    cargo test --locked 2>&1 | grep -E '^(test |running|test result|error|failures)' ;
                  return "${PIPESTATUS[0]}" ;;
    esac
}

# --- check cache: every gate once per tree (bundle v23) ---------------------------
GITDIR="$(git rev-parse --git-common-dir)"
CHECKED_GATES="$GITDIR/checked-gates"
check_key() {
    local idx tree
    idx="$(mktemp)"
    cp "$(git rev-parse --git-dir)/index" "$idx" 2>/dev/null || true
    tree="$(GIT_INDEX_FILE="$idx" git add -A >/dev/null 2>&1 \
            && GIT_INDEX_FILE="$idx" git write-tree)" || tree=""
    rm -f "$idx"
    [[ -n "$tree" ]] || return 1
    printf '%s rustc-%s gates-%s\n' "$tree" "$(rustc --version | cut -d' ' -f2)" \
        "$(git -C "$HERE" rev-parse --short HEAD)"
}
gate_passed() {
    [[ -n "$KEY" && -f "$CHECKED_GATES" ]] && grep -qxF "$KEY $1" "$CHECKED_GATES"
}
gate_remember() {
    [[ -n "$KEY" ]] || return 0
    { [[ -f "$CHECKED_GATES" ]] && tail -n 499 "$CHECKED_GATES"; echo "$KEY $1"; } >"$CHECKED_GATES.tmp"
    mv "$CHECKED_GATES.tmp" "$CHECKED_GATES"
}
KEY=""
if [[ -z "$ONLY" && "${CHECK_FULL:-0}" != "1" ]]; then
    KEY="$(check_key)" || KEY=""
fi

# --- run ---------------------------------------------------------------------------
START=$SECONDS
LOG="$(mktemp)"
NOTES="$(mktemp)"
trap 'rm -f "$LOG" "$NOTES"' EXIT
selected=("${GATES[@]}")
[[ -z "$ONLY" ]] || selected=("$ONLY")
title "Quality gates · $(basename "$PROJECT") @ $(git branch --show-current)"
n=0 failed="" passed=0 skipped=0 reused=0
for gate in "${selected[@]}"; do
    n=$((n + 1))
    stage "[$n/${#selected[@]}] $gate" "${ABOUT[$gate]}"
    if $FAST && [[ "$gate" == tests ]]; then
        skip "tests" "--fast"
        skipped=$((skipped + 1))
        continue
    fi
    if [[ "$gate" != privacy && "$gate" != shell ]] && gate_passed "$gate"; then
        skip "$gate" "passed before for this tree"
        skipped=$((skipped + 1)) reused=$((reused + 1))
        continue
    fi
    begin=$SECONDS code=0
    run_gate "$gate" >"$LOG" 2>&1 || code=$?
    fact="$(grep -v '^[[:space:]]*$' "$LOG" | tail -n 1 | cut -c 1-44)"
    if ((code == 0)); then
        pass "${fact:-$gate}" "$((SECONDS - begin)) s"
        passed=$((passed + 1))
        [[ "$gate" != tests ]] || note "coverage not measured: the Wayland code runs only under a compositor"
        if [[ "$gate" == security && -s "$NOTES" ]]; then
            sed -n 's/^INHERITED //p' "$NOTES" | while IFS= read -r line; do note "inherited from upstream: $line"; done
            : >"$NOTES"
        fi
        [[ "$gate" == privacy || "$gate" == shell ]] || gate_remember "$gate"
    else
        fail "$gate" "$((SECONDS - begin)) s"
        tail -n 30 "$LOG" | while IFS= read -r line; do detail "$line"; done
        failed="$gate"
        break
    fi
done

title "Result"
((reused == 0)) || note "$reused gate(s) passed before for this tree (${KEY%% *}); CHECK_FULL=1 runs them again"
if [[ -z "$failed" ]]; then
    info "${G}${B}DONE${X}  $passed passed, $skipped skipped  $(ts "$((SECONDS - START)) s")"
    exit 0
fi
info "${R}${B}FAILED${X}  gate $failed  $(ts "$((SECONDS - START)) s")"
note "nothing was changed; fix the finding and run check.sh again - gates that passed for an unchanged tree are skipped"
exit 1
