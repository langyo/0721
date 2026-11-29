// Contract for the deployment default wiring: the brand `res` scheme is
// declared through hikari's page seam (`window.__celestiaDefaultTheme`)
// so a selection-less visitor lands on the brand floor instead of the
// stock factory scheme. Resolves through the SAME seam hikari's own
// `resolveDefaultTheme` reads — this test exercises the real function,
// not a reimplementation. The floor VALUES are pinned here too: the
// brand is a family member, so its page floors ride the softened family
// pairing, never the pure #FFFFFF / #000000 extremes.
import { beforeEach, describe, expect, it } from "vitest";

import { declareBrandDefault, registerBrandPresets, RES_THEME_ID, brandPresets } from "@/theme";
import { themePresets } from "@celestia-island/hikari";

/** The softened family floor pairing (hikari's stock default carries it too). */
const FAMILY_DARK_FLOOR = { r: 21, g: 24, b: 29 };
const FAMILY_LIGHT_FLOOR = { r: 246, g: 247, b: 249 };

describe("deployment default wiring", () => {
  beforeEach(() => {
    delete (window as unknown as { __celestiaDefaultTheme?: string }).__celestiaDefaultTheme;
    // Production wiring order: the brand row is installed into hikari's
    // exported table before any consumer reads it (main.ts does the same).
    registerBrandPresets();
  });

  it("declares the brand id on the page seam hikari reads", () => {
    // A floor-ruling change must always trip this declaration before any
    // default resolution — the seam is the single wiring point.
    // MUT:brand-default-seam
    declareBrandDefault();
    expect(
      (window as unknown as { __celestiaDefaultTheme?: string }).__celestiaDefaultTheme,
    ).toBe(RES_THEME_ID);
  });

  it("declares an id that resolves in the live preset table", () => {
    declareBrandDefault();
    const declared = (window as unknown as { __celestiaDefaultTheme?: string })
      .__celestiaDefaultTheme;
    // The seam is only honored when the id resolves — a dangling default
    // silently falls back to the factory scheme again. MUT:brand-default-seam
    expect(themePresets[declared as string]).toBeDefined();
    expect(brandPresets[declared as string]).toBeDefined();
  });

  it("keeps the factory scheme selectable beside the brand", () => {
    declareBrandDefault();
    // The design keeps hikari's stock `default` in the table (personal
    // installs pick it in the picker); only the DEFAULT moves to the brand.
    // MUT:brand-factory-row-kept
    expect(themePresets["default"]).toBeDefined();
    expect(Object.keys(themePresets)).toContain(RES_THEME_ID);
  });

  it("carries the softened family floors on both brand schemes", () => {
    // The brand row is a family member: its page floors must sit on the
    // same softened pair as the stock default, not drift back onto the
    // scale's extremes (the pure white / near-black-sea literals this
    // wave retired). A floor edit that misses either scheme trips here.
    // MUT:brand-floor-pairing
    const res = brandPresets[RES_THEME_ID];
    expect(res.dark.background).toEqual(FAMILY_DARK_FLOOR);
    expect(res.light.background).toEqual(FAMILY_LIGHT_FLOOR);
  });

  it("keeps the brand floors equal to the stock default's", () => {
    // Cross-check against the resolved hikari line: the family pairing is
    // an upstream fact, so a host that drifts off it is the bug — this
    // pins the brand to whatever the installed hikari ships rather than
    // to a second copy of the numbers.
    // MUT:brand-floor-pairing
    const res = brandPresets[RES_THEME_ID];
    const stock = themePresets["default"];
    expect(res.dark.background).toEqual(stock.dark.background);
    expect(res.light.background).toEqual(stock.light.background);
  });
});
