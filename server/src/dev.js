// Runs in every page while `luajoon dev` does. It loads the page again when the program has
// changed, and shows what is wrong when the new code doesn't compile.
(() => {
  "use strict";
  const mine = new URL(document.currentScript.src).searchParams;
  let seen = "";
  let asking = null;
  let shown = null;
  let hidden = "";

  // Styles are set one by one, which a Content-Security-Policy doesn't forbid.
  const make = (tag, style, ...children) => {
    const made = document.createElement(tag);
    Object.assign(made.style, style);
    made.append(...children);
    return made;
  };

  const button = (label, act) => {
    const made = make("button", {
      all: "revert", font: "14px system-ui, sans-serif", color: "#fff", background: "#3a3f4b",
      border: "1px solid #6b7280", borderRadius: "6px", padding: "6px 12px", cursor: "pointer",
    }, label);
    made.type = "button";
    made.onclick = act;
    return made;
  };

  const show = (what) => {
    if (shown) shown.remove();
    shown = what;
    // Not in the body, which a page may replace.
    if (what) document.documentElement.append(what);
  };

  // One line of the compiler's messages.
  const line = (text) => {
    const head = /^(.+?:\d+:\d+: )?(error|warning|note): (.*)$/.exec(text.trimStart());
    if (head) {
      const colour = { error: "#ff8a8a", warning: "#ffd27a", note: "#9ecbff" }[head[2]];
      return make("div", { marginTop: head[2] === "error" ? "16px" : "0" },
        make("span", { color: "#a7adba" }, head[1] || ""),
        make("span", { color: colour, fontWeight: "bold" }, head[2] + ": "),
        make("span", { color: "#fff", fontWeight: head[2] === "error" ? "bold" : "normal" }, head[3]));
    }
    return make("div", { color: /^[\s|]*\^+$/.test(text) ? "#ff8a8a" : "#d5d9e0", minHeight: "1.5em" }, text);
  };

  const problem = (text) => {
    const hide = () => {
      hidden = text;
      show(null);
    };
    const panel = make("div", {
      all: "initial", position: "fixed", inset: "0", zIndex: "2147483647", overflow: "auto", boxSizing: "border-box",
      background: "rgba(17, 19, 24, .97)", padding: "24px", colorScheme: "dark",
    },
      make("div", { display: "flex", justifyContent: "space-between", alignItems: "center", gap: "16px" },
        make("div", { font: "bold 20px system-ui, sans-serif", color: "#fff" }, "This doesn't compile yet"),
        button("Hide", hide)),
      make("div", { font: "14px/1.5 system-ui, sans-serif", color: "#a7adba", marginTop: "4px" },
        "The page changes by itself once you have fixed and saved it."),
      make("div", {
        font: "14px/1.5 ui-monospace, Menlo, Consolas, monospace", whiteSpace: "pre", overflowX: "auto", tabSize: "4",
      }, ...text.trimEnd().split("\n").map(line)));
    panel.setAttribute("role", "alert");
    show(panel);
  };

  const changed = () => {
    if (!mine.has("sent")) return location.reload();
    // The browser would ask whether to send the form again, after every save.
    show(make("div", {
      all: "initial", position: "fixed", left: "16px", right: "16px", bottom: "16px", zIndex: "2147483647",
      display: "flex", justifyContent: "space-between", alignItems: "center", gap: "16px", padding: "12px 16px",
      borderRadius: "8px", background: "#111318", color: "#fff", font: "14px/1.5 system-ui, sans-serif",
    },
      make("span", {}, "The program has changed. This page is the answer to a form."),
      button("Send the form again", () => location.reload())));
  };

  const stop = () => {
    if (asking) asking.abort();
    asking = null;
  };

  const ask = async () => {
    stop();
    const mineToAsk = asking = new AbortController();
    while (asking === mineToAsk) {
      let news;
      try {
        const address = "/_luajoon/news?seen=" + seen;
        const answer = await fetch(address, { signal: mineToAsk.signal, cache: "no-store" });
        if (!answer.ok) throw new Error(answer.statusText);
        news = (await answer.text()).split("\n");
      } catch {
        // The server may be starting again.
        await new Promise((done) => setTimeout(done, 500));
        continue;
      }
      if (asking !== mineToAsk) return;
      const [now, program, ...rest] = news;
      const text = rest.join("\n");
      if (now === seen) continue;
      seen = now;
      if (text) {
        if (text !== hidden) problem(text);
      } else if (program !== mine.get("program")) {
        stop();
        return changed();
      } else {
        hidden = "";
        show(null);
      }
    }
  };

  // A browser has only six connections for one server, so tabs that nobody sees need none.
  const look = () => (document.hidden ? stop() : ask());
  document.addEventListener("visibilitychange", look);
  addEventListener("pagehide", stop);
  addEventListener("pageshow", (event) => event.persisted && look());
  look();
})();
