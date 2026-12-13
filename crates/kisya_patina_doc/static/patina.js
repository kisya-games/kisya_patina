// patina doc: search over static/search-index.js, sidebar on narrow screens.
(() => {
  const root = document.currentScript.dataset.root;
  const index = window.PATINA_INDEX || [];
  const q = document.getElementById("search");
  const content = document.getElementById("content");
  const results = document.getElementById("results");
  const side = document.getElementById("side");
  const menu = document.getElementById("menu");
  const KINDS = {mod: "module", record: "record", interface: "interface", enum: "enum", type: "type", fn: "function", field: "field"};
  const esc = s => s.replace(/[&<>"]/g, c => ({"&": "&amp;", "<": "&lt;", ">": "&gt;", "\"": "&quot;"})[c]);
  let hits = [], sel = 0;

  // Lower is better: exact name, name prefix, name substring, path substring.
  const rank = (path, s) => {
    const p = path.toLowerCase(), name = p.slice(p.lastIndexOf(".") + 1);
    if (name === s) return 0;
    if (name.startsWith(s)) return 1;
    if (name.includes(s)) return 2;
    if (p.includes(s)) return 3;
    return -1;
  };

  const mark = () => results.querySelectorAll(".item").forEach((el, i) => el.classList.toggle("sel", i === sel));

  const search = () => {
    const raw = q.value.trim(), s = raw.toLowerCase();
    try { history.replaceState(null, "", s ? "?search=" + encodeURIComponent(raw) : location.pathname + location.hash); } catch {}
    if (!s) {
      results.classList.add("hide");
      content.classList.remove("hide");
      return;
    }
    hits = index
      .map(e => [rank(e[0], s), e])
      .filter(x => x[0] >= 0)
      .sort((a, b) => a[0] - b[0] || a[1][0].length - b[1][0].length || a[1][0].localeCompare(b[1][0]))
      .slice(0, 200)
      .map(x => x[1]);
    sel = 0;
    const rows = hits.map(([path, kind, href, summary]) =>
      `<div class="item"><a class="${kind}" href="${root}${href}">${esc(path)}</a>` +
      `<div class="summary"><span class="k">${KINDS[kind] || kind}</span>${esc(summary)}</div></div>`).join("");
    results.innerHTML = `<div class="title"><h1><span class="what">Results for</span> <span class="path">${esc(raw)}</span></h1></div>` +
      (hits.length ? `<div class="items">${rows}</div>` : `<p class="meta">Nothing found.</p>`);
    mark();
    content.classList.add("hide");
    results.classList.remove("hide");
  };

  q.addEventListener("input", search);
  q.addEventListener("keydown", e => {
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      if (!hits.length) return;
      e.preventDefault();
      sel = (sel + (e.key === "ArrowDown" ? 1 : hits.length - 1)) % hits.length;
      mark();
      results.querySelectorAll(".item")[sel].scrollIntoView({block: "nearest"});
    } else if (e.key === "Enter" && hits[sel]) {
      location.href = root + hits[sel][2];
    }
  });
  document.addEventListener("keydown", e => {
    const typing = /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement.tagName);
    if ((e.key === "s" || e.key === "S" || e.key === "/") && !typing && !e.ctrlKey && !e.metaKey && !e.altKey) {
      e.preventDefault();
      q.focus();
      q.select();
    } else if (e.key === "Escape") {
      if (q.value) { q.value = ""; search(); }
      q.blur();
      setMenu(false);
    }
  });
  const start = new URLSearchParams(location.search).get("search");
  if (start) { q.value = start; search(); }

  const setMenu = open => {
    side.classList.toggle("open", open);
    menu.setAttribute("aria-expanded", open);
  };
  menu.addEventListener("click", () => setMenu(!side.classList.contains("open")));
  side.addEventListener("click", e => { if (e.target.closest("a")) setMenu(false); });
})();
