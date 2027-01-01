# Contributing

## Layout

| Path | What |
| --- | --- |
| `crates/bascule-core` | Everything that matters: vault and switch (`store`, `vault`), quotas (`usage`), rules (`engine`), the service (`daemon/`, one file per part, `daemon/turns.rs` its loop; `control`, its socket; `alive`, `revive` and `kept`, what keeps it there), the Claude Code mod's install and sessions (`claude_mod`), platform specifics (`platform`), self-update (`update`). |
| `crates/bascule` | The `bascule` command line (status, switch, login, daemon…). |
| `app` | The window (Tauri 2, static HTML/CSS/JS in `app/ui`, no build step). `bascule-app --service` keeps the service running without a window (Windows). |
| `mod` | Claude Bascule's mod for Claude Code (a local marketplace with the `bascule` plugin), embedded in the binary. Its tests: `claude plugin test` in `mod/bascule`. `mod/pages`: the module that has Claude Code publish pages again after a switch, loaded by the service in a run of its own, never installed; same tests. |
| `extension/chrome` | Claude Bascule Connector, the browser extension for claude.ai, and its toolbar popup (loaded unpacked; no build step: `tools/sync-extension.sh` copies the app's strings, icons and fonts into `shared/`, CI checks the copies). |
| `dist` | Installers and packaging used by the release. The machines already out update with the installers of the next release. |
| `tools` | Icons, README images, version calculation, local install, the checks of the window and its texts, the life of a machine through its updates (`update-lab.py`). |
| `tools/claude-lab` | The lab: the real Claude Code with the service and the mod of the checkout, on throwaway computers with made-up accounts and a stand-in for Anthropic's servers ([how it works](docs/internals.md#the-lab)). |
| `docs/internals.md` | How it works: where Claude Code keeps tokens, the switch, quotas, rules. |

## Build and try

```sh
cargo test --workspace      # crates/bascule/tests/service.rs runs the real service, in throwaway folders
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy --workspace -- -D warnings -D clippy::unchecked_time_subtraction
(cd mod/bascule && claude plugin validate . && claude plugin test)   # the Claude Code mod
(cd mod/pages && claude plugin validate . && claude plugin test)     # the pages published again
node tools/strings-check.js # the texts, in six languages
node tools/connector-test.js # how the browser extension follows claude.ai's consent pages
tools/ui-behaviour.py       # what the window and the popup do (needs Playwright), tools/ui-check.py: their layout
xvfb-run -a tools/window-e2e.py target/debug/bascule-app   # Linux: the window itself
tools/claude-lab/lab.py     # Linux: the real Claude Code with this checkout (after cargo build -p bascule)
tools/dev-install.sh        # Linux, macOS: build, package and install like a release (it never updates itself)
```

Linux needs `libwebkit2gtk-4.1-dev` (Debian/Ubuntu) or `webkit2gtk4.1-devel` (Fedora) to build the window.

## Rules

- **Tokens never leave their place.** Never print, log, commit or send an access or refresh token;
  show a short SHA-256 fingerprint instead.
- **One live copy of each refresh token.** Move tokens, never duplicate them.
- **Never touch your real `~/.claude` in tests**: point `BASCULE_CLAUDE_DIR`, `BASCULE_STATE`,
  `BASCULE_VAULT` and `BASCULE_CONFIG` at test folders.
- Only `claudeAiOauth` (credentials) and `oauthAccount` (`.claude.json`) are written; every other key
  is preserved. Atomic writes, private permissions, no symlinks.
- UI strings exist in all six languages (`app/ui/i18n.js`), with one form of address and one word per
  thing in each; CI checks it (`tools/strings-check.js`).

## Pull requests and releases

- The PR title follows [Conventional Commits](https://www.conventionalcommits.org): `feat: …`,
  `fix(app): …`, `docs: …`, `feat!: …` for a breaking change. PRs are squash-merged, so the title
  becomes the commit on `main`.
- CI runs formatting, lint and tests on Linux, macOS and Windows for every PR, and the lab with the stable Claude
  Code. A change to how Claude Bascule deals with Claude Code comes with a lab scenario; one that touches the
  updates or the installers also runs `tools/update-lab.py` on the three systems.
- **Every merge on `main` that changes something people run is released.** The version follows the
  merged titles since the last release: a breaking change bumps the major, `feat` the minor,
  anything else the patch. Documentation, tests and workflows alone wait for the next release
  (running the Release workflow by hand with `force` does not wait).
- Every machine installs a release by itself within about four hours of its publication. The release
  workflow publishes it only once its packages were installed, started and updated on the three
  systems (on Apple silicon, whose runners are scarce, just after, by `apple-silicon.yml`: it is taken
  back if that fails); a job no runner took is started again by itself (`rerun.yml`). To stop a release
  before it is out, cancel its run: it stays stopped.
- `gh workflow run release.yml -f try_only=true` does all of that but publishing, and so does any run of
  it on another branch (`--ref`). The packages, under the version they would have, stay in the run's
  artifacts.
- **To take a release back**, mark it as a pre-release: `gh release edit v1.2.3 --prerelease`.
  Machines that have not installed it leave it alone, from their next look at GitHub on; those that
  have keep it until a newer one. Never delete its tag, and never publish the same version twice: a
  machine where a version did not work never installs it again.
