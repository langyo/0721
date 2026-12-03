/**
 * An exact reader for a page's `useAutoRefresh` registration — shared by the
 * polling census and its own specs.
 *
 * Why this exists: the first cut of a pin like this scanned the callback's
 * TEXT for a `(true)` substring. That is a decoy magnet — `refresh(Boolean(true))`
 * contains `(true)` twice, `refresh(!!1)` passes, and a future
 * `refresh(!force)` or `refresh(force === true)` reads as a force poll while
 * doing the opposite. So the reader answers exactly one question —
 * "what is the first ARGUMENT TOKEN of the `useAutoRefresh(...)` callback?"
 * — and answers `null` (never `true`) for a shape it does not understand:
 * an unknown shape must FAIL the pin, not silently satisfy it.
 *
 * Deliberately dumb (no AST, no TypeScript parser): it only has to be right
 * for the shapes this codebase writes, and be wrong LOUDLY for the rest.
 */

/** Where a call's argument list starts and ends (index of `(` and `)`). */
interface CallSpan {
  open: number;
  close: number;
}

function findCall(src: string, callee: string): CallSpan | null {
  const at = src.indexOf(`${callee}(`);
  if (at < 0) return null;
  const open = at + callee.length;
  let depth = 0;
  for (let i = open; i < src.length; i += 1) {
    const c = src[i];
    if (c === "(") depth += 1;
    else if (c === ")") {
      depth -= 1;
      if (depth === 0) return { open, close: i };
    }
  }
  return null;
}

/** Split a call's argument list at its TOP-LEVEL commas. */
function splitArguments(inner: string): string[] {
  const args: string[] = [];
  let depth = 0;
  let start = 0;
  for (let i = 0; i < inner.length; i += 1) {
    const c = inner[i];
    if (c === "(" || c === "[" || c === "{") depth += 1;
    else if (c === ")" || c === "]" || c === "}") depth -= 1;
    else if (c === "," && depth === 0) {
      args.push(inner.slice(start, i));
      start = i + 1;
    }
  }
  args.push(inner.slice(start));
  return args;
}

/**
 * The first argument tokens of the callback's own call.
 *
 * - `()` when the callback performs no argument-bearing call — a block body
 *   (`() => { … }`), a bare reference (`refresh`). Correct for a reader with
 *   no `force` parameter.
 * - `null` when the shape is unknown to this reader.
 *
 * Supported call shapes (everything the migrated pages write):
 *   `() => load()` / `() => load(true)` / `() => refreshFleet(true)` /
 *   `async () => load()` / `() => refresh(true)`
 */
export function firstArgumentTokens(callback: string): string[] | null {
  const body = callback.trim();

  // Callback forms that END in a call: `() => foo(...)` / `async () => foo(...)`.
  const arrowCall = /^(?:async\s*)?\(\s*\)\s*=>\s*([\w.$]+)\s*\(([\s\S]*)\)$/;
  const m = arrowCall.exec(body);
  if (m) {
    return splitArguments(m[2]!).map((a) => a.trim()).filter((a) => a.length > 0);
  }

  // A block-bodied or bare-reference callback carries no argument list.
  if (/^(?:async\s*)?\([^)]*\)\s*=>\s*\{[\s\S]*\}$/.test(body)) return [];
  if (/^[\w.$]+$/.test(body)) return [];

  return null;
}

/**
 * True when the registration's callback PASSES the literal `true` as its
 * first argument.
 *
 * Only a literal can be proven without evaluating the module. `Boolean(true)`,
 * `!!1`, `true as boolean` and a bare `force` identifier are all TRUE at
 * runtime and none of them is a literal `true` at the call site — a pin that
 * accepts them cannot tell a genuine force poll from a placeholder someone
 * will later flip.
 */
export function passesLiteralTrue(callback: string): boolean | null {
  const args = firstArgumentTokens(callback);
  if (args === null) return null;
  if (args.length === 0) return false;
  return args[0] === "true";
}

/**
 * The registration's callback text (its first top-level argument).
 *
 * Pass COMMENT-FREE source. A reader that scans the raw file is fooled by
 * prose: a comment spelling `useAutoRefresh(() => load(false), {…})` — the
 * append form a poll must never use — satisfies every assertion while the
 * real registration does something else. `withoutComments` lives in the
 * census; the specs below feed it deliberately.
 */
export function pollingCallback(src: string): string | null {
  const span = findCall(src, "useAutoRefresh");
  if (span === null) return null;
  const args = splitArguments(src.slice(span.open + 1, span.close));
  return (args[0] ?? "").trim();
}

/** The registration's options object text (everything after the callback). */
export function pollingOptions(src: string): string | null {
  const span = findCall(src, "useAutoRefresh");
  if (span === null) return null;
  const args = splitArguments(src.slice(span.open + 1, span.close));
  if (args.length < 2) return null;
  return args.slice(1).join(",").trim();
}

/**
 * The reader that short-circuits a force-less reload, or `null` when the
 * page's fetch has no such guard.
 *
 * A page whose `load` starts with `if (loaded && !force) return` never
 * touches the wire on a bare poll call: the registration MUST pass `true`.
 * Unknown guards read as `null`; the census asserts this list against the
 * pages it knows, so a NEW guard shape has to be added deliberately.
 */
export function forceGuardShape(src: string): string | null {
  const shapes: Array<[string, RegExp]> = [
    ["loaded && !force", /\bloaded(\.value)?\s*&&\s*!force\b/],
    ["loading && !reset", /\bloading(\.value)?\s*&&\s*!reset\b/],
    ["!recordsLoaded || force", /\brecordsLoaded\s*\|\|\s*force\b/],
    ["force || x == null", /\bforce\s*\|\|\s*[\w.]+\s*==\s*null\b/],
  ];
  for (const [name, re] of shapes) if (re.test(src)) return name;
  return null;
}

/**
 * Strip comments so a reader cannot be satisfied by prose.
 *
 * Three forms must all go, because the decoy only has to survive one of them:
 *
 * - a full line comment (`// …`, and the `* …` continuation lines of a
 *   block comment);
 * - a LINE comment that starts mid-line (`const x = 1; // useAutoRefresh(…)`);
 * - a block comment anywhere, including inline
 *   (`count /* useAutoRefresh(…) *\/ + 1`).
 *
 * Deliberately not a parser: strings containing `//` (a URL in a string) can
 * be clipped, which costs a reader only a false negative on that line — never
 * a false PASS, which is the direction that matters here. Callers that care
 * about string fidelity should not feed this function.
 */
export function withoutComments(src: string): string {
  const out: string[] = [];
  // Join the file into one buffer and walk it, so block comments that span
  // lines are removed as a unit.
  const text = src;
  let i = 0;
  let chunk = "";
  let quote: string | null = null;
  while (i < text.length) {
    const c = text[i]!;
    const next = text[i + 1];
    if (quote !== null) {
      chunk += c;
      if (c === "\\" && i + 1 < text.length) {
        chunk += text[i + 1];
        i += 2;
        continue;
      }
      if (c === quote) quote = null;
      i += 1;
      continue;
    }
    // Not inside a string: recognise comments first.
    if (c === "/" && next === "/") {
      // Line comment: drop to (not including) the newline.
      while (i < text.length && text[i] !== "\n") i += 1;
      continue;
    }
    if (c === "/" && next === "*") {
      const end = text.indexOf("*/", i + 2);
      i = end < 0 ? text.length : end + 2;
      continue;
    }
    if (c === '"' || c === "'" || c === "`") {
      quote = c;
    }
    chunk += c;
    i += 1;
  }
  out.push(chunk);
  return out.join("");
}
