import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";

import {
  HK_CONNECTION_PROBE,
  HK_ENGINE_HEALTH,
  HkConnectionStatus,
} from "@celestia-island/hikari";
import { describe, expect, it } from "vitest";

import {
  forceGuardShape,
  passesLiteralTrue,
  pollingCallback,
  pollingOptions,
  withoutComments,
} from "./pollRegistration";
import {
  FORCE_GUARDED_PAGES,
  NON_POLLING_PAGES,
  POLLED_PAGES,
  POLL_ERROR_SOURCES,
  type ForceReason,
} from "./pollingMigrationTable";

/**
 * The retired refresh button's census.
 *
 * The three local forks (`composables/useActionBar.ts`,
 * `usePageCreateAction.ts`, `usePageRefresh.ts`) are DELETED as of this
 * change: hikari ships all three (0.55.532), and the local `usePageRefresh`
 * had become a ghost — it registered a header button and nothing else.
 * A page still importing a re-created local copy would compile and then
 * silently freeze at mount-time data with no poll and no freshness lane,
 * which the light can never report (no lane = `idle` = never yellow).
 *
 * This pin is the CENSUS, not the behaviour:
 *
 *  1. no source file imports or calls a local copy of the three forks, and
 *     the modules are gone;
 *  2. every migrated page matches its disposition — a POLLED page registers
 *     `useAutoRefresh` on the FAMILY period and (where its reader
 *     short-circuits) passes the literal `true`; a NON_POLLING page
 *     registers nothing;
 *  3. every poll hands the light a failure signal, or is a page whose
 *     reader rejects rather than swallowing;
 *  4. the shell's footer is the family `HkConnectionStatus` fed through the
 *     two injection points — the zero-wiring path that turns the dot
 *     yellow when a page's data stops following.
 *
 * Behaviour (does the beat actually reach the wire?) is proven separately
 * by the per-view tests, several of which now drive a real poll period.
 */

const HERE = resolve(__dirname);
const SRC = resolve(HERE, "..");
const WEBUI = resolve(SRC, "..");
const REPO = resolve(WEBUI, "..", "..");

/**
 * The commit this slice migrated FROM — `390722d`, the parent of the migration
 * PR (#77), i.e. the branch point of the census.
 *
 * The derivation below MUST run on that snapshot. It used to run on
 * `origin/master`, which is a MOVING target: measured on this repo, the same
 * `git grep -l "usePageRefresh(" -- packages/webui/src` returns
 *   - 13 hits at `390722d` (the state the table was built from): the 10 view
 *     pages plus the fork's own module and two tests, which the derivation
 *     below filters out by hand; and
 *   - 2 hits at `c4a2ea1` (#77 merged — the migration itself deleted every
 *     view call, leaving only this census's own table and test files).
 * (So "10 → 0" is the VIEW-only count; the raw count is 13 → 2.)
 * So deriving from `origin/master` made the pin fail the moment its own PR
 * landed: the roster compared the table against a tree that no longer had any
 * of those pages. A pin whose reference moves with the merge it guards is not
 * a pin. The abbreviated SHA is resolved against the object database on every
 * run; it is unambiguous today (exactly one object matches) and lives in every
 * clone that has master's history. Should it ever become ambiguous, the
 * derivation below THROWS rather than guessing (fail-closed), so the pin can
 * only go red for a stated reason, never green by accident.
 */
const MIGRATION_BASE = "390722d";

function walk(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    if (statSync(full).isDirectory()) walk(full, out);
    else if (/\.(ts|tsx)$/.test(entry)) out.push(full);
  }
  return out;
}

const SOURCES = walk(SRC)
  .filter((f) => !/\.test\.(ts|tsx)$/.test(f))
  .map((f) => ({ path: relative(SRC, f), text: readFileSync(f, "utf-8") }));

const byPath = (rel: string): string => {
  const hit = SOURCES.find((s) => s.path === rel);
  if (!hit) throw new Error(`no source file ${rel}`);
  return hit.text;
};

