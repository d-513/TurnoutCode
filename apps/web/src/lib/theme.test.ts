import { beforeEach, describe, expect, it } from "vitest";
import {
  cycleTheme,
  getThemePreference,
  isDark,
  resetThemeForTest,
  setThemePreference,
  subscribeTheme,
  THEME_STORAGE_KEY,
} from "./theme";

beforeEach(() => {
  localStorage.clear();
  delete document.documentElement.dataset.theme;
  resetThemeForTest();
});

describe("theme", () => {
  it("defaults to system and switches cleanly between light, dark, and system", () => {
    expect(getThemePreference()).toBe("system");

    setThemePreference("dark");
    expect(getThemePreference()).toBe("dark");
    expect(isDark()).toBe(true);
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBe("dark");

    setThemePreference("light");
    expect(getThemePreference()).toBe("light");
    expect(isDark()).toBe(false);
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBe("light");

    setThemePreference("system");
    expect(getThemePreference()).toBe("system");
    expect(localStorage.getItem(THEME_STORAGE_KEY)).toBeNull();
  });

  it("cycles system -> light -> dark -> system and notifies subscribers", () => {
    let calls = 0;
    const unsub = subscribeTheme(() => calls++);
    expect(cycleTheme()).toBe("light");
    expect(cycleTheme()).toBe("dark");
    expect(cycleTheme()).toBe("system");
    expect(calls).toBe(3);
    unsub();
  });
});
