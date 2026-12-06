import { describe, expect, it } from "vitest";

import {
  gitIdentity,
  identityFromEnv,
  parseIdentityToken,
  resolveBuildIdentity,
} from "@/lib/buildIdentity";

/**
 * Build-identity parse rules (family rule: the footer shows
 * `<semver> <branch>:<hash7>`).
 *
 * The shape check guards the CONTAINER path — a malformed
 * `PANEL_BUILD_IDENTITY` build-arg must fall THROUGH the ladder rather than
 * bake a bogus identity into a shipped image. That failure is invisible in
 * any build/test gate (the bundle simply carries the wrong string), so it is
 * pinned here directly.
 *
 * MUT:identity-shape-off — making `parseIdentityToken` accept anything
 * reddens the rejection table below.
 */
describe("parseIdentityToken", () => {
  it("accepts the family shape", () => {
    expect(parseIdentityToken("master:deadbee")).toBe("master:deadbee");
    expect(parseIdentityToken("  master:deadbee\n")).toBe("master:deadbee");
    expect(parseIdentityToken("feature-x:0123abc")).toBe("feature-x:0123abc");
    // MUT:floor-pinned-from-both-sides — 7 hex is the floor's ACCEPT edge
    // (the reject table carries `c0736c`, one below). The OTHER 7-hex accept
    // vectors (`deadbee`, `0123abc`) also redden a floor of 8; this row is
    // the INTENTIONAL boundary marker beside its reject twin, so the floor
    // is pinned by design rather than by coincidence of vector lengths.
    expect(parseIdentityToken("master:c0736c3")).toBe("master:c0736c3");
  });

  it("normalises the benign shapes", () => {
    // A trailing colon on the branch and an uppercase hash both collapse.
    expect(parseIdentityToken("master::deadbee")).toBe("master:deadbee");
    // MUT:doubled-separator-in-env — the container hand-off goes through the
    // SAME parser as the literal vectors above, so a `::` in a real
    // PANEL_BUILD_IDENTITY must canonicalize too (a raw passthrough baked
    // `release:stable::…` on the panel while the engine printed single-colon).
    expect(parseIdentityToken("release:stable::c0736c3")).toBe("release:stable:c0736c3");
    // MUT:agrees-with-the-server-parser — the engine row reads the same
    // hand-off through the Rust parser, which strips TRAILING COLONS and
    // nothing else. These vectors are the differential set: every value here
    // is what the Rust parser answers too (its test carries the same rows).
    // A `.trim()` added on either side alone would print two different
    // branch names for one build.
    expect(parseIdentityToken("foo :0123456")).toBe("foo :0123456");
    expect(parseIdentityToken("a b :c0736c3")).toBe("a b :c0736c3");
    expect(parseIdentityToken(":: :0123456")).toBe(":: :0123456");
  });

  it("rejects anything that is not <branch>:<7..40 lowercase hex>", () => {
    const rejected = [
      "master:XYZ", // not hex
      "master:abc", // too short
      // MUT:floor-pinned-at-7 — one BELOW the floor: the server parser's
      // `refuses_every_malformed_shape…` carries this same row (6 hex). A
      // floor of 6 on either side alone would bake a 6-char identity on one
      // row and fall through to git on the other.
      "master:c0736c",
      "master:ABCDEF1", // uppercase
      "master:0123456789abcdef0123456789abcdef01234567a", // 41 chars, too long
      ":deadbee", // no branch
      "deadbee", // no separator
      "", // empty
      "master:", // no hash
    ];
    for (const raw of rejected) {
      expect(parseIdentityToken(raw), `should reject ${JSON.stringify(raw)}`).toBeUndefined();
    }
  });
});

describe("identityFromEnv", () => {
  it("reads the container hand-off and shape-checks it", () => {
    expect(identityFromEnv({ PANEL_BUILD_IDENTITY: "master:deadbee" })).toBe("master:deadbee");
    expect(identityFromEnv({ PANEL_BUILD_IDENTITY: "master:XYZ" })).toBeUndefined();
    expect(identityFromEnv({ PANEL_BUILD_IDENTITY: "   " })).toBeUndefined();
    expect(identityFromEnv({})).toBeUndefined();
    // MUT:raw-passthrough-refused — identityFromEnv must return the
    // CANONICAL token, never the raw env text: a `::` in a real
    // PANEL_BUILD_IDENTITY baked verbatim on the panel while the engine
    // printed single-colon is the two-row drift this pair prevents.
    expect(
      identityFromEnv({ PANEL_BUILD_IDENTITY: "release:stable::c0736c3" }),
    ).toBe("release:stable:c0736c3");
    // MUT:priority-matches-the-server — when BOTH are set the hand-off wins,
    // exactly as the server's ladder does (`packages/server/src/build_identity.rs`).
    // The panel currently never sees the alias, so a flipped priority here is
    // unreachable today — which is precisely why it needed a vector: the two
    // sides must not disagree the moment the alias reaches a build env.
    expect(
      identityFromEnv({
        PANEL_BUILD_IDENTITY: "master:deadbee",
        I0721_BUILD_IDENTITY: "feat:x:0a1b2c3",
      }),
    ).toBe("master:deadbee");
  });
});

describe("resolveBuildIdentity ladder", () => {
  it("prefers the env hand-off over git", () => {
    // MUT:identity-env-precedes-git — BOTH arms must be able to answer, or the
    // order is untestable: with the bogus root below, `gitIdentity` returns
    // undefined, so a git-first ladder would fall through to the env and
    // answer the SAME value — green either way. The real-root case at the end
    // is what actually pins the order.
    const prev = process.env.PANEL_BUILD_IDENTITY;
    process.env.PANEL_BUILD_IDENTITY = "master:deadbee";
    try {
      expect(resolveBuildIdentity("/nonexistent-repo-root")).toBe("master:deadbee");
    } finally {
      if (prev === undefined) delete process.env.PANEL_BUILD_IDENTITY;
      else process.env.PANEL_BUILD_IDENTITY = prev;
    }
    // The discriminating case: a root that IS a repository, so `gitIdentity`
    // answers. The env must still win — a git-first ladder would answer the
    // repo's own identity here instead.
    const liveRoot = process.cwd();
    const fromGit = gitIdentity(liveRoot);
    expect(fromGit, "fixture: the root must be a repository").toBeDefined();
    expect(fromGit).not.toBe("master:deadbee");
    process.env.PANEL_BUILD_IDENTITY = "master:deadbee";
    try {
      const resolved = resolveBuildIdentity(liveRoot);
      expect(resolved, "the env hand-off WINS over a live git answer").toBe("master:deadbee");
      expect(resolved).not.toBe(fromGit);
    } finally {
      if (prev === undefined) delete process.env.PANEL_BUILD_IDENTITY;
      else process.env.PANEL_BUILD_IDENTITY = prev;
    }
  });

  it("falls back to undefined when neither arm can answer", () => {
    const prev = process.env.PANEL_BUILD_IDENTITY;
    delete process.env.PANEL_BUILD_IDENTITY;
    try {
      expect(resolveBuildIdentity("/nonexistent-repo-root")).toBeUndefined();
    } finally {
      if (prev !== undefined) process.env.PANEL_BUILD_IDENTITY = prev;
    }
  });
});
