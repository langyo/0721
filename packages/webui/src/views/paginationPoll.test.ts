import { flushPromises, mount } from "@vue/test-utils";
import { createPinia, setActivePinia } from "pinia";
import { createMemoryHistory, createRouter } from "vue-router";
import { defineComponent, h } from "vue";
import { afterEach, describe, expect, it, vi } from "vitest";

/**
 * The paginated pages' poll contract (R2 S1-②).
 *
 * These pages page by OFFSET and expose a Load more button. `load(reset)`
 * assigns `rows = page.items` on the reset branch, so pointing
 * `useAutoRefresh` at `load(true)` — the form a poll MUST use, because
 * `load(false)` appends — silently TRUNCATES the roster: an operator who
 * pulled in the second page (rows 1–60) lost the tail on the next beat, and
 * an open detail row was cleared by the page's own `reset && selected`
 * guard.
 *
 * Baseline had no timer at all (the retired `usePageRefresh` registered a
 * button, never a schedule), so this is a regression introduced BY the poll
 * migration and no pre-existing test could see it.
 *
 * Contract pinned here: one family poll period (a) leaves the already-loaded
 * rows on screen and (b) really re-reads from the top, so a row that appeared
 * in the meantime shows up.
 */

const listFilesMock = vi.fn();
const listTimelineMock = vi.fn();
const listUsersMock = vi.fn();

vi.mock("@/api", () => ({
  listFiles: (...a: unknown[]) => listFilesMock(...a),
  listUsers: (...a: unknown[]) => listUsersMock(...a),
  uploadFile: vi.fn(),
  deleteFile: vi.fn(),
  createFolder: vi.fn(),
  renameFile: vi.fn(),
  moveFile: vi.fn(),
  listTimeline: (...a: unknown[]) => listTimelineMock(...a),
}));
vi.mock("@/api/buckets", () => ({ listBuckets: vi.fn().mockResolvedValue({ buckets: [] }) }));
vi.mock("@/api/files", () => ({
  listFolder: vi.fn(),
  deleteFile: vi.fn(),
  quotaGet: vi.fn().mockResolvedValue({ used_bytes: 0, quota_bytes: null }),
  renameFile: vi.fn(),
  moveFile: vi.fn(),
  listTimeline: (...a: unknown[]) => listTimelineMock(...a),
  shareCreate: vi.fn(),
  shareList: vi.fn(),
  shareDelete: vi.fn(),
  chain: vi.fn().mockResolvedValue([]),
}));

import PortalView from "./PortalView";
import TimelineView from "./TimelineView";
import UsersView from "./UsersView";
import { PAGE_POLL_INTERVAL_MS, provideActionBar } from "@celestia-island/hikari";
import { createAppI18n } from "@/i18n";
import type { FileDto, UserDto } from "@/types";

const i18n = createAppI18n();

function file(id: string): FileDto {
  return {
    id,
    owner_id: "u1",
    name: `${id}.webp`,
    kind: "image",
    mime: "image/webp",
    size: 2048,
    sha256: id,
    original_name: `${id}-original.webp`,
    url: `/media/${id}`,
    created_at: "2026-11-01T10:00:00Z",
  };
}

/** `n` rows starting at `from`, as an offset window would return them. */
function windowOf(from: number, n: number): FileDto[] {
  return Array.from({ length: n }, (_, i) => file(`f${from + i}`));
}

/** AUsersView row — it renders `display_name`/`username`, not a filename. */
function userRow(id: string): UserDto {
  return {
    id,
    username: `u-${id}`,
    display_name: `DN-${id}`,
    role: "member",
    created_at: "2026-11-01T10:00:00Z",
  } as UserDto;
}

function userWindow(from: number, n: number): UserDto[] {
  return Array.from({ length: n }, (_, i) => userRow(`f${from + i}`));
}

let wrapper: ReturnType<typeof mount> | null = null;

afterEach(() => {
  wrapper?.unmount();
  wrapper = null;
  vi.useRealTimers();
  listFilesMock.mockReset();
  listTimelineMock.mockReset();
  listUsersMock.mockReset();
});

async function mountWith(View: Parameters<typeof mount>[0]) {
  const pinia = createPinia();
  setActivePinia(pinia);
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [
      { path: "/", component: { template: "<div/>" } },
      { path: "/files/:folderId?", component: { template: "<div/>" } },
    ],
  });
  await router.push("/");
  await router.isReady();
  const Harness = defineComponent({
    setup() {
      provideActionBar();
      return () => h(View as never);
    },
  });
  // Fake timers BEFORE the mount: hikari's interval bus stamps its first due
  // time from the clock it sees at registration, so a clock installed after
  // the mount leaves that time unreachable and no beat ever lands
  // (measured: after-mount 0 beats, before-mount 1).
  vi.useFakeTimers();
  const w = mount(Harness, { global: { plugins: [pinia, router, i18n] } });
  await flushPromises();
  return w;
}

