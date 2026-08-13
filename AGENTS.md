# AGENTS.md

This repository is a thin wrapper around a single pinned git submodule: **all dsh code, tooling, and documentation live in `vender/deepseek-harness`**, a checkout of https://github.com/deepseek-ai/deepseek-harness.git (currently pinned at commit `47f9438`). The root of this repo holds only `.gitmodules`, the submodule gitlink, and this repo's own client-project docs ([docs/](docs/tui-client-proposal.md) — the planned Ratatui/Rust TUI client for dsh). There is no root `package.json`; a cargo workspace for the TUI client lands here when scaffolding starts (see the proposal).

The submodule carries its own authoritative [AGENTS.md](vender/deepseek-harness/AGENTS.md) (149 lines, symlinked as `CLAUDE.md`), which agent harnesses load automatically when working under `vender/deepseek-harness`. **That file is the source of truth for rules and commands; this file is the wrapper contract.** When they disagree, the submodule file wins for anything inside the submodule.

DeepSeek Harness is a plugin-based agent harness on vendored Cordis: **everything is a plugin**. Read [docs/architecture.md](vender/deepseek-harness/docs/architecture.md) before changing `packages/`.

**Pre-release stance**: there are no external consumers yet — prefer the correct foundation over compatibility shims; rename or repackage freely and update every reference together. Backends reject old on-disk formats (SQLite `SCHEMA_VERSION` is monotonic; `dsh-session` keeps `SESSION_FORMAT_VERSION` at `0` with no compatibility promise).

## Repository layout (inside the submodule)

```
vendor/      Vendored Cordis source — manifest + sync procedure in vendor/README.md
packages/    @deepseek-ai/dsh-<pkg> workspaces at packages/<group>/<pkg>/
  core/        product API spine: session, system-prompt, tools, agent, agent-loop
  api/         Remote BFF assembly and Typert RPC gateway
  typert/      type graph generator, loader, and runtime registry
  llm/         LLM capability: Service Definition/Consumer + DeepSeek providers
  shell/       bash capability + local/pwsh providers + shell Consumers
  subprocess/  subprocess capability + local process-tree provider
  terminal/    persistent sessions
  fs/          filesystem capability + policy
  lsp/         language-server capability
  skill/       skill provider registry + local impl + catalog/loader tool
  web/         web capability: Service Definition + search/fetch providers
  session/     durable session data: persistence, projection, titles, telemetry
  interaction/ approval/interaction capabilities, permission, commands, ask-user
  boot/        shared app-bin glue
  sdk/         JSON-RPC protocol, server, and TypeScript client
  support/     dev/test infrastructure (test-support, llm-mock-server)
  util/        zero-dependency utilities
python/      Python SDK and bundled runtime (see python/README.md)
native/      @deepseek-ai/node-addon-landlock-run source of record
examples/    Runnable cordis.yml leaves over packages/examples bundles
.agents/     Agent workflows, skills, and Agent Notes (notes/)
docs/        architecture, generated catalogs, postmortems, cookbook
scripts/     repo gates and generators
apps/        CLI and web frontend
website/     VitePress projection of selected bilingual docs/ sources
```

## First-time setup

```sh
git submodule update --init --recursive        # fetch the pinned submodule
cd vender/deepseek-harness
corepack enable                                # pnpm 11.7.0 is pinned in package.json
pnpm install                                   # installs deps and configures lefthook hooks
pnpm run typecheck                             # completes when setup succeeds
```

Node `^22.19 || >=24` is required. Optional: `DEEPSEEK_API_KEY` (and optional `DEEPSEEK_BASE_URL`) in the environment or in a gitignored root `.env` of the submodule for real-API tests and demos. Never commit credentials.

## Working with the submodule (git discipline)

- The submodule has its own git history; the root repo records only the pinned pointer (gitlink). Make and commit changes **inside** `vender/deepseek-harness`; the root repo then records the new pointer as a separate, intentional commit.
- Never let the root repo record a dirty submodule pointer: before a root commit, `git submodule status` must show a clean (or deliberately advanced) submodule.
- Never commit upstream's history or unrelated submodule churn in this wrapper; update the pointer only when you intentionally sync to a new upstream revision.
- `git status` in the root shows `vender/deepseek-harness` as a single `new file`/modified entry — do not expect per-file diffs at the root.
- Do not move submodule rules into this file or vice versa; keep each fact in its one home.

