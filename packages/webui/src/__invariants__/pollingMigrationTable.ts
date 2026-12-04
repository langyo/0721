/**
 * The page-level disposition table for the retired refresh button
 * (2026-12-03 family ruling: 刷新按钮全家族退役).
 *
 * Every view that called the now-deleted local `usePageRefresh` fork is
 * listed here with the ONE disposition it got. The pin in
 * `pollCensus.test.ts` checks each row against the source, so the table
 * cannot drift from the tree.
 *
 * MAINTAINED BY HAND — there is no generator. The roster was taken from
 * `git grep -l "usePageRefresh(" 390722d -- packages/webui/src` — the fixed
 * branch point (`390722d`, the #76 merge, parent of the migration PR) —
 * minus the fork's own module and its test. It is deliberately NOT derived
 * from `origin/master`: that ref is a moving target, and it holds the calls
 * only until this migration lands (measured: 10 view hits at `390722d`, 0 at
 * the merge `c4a2ea1`; raw grep counts including this census's own files are
 * 13 and 2), so a pin reading it goes green only by accident.
 * From then on the TESTS are the authority: a page added or dropped here
 * without a matching source change fails `MUT:table-drift`.
 *
 * Two dispositions:
 *
 * - POLLED_PAGES — list / read-only pages. Their data changes under the
 *   operator (another tab, another actor, a background job), so they keep
 *   themselves current on the family period and their failure is the
 *   bottom-left status light's verdict.
 * - NON_POLLING_PAGES — form / settings pages. Their data IS the
 *   operator's draft: a background poll would call the page's `fill()` over
 *   the form mid-edit and wipe what is being typed. They re-read on mount
 *   and after their own saves.
 */
export const POLLED_PAGES = [
  "views/BucketsView.tsx",
  "views/FilesView.tsx",
  "views/KeysView.tsx",
  "views/PortalView.tsx",
  "views/ProvidersView.tsx",
  "views/SharesView.tsx",
  "views/TimelineView.tsx",
  "views/UnregisteredView.tsx",
  "views/UsersView.tsx",
] as const;

export const NON_POLLING_PAGES = [
  "views/SettingsView.tsx",
] as const;

/**
 * Pages whose poll MUST pass the literal `true`, with the reason. Two
 * distinct shapes — both mean "a force-less call does not hit the wire",
 * and the census re-derives which one a page has from its source:
 *
 * - `reentrancy` — the reader opens with `if (loading && !reset) return`
 *   (`UsersView`). The guard makes a bare call a no-op while a fetch is in
 *   flight, and `reset` is the only thing that defeats it.
 * - `reset` — `load(reset)` carries no guard, but a bare call means
 *   `reset = false`, which APPENDS the next page onto the roster
 *   (`PortalView`, `TimelineView`). Polling must always be the
 *   `true` (offset-0) form, never the append.
 *
 * The other six polls call a `load()` with no parameters, which
 * unconditionally re-reads (`BucketsView`, `FilesView`, `KeysView`,
 * `ProvidersView`, `SharesView`, `UnregisteredView`) — they pass nothing,
 * and the census asserts that too.
 */
export type ForceReason = "reentrancy" | "reset" | "reset-depth-preserving";

/**
 * The THREE force forms. `reset-depth-preserving` is the paginated pages'
 * form and exists because of what `reset` alone got wrong (R2 S1-②): the
 * reset branch assigns `rows = page.items`, so an offset-0 window of
 * `PAGE_SIZE` rows CUT whatever the operator pulled in with Load more —
 * 60 on screen became 30 on the next beat, and the page's own
 * `reset && selected` guard dropped the open detail row. Since the poll must
 * use the `true` form (a bare call appends), the fix is inside the reload:
 * an offset-0 poll re-reads as many ROWS as are already on screen.
 *
 * The census re-derives all three from source, and for the depth-preserving
 * form it requires `keep` to appear in the FETCH's argument position
 * (`list*(…, reset ? keep : …)`) — a declared-but-unused `keep` leaves the
 * truncation in place, so a declaration-only check would be green on a broken
 * page.
 */
export const FORCE_GUARDED_PAGES: Record<string, ForceReason> = {
  "views/PortalView.tsx": "reset-depth-preserving",
  "views/TimelineView.tsx": "reset-depth-preserving",
  "views/UsersView.tsx": "reset-depth-preserving",
};

/**
 * Pages whose poll MUST pass the literal `true` while their reader is a
 * `clear-toast-on-failure` page: these fetch through a `load()` that
 * swallows failures into a toast and therefore carry a dedicated poll
 * verdict ref (`pollError` / `loadError`) the status light reads.
 *
 * Listed separately from FORCE_GUARDED_PAGES on purpose — they are two
 * different facts about a page (does the beat reach the wire / does the
 * light learn it failed), and a page can have either without the other.
 */
export const POLL_ERROR_SOURCES: Record<string, string> = {
  "views/BucketsView.tsx": "error",
  "views/FilesView.tsx": "pollError",
  "views/KeysView.tsx": "error",
  "views/PortalView.tsx": "loadError",
  "views/ProvidersView.tsx": "loadError",
  "views/SharesView.tsx": "error",
  "views/UnregisteredView.tsx": "error",
  "views/UsersView.tsx": "loadError",
};
