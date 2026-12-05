import { describe, expect, it } from "vitest";

// The engine row of the status bar (family rule): `<semver> <branch>:<hash7>`
// — the SAME identity shape the panel row bakes at vite time, so two builds
// of the same release are distinguishable on both rows. The identity rides
// `/api/health`'s `build_identity` and lands in the bar's `engineBuildHash`
// slot; an absent identity degrades to the bare version rather than
// inventing a branch name.
//
// MUT:engine-identity-stamp — dropping the `build_identity` read (the defect
// this fixes: the row printed a bare `0.4.0` while the panel printed
// `0.4.0 master:<hash>`) reddens the first case.

import { hkMergeVersionDisplay } from "@celestia-island/hikari";
import { engineHealthFromReport, type HealthResponse } from "./useEngineHealth";

const report = (overrides: Partial<HealthResponse> = {}): HealthResponse => ({
  status: "ok",
  version: "0.4.0",
  config_source: "default",
  ...overrides,
});

describe("engineHealthFromReport", () => {
  it("hands the build identity to the bar as the engine stamp", () => {
    const health = engineHealthFromReport(
      report({ build_identity: "master:c0736c3" }),
    );
    expect(health.engineVersion).toBe("0.4.0");
    expect(health.engineBuildHash).toBe("master:c0736c3");
    expect(health.network).toBeNull();
  });

  it("degrades to the bare version when the binary carries no identity", () => {
    // The ts-rs field is `Option<&str>`: absent and explicit null are the
    // same fact — no git metadata and no container hand-off.
    for (const absent of [undefined, null] as const) {
      const health = engineHealthFromReport(
        report({ build_identity: absent as HealthResponse["build_identity"] }),
      );
      expect(health.engineVersion).toBe("0.4.0");
      expect(health.engineBuildHash).toBeNull();
    }
  });

  it("renders the SAME row shape the panel row renders, through the family merge", () => {
    // MUT:engine-row-merges-like-the-panel — the two rows of the status bar
    // are merged by ONE rule (`hkMergeVersionDisplay`); the slot assertions
    // above prove the mapping, this proves the RENDERED row. A slot swap
    // that still handed both strings over would invert the token order here.
    const health = engineHealthFromReport(
      report({ build_identity: "master:c0736c3" }),
    );
    expect(hkMergeVersionDisplay(health.engineVersion!, health.engineBuildHash ?? undefined)).toBe(
      "0.4.0 master:c0736c3",
    );
    const bare = engineHealthFromReport(report());
    expect(hkMergeVersionDisplay(bare.engineVersion!, bare.engineBuildHash ?? undefined)).toBe("0.4.0");
  });

  it("never lets an empty string pose as an identity", () => {
    const health = engineHealthFromReport(report({ build_identity: "" }));
    expect(health.engineBuildHash).toBeNull();
  });
});