## Commands

Run **every** command from `vender/deepseek-harness` (the pnpm workspace root). None of these exist at this repo's root.

```sh
pnpm run test            # vitest unit tests (packages/*/*/tests, apps/*/tests, scripts/**/*.spec.ts)
pnpm run test:coverage   # CI coverage gate: per-file 100% on packages/*/*/src
pnpm run test:e2e        # real-API tests; each suite self-skips without its key
pnpm run test:snapshot   # keyless ACP/headless replay vs expected outputs
pnpm run test:snapshot:record   # re-record expected outputs (needs key)
pnpm run test:snapshot:refresh  # refresh replay input without re-recording
pnpm run typecheck       # tsc -b host aggregate + generated contracts + client aggregate
pnpm run lint            # oxlint (type-aware), builds lib:host first
pnpm run build           # tsc emits lib/types, tsdown bundles runtime, web build
pnpm run hygiene         # knip + publint + workspace constraints + NodeNext consumer check
pnpm run duplication     # cross-file TypeScript clone detection (jscpd)
pnpm run doc-sync        # all documentation gates (docs, catalogs, JSDoc, agent notes)
pnpm run check:all       # comprehensive local gate set (independent of git hooks)
pnpm dsh --profile headless "task"   # run one task from source (needs DEEPSEEK_API_KEY)
pnpm run demo:cordis     # the agent modifies its own runtime (needs key)
pnpm run demo:acp        # ACP automation server (needs DEEPSEEK_API_KEY)
pnpm run test:gui        # client + host GUI unit suites
```

### Running a single test

```sh
# one test file (relative to the submodule root)
pnpm exec vitest run packages/shell/pwsh-local/tests/executor.spec.ts

# one test by name within a file
pnpm exec vitest run packages/core/agent-loop/tests/cancel.spec.ts -t "cancel() mid-step aborts the active turn"

# the owning file plus per-file coverage scoped to the changed source
pnpm exec vitest run packages/<group>/<package>/tests/<behavior>.spec.ts \
  --coverage --coverage.include='packages/<group>/<package>/src/**/*.ts'

# discover owning tests from a changed source file
pnpm exec vitest related packages/<group>/<package>/src/<changed>.ts --run

# single snapshot scenario
pnpm run test:snapshot -t <scenario-name>
```

Notes: the vitest config runs two projects (`thread-safe` and `process-bound`); a file filter runs in whichever project includes the file. On Windows the unit suite excludes bash-requiring suites (`packages/shell/bash-*`, `packages/hooks/*`, `packages/terminal/terminal-bash`, `packages/sandbox/sandbox-local`) and some subprocess suites; pwsh suites run natively. `pnpm run check:windows-wine` exists ONLY for diagnosing a known Windows failure — CI owns that signal. `test:web` builds first (`pnpm run build && pnpm run test:web:built`).

### Run relevant checks locally

Match evidence to the surface; never default to the full suite. Focused tests for behavior, `doc-sync` for docs, build/hygiene and built smokes for published paths, `test:e2e` for provider behavior. `test:coverage`, not `test`, is the CI coverage gate. The [dsh-pre-push-checks](vender/deepseek-harness/.agents/skills/dsh-pre-push-checks/SKILL.md) skill owns check selection before pushes; lefthook hooks (pre-commit lint/whitespace/vendor guard, pre-push typecheck) are intentionally narrow.

## Cursor / Copilot rules

None exist. There is no `.cursor/rules/`, no `.cursorrules`, and no `.github/copilot-instructions.md` in this repo or in the submodule. The behavioral equivalent is the submodule's `AGENTS.md`/`CLAUDE.md` and the skills under `.agents/skills/` (e.g. `dsh-prose-standard`, `dsh-doc-standards`, `dsh-pre-push-checks`).

## Code style guidelines

Enforced by type-aware oxlint (`pnpm run lint`, `.oxlintrc.json`) and TypeScript `strict: true` + `noImplicitAny`. The full rule set is in the submodule `AGENTS.md`; the essentials:

**Formatting** (oxlint `@stylistic`): 2-space indent; **no semicolons**; single quotes (`avoidEscape`); trailing commas `always-multiline`; spaces inside braces; arrow parens as-needed (`requireForBlockBody`); no member-delimiter semicolons in multiline types; max line length 140 (URLs/strings/templates ignored); one trailing newline at EOF, no trailing whitespace, LF endings (`.editorconfig` + `.gitattributes`).

