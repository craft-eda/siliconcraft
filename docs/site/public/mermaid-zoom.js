// Mermaid diagrams: a button (and a click on the diagram) opens it enlarged in a modal
// <dialog>. Without this script the diagrams still render and scroll in their own box.
(() => {
  const SCALES = [0.5, 0.75, 1, 1.5, 2, 3];
  let dialog, body, label, shown, scale, natural;

  function build() {
    dialog = document.createElement("dialog");
    dialog.className = "mermaid-dialog";
    dialog.setAttribute("aria-label", "Enlarged diagram");
    const bar = document.createElement("div");
    bar.className = "mermaid-dialog-bar";
    const mk = (text, title, fn) => {
      const b = document.createElement("button");
      b.type = "button";
      b.textContent = text;
      b.title = title;
      b.setAttribute("aria-label", title);
      b.addEventListener("click", fn);
      return b;
    };
    label = document.createElement("span");
    label.className = "mermaid-dialog-scale";
    label.setAttribute("aria-live", "polite");
    const close = mk("Close", "Close (Escape)", () => dialog.close());
    close.className = "mermaid-dialog-close";
    bar.append(
      mk("−", "Zoom out", () => step(-1)),
      mk("+", "Zoom in", () => step(1)),
      mk("Reset", "Natural size (100%)", () => apply(1)),
      label,
      close,
    );
    body = document.createElement("div");
    body.className = "mermaid-dialog-body";
    body.tabIndex = 0;
    dialog.append(bar, body);
    dialog.addEventListener("click", (e) => {
      if (e.target === dialog) dialog.close();
    });
    dialog.addEventListener("close", () => body.replaceChildren());
    document.body.append(dialog);
  }

  function apply(s) {
    scale = s;
    shown.style.width = Math.round(natural.w * s) + "px";
    shown.style.height = Math.round(natural.h * s) + "px";
    label.textContent = Math.round(s * 100) + "%";
  }

  function step(dir) {
    const next =
      dir > 0
        ? SCALES.find((s) => s > scale + 1e-6)
        : [...SCALES].reverse().find((s) => s < scale - 1e-6);
    if (next) apply(next);
  }

  function open(svg) {
    if (!dialog) build();
    const vb = svg.viewBox.baseVal;
    const box = svg.getBoundingClientRect();
    natural = { w: vb && vb.width ? vb.width : box.width, h: vb && vb.height ? vb.height : box.height };
    shown = svg.cloneNode(true);
    shown.removeAttribute("style");
    shown.style.maxWidth = "none";
    shown.setAttribute("role", "img");
    body.replaceChildren(shown);
    dialog.showModal();
    // A small diagram opens larger (up to 2x) to use the window; a wide one at natural size.
    const room = dialog.clientWidth - 48;
    apply(Math.max(1, Math.min(2, Math.floor((room / natural.w) * 4) / 4)));
    body.focus();
  }

  function wrap(pre) {
    if (pre.parentElement && pre.parentElement.classList.contains("mermaid-figure")) return;
    const fig = document.createElement("div");
    fig.className = "mermaid-figure";
    pre.replaceWith(fig);
    fig.append(pre);
    const btn = document.createElement("button");
    btn.type = "button";
    btn.className = "mermaid-enlarge";
    btn.textContent = "Enlarge";
    btn.setAttribute("aria-label", "Open diagram enlarged");
    const go = () => {
      const svg = pre.querySelector("svg");
      if (svg) open(svg);
    };
    btn.addEventListener("click", go);
    pre.addEventListener("click", (e) => {
      if (e.target.closest("a")) return;
      go();
    });
    fig.append(btn);
  }

  const start = () => document.querySelectorAll("pre.mermaid").forEach(wrap);
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", start);
  else start();
})();
