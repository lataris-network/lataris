import { describe, expect, it } from "vitest";
import { EMPTY_FORM, endOfDay, formFromParams, isFiltering, paramsFromForm, startOfDay, toFilter } from "./historyfilter";

describe("the history search", () => {
  it("keeps the form in the page address and reads it back", () => {
    const form = { q: "rent", dir: "out" as const, from: "2026-12-01", to: "2026-12-31", min: "1", max: "20.5" };
    const params = paramsFromForm(form);
    expect(params.toString()).toBe("q=rent&dir=out&from=2026-12-01&to=2026-12-31&min=1&max=20.5");
    expect(formFromParams(params)).toEqual(form);
    expect(paramsFromForm(EMPTY_FORM).toString()).toBe("");
    expect(formFromParams(new URLSearchParams("page=3&dir=sideways"))).toEqual(EMPTY_FORM);
  });

  it("knows when it is searching", () => {
    expect(isFiltering(EMPTY_FORM)).toBe(false);
    expect(isFiltering({ ...EMPTY_FORM, q: "  " })).toBe(false);
    expect(isFiltering({ ...EMPTY_FORM, dir: "in" })).toBe(true);
  });

  it("turns the fields into the parameters of listtransactions", () => {
    const r = toFilter({ q: " rent ", dir: "in", from: "2026-12-01", to: "2026-12-31", min: "1.50", max: "20" });
    expect(r.ok).toBe(true);
    if (!r.ok) return;
    expect(r.filter).toMatchObject({ query: "rent", direction: "in", min_amount: "1.5", max_amount: "20" });
    expect(r.filter.since).toBe(startOfDay("2026-12-01"));
    expect(r.filter.until).toBe(endOfDay("2026-12-31"));
    expect((r.filter.until ?? 0) - (r.filter.since ?? 0)).toBeGreaterThanOrEqual(30 * 86_400 + 86_399 - 3_600);
    expect(toFilter(EMPTY_FORM)).toEqual({ ok: true, filter: {} });
  });

  it("covers a whole day from its first second to its last", () => {
    expect((endOfDay("2026-06-15") ?? 0) - (startOfDay("2026-06-15") ?? 0)).toBeGreaterThanOrEqual(86_399 - 3_600);
    expect(startOfDay("2026-02-30")).toBeNull();
    expect(startOfDay("12/31/2026")).toBeNull();
    expect(startOfDay("2026-13-01")).toBeNull();
  });

  it("says what is wrong, field by field", () => {
    const bad = toFilter({ ...EMPTY_FORM, from: "yesterday", min: "x", max: "0" });
    expect(bad.ok).toBe(false);
    if (bad.ok) return;
    expect(Object.keys(bad.errors).sort()).toEqual(["from", "max", "min"]);
    const backwards = toFilter({ ...EMPTY_FORM, from: "2026-12-31", to: "2026-12-01" });
    expect(backwards.ok ? null : backwards.errors.to).toMatch(/before the start/);
    const flipped = toFilter({ ...EMPTY_FORM, min: "5", max: "2" });
    expect(flipped.ok ? null : flipped.errors.max).toMatch(/below/);
  });
});
