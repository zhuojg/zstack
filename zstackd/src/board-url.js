// Observe the signals outside the live shards, including keyboard and summary changes.
const board = document.querySelector(".board-shell");
let currentTab = board.dataset.tab;

function syncUrl() {
  const { tab, project, q } = board.dataset;
  const params = new URLSearchParams();
  if (tab !== "Focus") params.set("tab", tab.toLowerCase().replaceAll(" ", "-"));
  if (project) params.set("project", project);
  if (q) params.set("q", q);
  const url = new URL(location.href);
  url.search = params;
  const method = tab === currentTab ? "replaceState" : "pushState";
  currentTab = tab;
  history[method]({ ...history.state, board: { tab, project, q } }, "", url);
}

syncUrl();
new MutationObserver(syncUrl).observe(board, {
  attributeFilter: ["data-tab", "data-project", "data-q"],
});

// Restore our entries in place before Topcoat handles full-page navigation.
window.addEventListener("popstate", event => {
  if (!event.state?.board) return;
  event.stopImmediatePropagation();
  currentTab = event.state.board.tab;
  board.dispatchEvent(new Event("restore"));
}, true);

// Keep live edits within the same UTF-8 byte limit as the search shard.
const search = document.getElementById("search-input");
search.addEventListener("input", () => {
  if (new TextEncoder().encode(search.value).length > 1024 || /[\0\uFFFD]/.test(search.value)) {
    search.value = board.dataset.q;
  }
}, true);
