export type ThemePref = "system" | "light" | "dark";

export function getThemePref(): ThemePref {
  try {
    return (localStorage.getItem("drix.theme") as ThemePref) || "system";
  } catch {
    return "system";
  }
}

export function applyTheme(pref: ThemePref) {
  try {
    localStorage.setItem("drix.theme", pref);
  } catch {
    /* ignore */
  }
  const dark = pref === "dark" || (pref === "system" && window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.dataset.theme = dark ? "dark" : "light";
}

export function watchSystemTheme() {
  const m = window.matchMedia("(prefers-color-scheme: dark)");
  m.addEventListener("change", () => {
    if (getThemePref() === "system") applyTheme("system");
  });
}
