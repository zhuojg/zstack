document.getElementById("theme-toggle").addEventListener("click", () => {
  const root = document.documentElement;
  const next = getComputedStyle(root).colorScheme === "dark" ? "light" : "dark";
  root.classList.remove("light", "dark");
  root.classList.add(next);
  document.cookie = `zstack_theme=${next}; Path=/; Max-Age=31536000; SameSite=Lax`;
});
