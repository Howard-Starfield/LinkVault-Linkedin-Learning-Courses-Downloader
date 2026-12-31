import { invoke } from "@tauri-apps/api/core";

const sections = {
  home: "",
  downloads: "LinkedIn Learning",
  "linkedin-history": "LinkedIn Learning  /  History",
  coursera: "Coursera",
  "coursera-history": "Coursera  /  History",
  "newspaper-download": "Newspapers  /  Downloads",
  "newspaper-library": "Newspapers  /  Library",
  "newspaper-clippings": "Newspapers  /  Clippings",
  youtube: "YouTube",
  "youtube-history": "YouTube  /  History"
};

export type AppView = keyof typeof sections;

export function syncWindowAppearance(theme: "light" | "dark", view: AppView) {
  const contrast = window.matchMedia("(forced-colors: active)");
  const update = () => {
    const style = getComputedStyle(document.documentElement);
    const colors = [style.backgroundColor, style.color].map(value =>
      value.match(/^rgb\((\d+), (\d+), (\d+)\)$/)?.slice(1).map(Number));
    void invoke<void>("style_main_window", {
      dark: theme === "dark",
      section: sections[view],
      colors: contrast.matches || colors.includes(undefined) ? null : colors
    }).catch(() => console.warn("LinkedVault could not update the native title bar."));
  };
  update();
  contrast.addEventListener("change", update);
  return () => contrast.removeEventListener("change", update);
}
