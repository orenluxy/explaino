// Test page script (plain JS, external file: CSP bans inline). Mirrors ui/theme/theme.ts.
(function () {
  var root = document.documentElement;
  var q = new URLSearchParams(location.search);
  function apply(k, v) {
    if (k === "theme") { if (v === "light" || v === "dark") root.setAttribute("data-theme", v); else root.removeAttribute("data-theme"); }
    if (k === "glass") { if (v === "reduced" || v === "off") root.setAttribute("data-glass", v); else root.removeAttribute("data-glass"); }
    if (k === "noglass") { root.classList.toggle("no-glass", v === "1"); }
    if (k === "dir") { root.setAttribute("dir", v === "ltr" ? "ltr" : "rtl"); root.setAttribute("lang", v === "ltr" ? "en" : "he"); }
    show();
  }
  function show() {
    document.getElementById("state").textContent =
      "theme=" + (root.getAttribute("data-theme") || "system") + " dir=" + root.dir +
      " glass=" + (root.getAttribute("data-glass") || "full") + (root.classList.contains("no-glass") ? " +no-glass" : "") +
      " scheme=" + (matchMedia("(prefers-color-scheme: dark)").matches ? "os-dark" : "os-light");
  }
  ["theme", "dir", "glass", "noglass"].forEach(function (k) { if (q.has(k)) apply(k, q.get(k)); });
  document.addEventListener("click", function (e) {
    var b = e.target.closest && e.target.closest("[data-set]");
    if (!b) return;
    var kv = b.getAttribute("data-set").split("=");
    apply(kv[0], kv[1]);
  });
  show();
})();
