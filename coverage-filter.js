// The filter toggles of the coverage and capability pages. A group filters the rows of the table
// that follows it by the status in the row; a group with `data-scope="page"` filters every table
// after it and hides the sections (heading, summary and table) that have no row left. Without this
// script the toggles stay hidden and every row shows. An area in a `details` element is folded
// again by "all" and opened by any other filter.
(function () {
  document.documentElement.classList.add("cov-js");

  function tableAfter(group) {
    for (var el = group.nextElementSibling; el; el = el.nextElementSibling) {
      if (el.tagName === "TABLE") return el;
      var inner = el.querySelector && el.querySelector("table");
      if (inner) return inner;
    }
    return null;
  }

  // Every table after the group in the page content, with the section each one closes: the top
  // level element that holds it and the elements before it up to and with its heading.
  function sectionsAfter(group) {
    var content = group.closest(".sl-markdown-content") || document.body;
    var out = [];
    Array.prototype.forEach.call(content.querySelectorAll("table"), function (table) {
      if (!(group.compareDocumentPosition(table) & Node.DOCUMENT_POSITION_FOLLOWING)) return;
      var top = table;
      while (top.parentElement && top.parentElement !== content) top = top.parentElement;
      var parts = [top];
      for (var el = top.previousElementSibling; el; el = el.previousElementSibling) {
        if (el === group || el.contains(group) || el.tagName === "TABLE") break;
        parts.push(el);
        if (/^H[1-6]$/.test(el.tagName) || el.classList.contains("sl-heading-wrapper")) break;
      }
      out.push({ table: table, parts: parts });
    });
    return out;
  }

  function level(row) {
    var marked = row.querySelector("[data-level]");
    if (marked) return marked.getAttribute("data-level");
    var status = row.querySelector(".cov-status");
    if (!status) return "";
    var names = ["supported", "ignored", "warned", "error"];
    for (var i = 0; i < names.length; i++) {
      if (status.classList.contains("cov-" + names[i])) return names[i];
    }
    return "";
  }

  function wire(group) {
    var page = group.getAttribute("data-scope") === "page";
    var sections = page ? sectionsAfter(group) : [];
    var tables = page ? sections.map(function (s) { return s.table; }) : [tableAfter(group)];
    if (!tables.length || !tables[0]) return;
    var rows = [];
    tables.forEach(function (t) {
      rows = rows.concat(Array.prototype.slice.call(t.querySelectorAll("tbody tr")));
    });
    var buttons = Array.prototype.slice.call(group.querySelectorAll("button"));
    var status = document.createElement("span");
    status.className = "cov-sr";
    status.setAttribute("role", "status");
    group.appendChild(status);

    function apply(filter) {
      var shown = 0;
      rows.forEach(function (row) {
        var hide = filter !== "all" && level(row) !== filter;
        row.classList.toggle("cov-hidden", hide);
        if (!hide) shown++;
      });
      sections.forEach(function (s) {
        var empty = !s.table.querySelector("tbody tr:not(.cov-hidden)");
        s.parts.forEach(function (el) { el.classList.toggle("cap-hidden", empty); });
        // A filter opens the areas that have rows left; "all" folds them again.
        var area = s.table.closest("details");
        if (area) area.open = filter !== "all" && !empty;
      });
      buttons.forEach(function (b) {
        b.setAttribute("aria-pressed", String(b.dataset.filter === filter));
      });
      status.textContent = "Showing " + shown + " of " + rows.length;
    }

    buttons.forEach(function (b) {
      var n = b.dataset.filter === "all" ? rows.length
        : rows.filter(function (r) { return level(r) === b.dataset.filter; }).length;
      if (n === 0) b.disabled = true;
      b.addEventListener("click", function () { apply(b.dataset.filter); });
    });
    apply("all");
  }

  function init() {
    Array.prototype.forEach.call(document.querySelectorAll(".cov-filter"), wire);
  }
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
