#!/usr/bin/env bash
# What decides of a release, tried on made-up histories (CI runs it): tools/next-version.sh and
# tools/start-again.py.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.com GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.com
failed=0
is() { # what, got, expected
  if [ "$2" = "$3" ]; then echo "ok: $1"; else echo "::error::$1: '$2', expected '$3'"; failed=1; fi
}

cd "$tmp"
git init -q .
change() { # subject, file
  mkdir -p "$(dirname "$2")"
  echo "$1" >> "$2"
  git add -A
  git commit -q -m "$1"
}
version() { "$here/next-version.sh" "$tmp/notes" "$@" 2>/dev/null; }
change "feat: first" crates/core/src/lib.rs
is "the first release" "$(version)" 0.1.0
git tag v0.1.0
is "nothing since" "$(version)" ""
for f in README.md docs/internals.md .github/workflows/ci.yml tools/x.sh crates/core/tests/service.rs \
  crates/core/src/daemon/tests/updates.rs crates/core/src/update/tests.rs crates/core/src/web/moves_tests.rs mod/bascule/tests/x.test.ts mod/README.md; do
  change "docs: $f" "$f"
done
is "documentation, tests and tools only" "$(version)" ""
is "the same, asked for" "$(version --force)" 0.1.1
change "fix: the service" crates/core/src/daemon/updates.rs
is "then a fix" "$(version)" 0.1.1
is "its notes name what came before too" "$(grep -c '^- ' notes)" 11
change "feat(app): a button" app/ui/app.js
is "a feature" "$(version)" 0.2.0
change "fix!: another format" dist/install.sh
is "a breaking change" "$(version)" 1.0.0
git tag v1.0.0
change "fix: a try" mod/bascule/hooks/register.js
git revert --no-edit HEAD >/dev/null
is "a change and its revert" "$(version)" ""

job() { printf '{"name": "%s", "conclusion": "%s", "steps": [%s]}' "$1" "$2" "$3"; }
rerun() { printf '[{"jobs": [%s]}]' "$1" > jobs.json; if "$here/start-again.py" jobs.json "${2:-1}" >/dev/null; then echo yes; else echo no; fi; }
step='{"name": "Test", "conclusion": "failure"}'
is "a job no runner took" "$(rerun "$(job plan success "$step"),$(job macos cancelled ""),$(job publish skipped "")")" yes
is "a test that failed" "$(rerun "$(job linux failure "$step"),$(job macos cancelled "")")" no
is "stopped by a newer commit, half-way" "$(rerun "$(job linux cancelled "$step"),$(job macos cancelled "")")" no
is "all is well" "$(rerun "$(job linux success "$step")")" no
is "a release's packages that failed, once" "$(rerun "$(job "Try it (macos)" failure "$step"),$(job publish skipped "")")" yes
is "the same, twice" "$(rerun "$(job "Try it (macos)" failure "$step"),$(job publish skipped "")" 2)" no
is "Apple silicon, without a runner" "$(rerun "$(job "What was built" success "$step"),$(job "The life of a Mac" failure "")")" yes
is "a release that failed there" "$(rerun "$(job "The life of a Mac" failure "$step"),$(job "Take the release back" success "$step")")" no
is "its packages and a test" "$(rerun "$(job "Try it (macos)" failure "$step"),$(job "Test (linux)" failure "$step")")" no
exit $failed