describe("paginated pages keep their depth across a poll", () => {
  it("MUT:portal-poll-truncates — one beat keeps the rows Load more pulled in", async () => {
    listFilesMock
      // mount: first page
      .mockResolvedValueOnce({ total: 90, offset: 0, limit: 30, items: windowOf(0, 30) })
      // Load more: second page
      .mockResolvedValueOnce({ total: 90, offset: 30, limit: 30, items: windowOf(30, 30) })
      // The beat: offset 0, and the ROW COUNT IS DRIVEN BY THE REQUESTED
      // LIMIT — a real window honours `limit`. Making the mock mirror that is
      // what gives this pin teeth: a bare `listFiles(0, PAGE_SIZE)` then
      // genuinely comes back with 30 rows instead of a hard-coded 60, so the
      // truncation the mutation reintroduces is visible.
      .mockImplementation((offset: number, limit: number) => {
        const n = Math.min(limit, 90);
        const rows = [file("fresh"), ...windowOf(0, n - 1)];
        return Promise.resolve({ total: 90, offset, limit, items: rows });
      });

    wrapper = await mountWith(PortalView);
    expect(wrapper.findAll(".portal-tile").length).toBe(30);

    const more = wrapper
      .findAll("button")
      .find((b) => (b.text() ?? "").includes(i18n.global.t("common.actions.loadMore")));
    expect(more, "the Load more button").toBeTruthy();
    await more!.trigger("click");
    await flushPromises();
    expect(wrapper.findAll(".portal-tile").length).toBe(60);

    // One family poll period.
    vi.advanceTimersByTime(PAGE_POLL_INTERVAL_MS + 10);
    await flushPromises();
    await flushPromises();

    // MUT:portal-poll-truncates — reverting `load` to a bare offset-0 window
    // (`limit: PAGE_SIZE`) drops this to 30.
    expect(
      wrapper.findAll(".portal-tile").length,
      "the poll must not truncate rows the operator already loaded",
    ).toBeGreaterThanOrEqual(60);
    // …and the beat really did re-read from the top. The tile prints the
    // ORIGINAL name when the row has one (PortalView's `file.original_name
    // || file.name`), so match on the row id that name carries.
    // Read the ROW elements, not `wrapper.text()` (VTU truncates that).
    expect(
      wrapper.findAll(".portal-tile").some((t) => t.text().includes("fresh-original.webp")),
    ).toBe(true);
  });

  it("MUT:timeline-poll-truncates — TimelineView's poll keeps the loaded rows", async () => {
    // Same contract as the Portal case. Kept as its OWN case on purpose:
    // Timeline has a separate `load(reset)` (different fetch, different
    // pager), so a revert there is invisible to the Portal pin — an earlier
    // cut of this file declared a `listTimelineMock` and never used it, and
    // reverting Timeline alone left the whole suite green.
    listTimelineMock.mockImplementation((offset: number, limit: number) => {
      // Arg-driven: offset 0 = a top window (carries the brand-new row),
      // any later offset = the next slice. Order-independent, so it does not
      // matter whether a beat or the Load more click consumes the call.
      const n = Math.min(limit, 90);
      const items =
        offset === 0 ? [file("fresh"), ...windowOf(0, n - 1)] : windowOf(offset, n);
      return Promise.resolve({ total: 90, offset, limit, items });
    });

    wrapper = await mountWith(TimelineView);
    expect(wrapper.findAll(".tile-btn").length).toBe(40);

    const more = wrapper
      .findAll("button")
      .find((b) => (b.text() ?? "").includes(i18n.global.t("common.actions.loadMore")));
    expect(more, "the Load more button").toBeTruthy();
    await more!.trigger("click");
    await flushPromises();
    expect(wrapper.findAll(".tile-btn").length).toBe(80);

    vi.advanceTimersByTime(PAGE_POLL_INTERVAL_MS + 10);
    await flushPromises();
    await flushPromises();

    // MUT:timeline-poll-truncates — a bare offset-0 window of `PAGE` rows
    // drops this back to 40.
    expect(
      wrapper.findAll(".tile-btn").length,
      "the poll must not truncate rows the operator already loaded",
    ).toBeGreaterThanOrEqual(80);
    expect(
      wrapper.findAll(".tile-btn").some((t) => t.text().includes("fresh-original.webp") ||
        (t.attributes("aria-label") ?? "").includes("fresh-original.webp")),
    ).toBe(true);
  });

  it("MUT:users-poll-truncates — UsersView's poll keeps the loaded rows", async () => {
    // The third pager (`listUsers`, offset/PAGE_SIZE, re-entrancy guard).
    listUsersMock.mockImplementation((offset: number, limit: number) => {
      const n = Math.min(limit, 90);
      const items =
        offset === 0 ? [userRow("fresh"), ...userWindow(0, n - 1)] : userWindow(offset, n);
      return Promise.resolve({ total: 90, offset, limit, items });
    });

    wrapper = await mountWith(UsersView);
    expect(wrapper.findAll("tbody tr").length).toBe(30);

    const more = wrapper
      .findAll("button")
      .find((b) => (b.attributes("aria-label") ?? "") === i18n.global.t("common.actions.loadMore"));
    expect(more, "the Load more button").toBeTruthy();
    await more!.trigger("click");
    await flushPromises();
    expect(wrapper.findAll("tbody tr").length).toBe(60);

    vi.advanceTimersByTime(PAGE_POLL_INTERVAL_MS + 10);
    await flushPromises();
    await flushPromises();

    // MUT:users-poll-truncates — a bare offset-0 window of `PAGE_SIZE` rows
    // drops this back to 30.
    expect(
      wrapper.findAll("tbody tr").length,
      "the poll must not truncate rows the operator already loaded",
    ).toBeGreaterThanOrEqual(60);
    expect(wrapper.findAll("tbody tr").some((r) => r.text().includes("DN-fresh"))).toBe(true);
  });
});