**Imports/modules**: ESM everywhere (`"type": "module"` in every package). Cross-package imports use package names (`@deepseek-ai/dsh-*`); local relative imports use explicit `.ts`. No `require` (`no-require-imports`). Modules reached by the `dsh` source launch must stay ESM — no CJS-only exports (tsx ESM hook contract).

**Types**: `strict: true` with `noImplicitAny`; every remaining `any` gets a narrow suppression explaining why narrowing is infeasible (`no-explicit-any`, `no-unsafe-*` are errors). Opaque cross-boundary ids are branded (`Branded<B>` from `dsh-brand`), never bare `string`. Switch on discriminant tags: closed unions end in `assertNever`; merge-extensible unions fall through a documented default. Typed events use declaration merging and merge-extensible maps (e.g. `SessionEventMap`). No non-null assertions in `src/` (allowed in tests after an `expect()` that proves presence). `prefer-const`, `no-var`; intentionally unused params/vars/caught errors are `_`-prefixed.

**Error handling**: an empty `catch` names what it swallows and why nothing else can reach it; keep the `try` to one statement. `no-floating-promises` is an error (the repo's highest-value linted bug class); `prefer-promise-reject-errors`, `only-throw-error`, `return-await` (error-handling-correctness-only) are on. Misconfiguration fails loud at load or the earliest resolvable point — never silently skip a missing referent. Trust TypeScript at typed same-process boundaries (no redundant runtime validation); validate at parser/config, queued, model/tool JSON, durable/file, worker, process, and wire boundaries.

**Architecture idioms**: everything is a plugin — registrations are effects via `ctx.effect()`/`ctx.on()`, and a registry's `register()` returns the disposer. Waterfall listeners MUST call `next()`. Model-visible ⟺ logged: anything reaching a model request must be reconstructable from the session log. New behavior goes on documented extension points, never `agent-loop` changes. No hardcoded tunables: deployment-varying choices are validated `Config` fields settable from cordis.yml. Capability seams comprise Service Definition / Provider / Consumer roles — complete, never one role.

**Comments/docs**: every module and export with a non-obvious contract has concise JSDoc; function-like exports need `@param`/`@returns` (`verify-export-jsdoc` gates it). Comments state complete contracts, not reasoning transcripts; direct, concrete terms; no metaphors. TODO markers by urgency: `FIXME` (release blocker) > `TODO` (soon) > `XXX` (someday). Docs accompany every code change — update affected README and JSDoc together; one physical line per paragraph in prose.

**Tests**: tests describe behavior, not correctness — change obsolete behavior with its tests. Prefer the real implementation over mocks (mock only LLM adapter/network/clock); verify the world, not the self-report; e2e tests own their resources (`afterEach` dispose). Every non-trivial model-/product-user-visible change adds or updates a keyless snapshot through a real runnable example in the same PR. Fixtures must replay on macOS/Linux — fix fixtures, not normalizers.

**Process/git**: non-trivial changes MUST include an Agent Note in the same PR (`.agents/notes/`); archived notes are frozen, never edited. Rewrites use `--force-with-lease`, never raw `--force`. One PR `kind/*` label, all material `area/*` labels. Files end with exactly one trailing newline; `git diff --cached --check` (pre-commit) gates it.

## Before deep work, read

- [docs/testing.md](vender/deepseek-harness/docs/testing.md) — test tiers, with-key policy, snapshot requirements, subprocess launch modes.
- [docs/defensive-patterns.md](vender/deepseek-harness/docs/defensive-patterns.md) — before lifecycle, concurrency, subprocess, or teardown work.
- [docs/development.md](vender/deepseek-harness/docs/development.md) — TypeScript project layout (Host/Client aggregates, source-vs-artifact plane), CI organization, daily workflow.
- [docs/architecture.md](vender/deepseek-harness/docs/architecture.md) — ordered map of composition, core packages, loop, seams, extension points.
- [.agents/notes/README.md](vender/deepseek-harness/.agents/notes/README.md) — when and how to write an Agent Note.

## Editing these instructions

This file is the wrapper contract; edit it in this repo's history. The submodule rules live in `vender/deepseek-harness/AGENTS.md` (edit the real file there — `CLAUDE.md` is a symlink). Keep each rule self-contained and link deeper homes; do not duplicate the submodule's rules here.