describe("the local page-chrome forks are gone", () => {
  it("MUT:fork-returns — no source imports a local useActionBar / usePageCreateAction / usePageRefresh", () => {
    // The criterion is an import of the LOCAL path (or a bare specifier that
    // could only be the local module). Files may name the composables in
    // comments — that must not fail, and it must not exempt a real import.
    const offenders = SOURCES.filter((s) => {
      const code = withoutComments(s.text);
      return ["useActionBar", "usePageCreateAction", "usePageRefresh"].some((name) =>
        new RegExp(`from\\s+["'][^"']*(?<!/)${name}["']`).test(code),
      );
    }).map((s) => s.path);
    expect(offenders).toEqual([]);
  });

  it("MUT:fork-modules-removed — the three composable modules no longer exist", () => {
    const composables = readdirSync(join(SRC, "composables"));
    expect(composables).not.toContain("useActionBar.ts");
    expect(composables).not.toContain("useActionBar.test.ts");
    expect(composables).not.toContain("usePageCreateAction.ts");
    expect(composables).not.toContain("usePageCreateAction.test.ts");
    expect(composables).not.toContain("usePageRefresh.ts");
    expect(composables).not.toContain("usePageRefresh.test.ts");
  });

  it("MUT:refresh-slot-left-behind — no view registers the retired Refresh slot", () => {
    // `PageActionSlot.Refresh` still exists upstream (a deprecated enum member
    // so a stale registration names something), which means a leftover would
    // compile and render in the customs zone instead of failing.
    const offenders = SOURCES.filter(
      (s) => s.path.startsWith("views/") && /PageActionSlot\.Refresh/.test(withoutComments(s.text)),
    ).map((s) => s.path);
    expect(offenders).toEqual([]);
  });
});

