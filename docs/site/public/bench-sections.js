// The collapsed sections of the benchmark result pages (`details.bench-section`, made by
// `src/plugins/bench-sections.ts`). Without this script the sections still open and close by hand.
// It opens the sections around the target of a link to an anchor (the table of contents, a link
// from another page, the result of a search) when the browser does not do it itself, and all of
// them for printing.
(function () {
  function openAround(id) {
    if (!id) return;
    var el = document.getElementById(decodeURIComponent(id));
    if (!el) return;
    var opened = false;
    for (var d = el.closest("details"); d; d = d.parentElement && d.parentElement.closest("details")) {
      if (!d.open) {
        d.open = true;
        opened = true;
      }
    }
    if (opened) el.scrollIntoView();
  }
  function onHash() {
    openAround(location.hash.slice(1));
  }
  addEventListener("hashchange", onHash);
  addEventListener("DOMContentLoaded", onHash);

  // A closed `details` does not print its content: open every section, and shut again the ones
  // that were closed.
  var closed = [];
  addEventListener("beforeprint", function () {
    closed = Array.prototype.filter.call(document.querySelectorAll("details.bench-section"), function (d) {
      return !d.open;
    });
    closed.forEach(function (d) {
      d.open = true;
    });
  });
  addEventListener("afterprint", function () {
    closed.forEach(function (d) {
      d.open = false;
    });
    closed = [];
  });
})();
