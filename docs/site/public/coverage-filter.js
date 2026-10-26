// The filter toggles of the coverage pages. Each group filters the table that follows it by the
// status in the row. Without this script the toggles stay hidden and every row shows.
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

  function level(row) {
    var status = row.querySelector(".cov-status");
    if (!status) return "";
    var names = ["supported", "ignored", "warned", "error"];
    for (var i = 0; i < names.length; i++) {
      if (status.classList.contains("cov-" + names[i])) return names[i];
    }
    return "";
  }

  function wire(group) {
    var table = tableAfter(group);
    if (!table) return;
    var rows = Array.prototype.slice.call(table.querySelectorAll("tbody tr"));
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