describe("each migrated page matches its disposition", () => {
  it("MUT:migration-row-lost — a polled page registers the family poll, and reaches the wire when guarded", () => {
    const failures: string[] = [];
    for (const rel of POLLED_PAGES) {
      // Comment-free: a comment spelling the append form (or the guarded
      // form) must never satisfy — or fail — a pin (R2 S2).
      const src = withoutComments(byPath(rel));
      const callback = pollingCallback(src);
      if (callback === null) {
        failures.push(`${rel}: no useAutoRefresh registration`);
        continue;
      }
      const options = pollingOptions(src) ?? "";
      if (!/intervalMs:\s*PAGE_POLL_INTERVAL_MS\b/.test(options)) {
        failures.push(`${rel}: not on the family period (PAGE_POLL_INTERVAL_MS)`);
      }
      if (!/\bloading\b/.test(options)) {
        failures.push(`${rel}: no loading signal (a tick could stack on an in-flight fetch)`);
      }

      // A guarded reader must receive the literal `true`, or the beat never
      // touches the network. The check reads the CALLBACK's first argument
      // TOKEN: a substring scan for `(true)` would accept
      // `load(Boolean(true))` and a `load(!force)` would read as forced.
      // Both force shapes are RE-DERIVED from the page's own source, so the
      // table cannot claim a reason the code does not have:
      //  - `reentrancy`: the reader opens with `if (loading && !reset) return`
      //  - `reset`: `load(reset)` with no guard — a bare call would APPEND
      //    the next page (`reset = false`), so a poll must pass `true`.
      // Comments are stripped first: prose explaining a guard must not BE the
      // guard (PortalView's comment names `loading && !reset` while its body
      // has no such line — reading prose would have filed it wrong).
      const code = withoutComments(src);
      // Three forms, most specific first:
      //  - `reset-depth-preserving`: the reset branch re-reads as many rows
      //    as are already on screen (the fix for the truncation defect);
      //  - `reentrancy`: `if (loading && !reset) return`;
      //  - `reset`: `load(reset)` with neither.
      // `keep` must be DECLARED **and USED in the fetch's argument position**
      // (R3 ②): declaring `const keep = …` and then ignoring it leaves the
      // truncation in place while the declaration-only check stays green.
      // Read through the string-aware stripper, so a commented-out call does
      // not satisfy it either.
      const depthPreserving =
        /const keep\s*=\s*Math\.max\(/.test(code) &&
        /\blist\w*\([^)]*reset\s*\?\s*keep\s*:/.test(code);
      const derived: ForceReason | null = depthPreserving
        ? "reset-depth-preserving"
        : /\bloading(\.value)?\s*&&\s*!reset\b/.test(code)
          ? "reentrancy"
          : /function load\(\s*reset\s*:/.test(code)
            ? "reset"
            : forceGuardShape(code) !== null
              ? "reentrancy"
              : null;
      const expected = FORCE_GUARDED_PAGES[rel] ?? null;
      if (derived !== expected) {
        failures.push(
          `${rel}: force shape ${JSON.stringify(derived)} disagrees with the table ${JSON.stringify(expected)}`,
        );
      }
      const guarded = derived !== null;
      // The argument contract, both directions (R2 S2):
      //  - a force-shaped reader MUST receive the literal `true`;
      //  - an unguarded reader must receive NOTHING — and in particular must
      //    never receive `false`. `load(false)` on a paginated page is the
      //    APPEND form: a beat would stack another page on every period.
      //    The earlier cut only rejected a stray `true` here, so an append
      //    poll read as "no force argument needed" and passed.
      const args = passesLiteralTrue(callback);
      if (args === null) {
        failures.push(`${rel}: unreadable callback shape ${JSON.stringify(callback.slice(0, 60))}`);
      } else if (guarded && !args) {
        failures.push(
          `${rel}: reader is force-shaped (${expected}) but the poll's first argument is not the literal \`true\` (${callback})`,
        );
      } else if (!guarded && /\b(?:true|false)\b/.test(callback)) {
        failures.push(
          `${rel}: passes a boolean to a reader with no force parameter — \`false\` there is the APPEND form (${callback})`,
        );
      }
    }
    expect(failures).toEqual([]);
  });

  it("MUT:settings-polls — the settings page registers no poll at all", () => {
    for (const rel of NON_POLLING_PAGES) {
      // The page's data IS the operator's draft: `fill()` over the form on a
      // background beat wipes what is being typed.
      expect(byPath(rel), `${rel} must not poll`).not.toContain("useAutoRefresh");
    }
  });

  it("MUT:light-never-learns — every poll hands the status light a failure signal", () => {
    const failures: string[] = [];
    for (const rel of POLLED_PAGES) {
      const src = withoutComments(byPath(rel));
      const options = pollingOptions(src) ?? "";
      const expected = POLL_ERROR_SOURCES[rel];
      if (expected === undefined) {
        // No error ref: the reader must REJECT, which the lane reports as
        // `failed` on its own. A reader that swallows into a toast or a
        // local flag and resolves anyway would leave the lane green.
        if (/\berror:/.test(options)) {
          failures.push(`${rel}: passes an error source the table does not know`);
        }
        continue;
      }
      // `error: error` (the ref is literally named `error`) is a legal hit:
      // the pattern must anchor at the property KEY, not at a repeated word.
      // Match the property KEY, not a word boundary: `error,` (shorthand) is
      // the shape these pages use, and `\berror\b` cannot anchor after a
      // comma because the comma is not a word character.
      // Two legal spellings: the ES shorthand (`error,` — what these pages
      // write, since the ref is named `error`) and the explicit key
      // (`error: pollError`). No `\b` anchors: a comma is not a word
      // character, so `\berror\b` cannot follow one.
      const shorthandRe = new RegExp("(?<![\\w$.])" + expected + "\\s*,");
      const explicitRe = new RegExp("(?<![\\w$.])error\\s*:\\s*" + expected + "(?![\\w$])");
      if (!shorthandRe.test(options) && !explicitRe.test(options)) {
        failures.push(`${rel}: should pass \`error: ${expected}\``);
      }
      if (!new RegExp("\\bconst " + expected + "\\s*=").test(src)) {
        failures.push(`${rel}: ${expected} is not declared`);
      }
    }
    expect(failures).toEqual([]);
  });

  it("MUT:table-drift — the table is exactly the pages that called the old fork", () => {
    // Re-derived from the branch point rather than trusted: the roster in the
    // table must equal what `git grep` finds at the commit this slice
    // migrated from — `MIGRATION_BASE`, never `origin/master` (see its doc
    // comment: the latter stops matching as soon as the migration merges).
    // `git` is available in the workspace (the repo is a worktree, so the
    // object database is the main checkout's).
    const listed = new Set<string>();
    for (const name of ["usePageRefresh("]) {
      let out = "";
      try {
        out = execFileSync(
          "git",
          ["grep", "-l", name, MIGRATION_BASE, "--", "packages/webui/src"],
          { cwd: REPO, encoding: "utf-8" },
        );
      } catch (err) {
        // FAIL CLOSED (R2 S3): a checkout without git history (shallow CI
        // clone, an exported tarball) used to `return` here — the test then
        // passed having asserted nothing, so the roster went unverified
        // exactly where verification was most likely to be absent. If the
        // derivation cannot run, say so loudly instead of reporting green.
        // An unresolvable MIGRATION_BASE (object missing from the clone)
        // is the same failure: unknown roster ≠ empty roster.
        throw new Error(
          `MUT:table-drift cannot derive the roster (git grep at ${MIGRATION_BASE} failed): ` +
            `${err instanceof Error ? err.message : String(err)}`,
        );
      }
      for (const line of out.split("\n")) {
        const at = line.indexOf(":packages/webui/src/");
        if (at < 0) continue;
        const rel = line.slice(at + ":packages/webui/src/".length).trim();
        if (!rel || rel === "composables/usePageRefresh.ts") continue;
        if (/\.test\.(ts|tsx)$/.test(rel)) continue;
        listed.add(rel);
      }
    }
    const table = [...POLLED_PAGES, ...NON_POLLING_PAGES].sort();
    expect(table).toEqual([...listed].sort());
  });
});

describe("the shell footer is the family status light", () => {
  const shell = byPath("layouts/AppShell.tsx");

  it("MUT:statusbar-hand-rolled — AppShell renders HkConnectionStatus, not HkStatusBar", () => {
    // The hand-rolled `HkStatusBar` + a local `statusBarState` mapping was the
    // old shape: it has no freshness lane, so a page whose data stopped
    // following never coloured the dot.
    expect(shell).toMatch(/<HkConnectionStatus\b/);
    expect(withoutComments(shell)).not.toMatch(/<HkStatusBar\b/);
    expect(withoutComments(shell)).not.toContain("statusBarState");
  });

  it("MUT:light-not-fed — the probe and engine health go through the family injection points", () => {
    // HkConnectionStatus reads these itself; hand-feeding props instead
    // (the old shape) leaves the freshness channel unwired.
    expect(shell).toMatch(/provide\(\s*HK_CONNECTION_PROBE\s*,/);
    expect(shell).toMatch(/provide\(\s*HK_ENGINE_HEALTH\s*,/);
    // Guard the import against a rename in a future hikari: the symbols the
    // shell provides must be the ones the component reads.
    expect(typeof HK_CONNECTION_PROBE).toBe("symbol");
    expect(typeof HK_ENGINE_HEALTH).toBe("symbol");
    expect(HkConnectionStatus).toBeTruthy();
  });

  it("MUT:footer-centre-wrong-scope — the shell takes the centre renderer from the slot PAYLOAD", () => {
    // THE defect this replaced (R2 S1-①): `HkAdminShell` calls
    // `provideActionBar()` in its own setup and is a DESCENDANT of AppShell,
    // so `useActionBarFooterCenter()` read in AppShell's setup injects from a
    // scope that never sees that provide — it returns `undefined` forever and
    // the page switcher never mounts. The behavioural proof is
    // `layouts/AppShell.test.ts`'s "footer band" case (a real shell mount);
    // this is its cheap structural twin, so a reader sees the SHAPE.
    const code = withoutComments(shell);
    expect(code, "must NOT read the footer channel in this component's scope").not.toMatch(
      /useActionBarFooterCenter\(\)/,
    );
    expect(code, "the footer slot must consume the `centre` payload").toMatch(
      /footer:\s*\(params[^)]*\)\s*=>[\s\S]{0,240}?params\??\.centre/,
    );
  });

  it("MUT:switcher-back-in-body — FilesView registers the switcher on the footer channel", () => {
    const files = withoutComments(byPath("views/FilesView.tsx"));
    expect(files).toMatch(/setFooterCenter\(/);
    // …rather than a body strip above the content it re-renders. A comment
    // saying so is fine; a rendered node is not. Match the rendered attribute
    // forms only (JS object key, JSX attribute) — `bucket-root-select`, the
    // HkSelect itself, now lives in the band and is legitimate.
    expect(files).not.toMatch(/"data-testid":\s*"bucket-root",/);
    expect(files).not.toMatch(/\bdata-testid="bucket-root"/);
  });
});
