// Served as `web/turnout.js` of every dashboard (docs/Dashboards.md, "Page"). Load it first:
//   <script src="turnout.js"></script>
// No dependencies; it works when loaded by a plain script tag in the head.
(function () {
  "use strict";
  if (window.turnout) return;

  var TIMEOUT_MS = 35000;
  var LIGHT = {
    "--bg": "oklch(0.988 0.002 155)",
    "--surface": "oklch(0.962 0.004 155)",
    "--ink": "oklch(0.205 0.006 155)",
    "--muted": "oklch(0.4 0.008 155)",
    "--line": "oklch(0.2 0.006 155 / 0.11)",
    "--accent": "oklch(0.205 0.006 155)",
    "--good": "oklch(0.49 0.115 155)",
    "--bad": "oklch(0.53 0.19 26)",
    "--warn": "oklch(0.5 0.12 58)",
  };
  var DARK = {
    "--bg": "oklch(0.19 0.004 155)",
    "--surface": "oklch(0.162 0.004 155)",
    "--ink": "oklch(0.95 0.004 155)",
    "--muted": "oklch(0.78 0.006 155)",
    "--line": "oklch(0.95 0.004 155 / 0.1)",
    "--accent": "oklch(0.95 0.004 155)",
    "--good": "oklch(0.78 0.11 155)",
    "--bad": "oklch(0.72 0.16 26)",
    "--warn": "oklch(0.82 0.14 75)",
  };
  var FONT =
    '"Atkinson Hyperlegible Next Variable", ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif';
  var MONO =
    '"Atkinson Hyperlegible Mono Variable", "SF Mono", ui-monospace, Menlo, Consolas, monospace';

  // The app runs 4 calls at once and lets 100 wait; a call that waits its turn here is not timed.
  var AT_ONCE = 4;
  var WAITING = 100;
  var pending = {};
  var waiting = [];
  var running = 0;
  var counter = 0;
  var inited = false;
  var changeFns = [];
  var themeFns = [];

  var turnout = {
    theme: "light",
    offline: false,
    call: function (name) {
      var args = Array.prototype.slice.call(arguments, 1);
      return new Promise(function (resolve, reject) {
        if (typeof name !== "string" || !name) {
          reject(new TypeError("turnout.call: the first argument is the name of a function"));
          return;
        }
        if (waiting.length >= WAITING) {
          reject(new Error("turnout.call " + name + ": too many calls at once"));
          return;
        }
        var id = "c" + ++counter;
        var p = { id: id, name: name, resolve: resolve, reject: reject, timer: 0, msg: { turnout: 1, type: "call", id: id, fn: name, args: args } };
        pending[id] = p;
        waiting.push(p);
        // Until the app has said hello nothing is sent, and the wait is timed like a call.
        if (!inited) arm(p);
        pump();
      });
    },
    onChange: function (fn) {
      return subscribe(changeFns, fn);
    },
    onTheme: function (fn) {
      return subscribe(themeFns, fn);
    },
    openChat: function (id) {
      // Right away: the app only follows it just after the user did something in the page.
      post({ turnout: 1, type: "open_chat", chat: String(id) });
    },
  };

  function arm(p) {
    clearTimeout(p.timer);
    p.timer = setTimeout(function () {
      if (!pending[p.id]) return;
      finish(p);
      p.reject(new Error("turnout.call " + p.name + ": no answer after 35 seconds"));
    }, TIMEOUT_MS);
  }

  function finish(p) {
    clearTimeout(p.timer);
    delete pending[p.id];
    var i = waiting.indexOf(p);
    if (i >= 0) waiting.splice(i, 1);
    else if (p.sent) running--;
    p.sent = false;
    pump();
  }

  function post(msg) {
    try {
      window.parent.postMessage(msg, "*");
      return true;
    } catch (e) {
      return false;
    }
  }

  function pump() {
    while (inited && running < AT_ONCE && waiting.length) {
      var p = waiting.shift();
      running++;
      p.sent = true;
      arm(p);
      if (!post(p.msg)) {
        finish(p);
        p.reject(new Error("turnout.call " + p.name + ": could not send"));
      }
    }
  }

  function subscribe(list, fn) {
    if (typeof fn !== "function") return function () {};
    list.push(fn);
    return function () {
      var i = list.indexOf(fn);
      if (i >= 0) list.splice(i, 1);
    };
  }

  function fire(list, arg) {
    list.slice().forEach(function (fn) {
      try {
        fn(arg);
      } catch (e) {
        if (window.console) console.error(e);
      }
    });
  }

  function paint(theme, vars) {
    var root = document.documentElement;
    turnout.theme = theme === "dark" ? "dark" : "light";
    root.style.setProperty("color-scheme", turnout.theme);
    root.setAttribute("data-theme", turnout.theme);
    var base = turnout.theme === "dark" ? DARK : LIGHT;
    var all = {};
    var k;
    for (k in base) all[k] = base[k];
    all["--font"] = FONT;
    all["--mono"] = MONO;
    for (k in vars || {}) if (vars[k]) all[k] = vars[k];
    for (k in all) root.style.setProperty(k, all[k]);
  }

  // Before the app has answered: the system's colours, which the app follows, so nothing flashes.
  var dark = !!(window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches);
  paint(dark ? "dark" : "light");

  window.addEventListener("message", function (e) {
    if (e.source !== window.parent) return;
    var m = e.data;
    if (!m || typeof m !== "object" || m.turnout !== 1) return;
    if (m.type === "init") {
      // Again whenever the Hub goes away or comes back: what was sent is not sent again.
      var was = turnout.theme;
      turnout.offline = m.offline === true;
      paint(m.theme, m.vars);
      if (!inited) {
        inited = true;
        // From now on a call waits for its turn untimed, and is timed once it is sent.
        waiting.forEach(function (p) {
          clearTimeout(p.timer);
        });
        pump();
      }
      if (was !== turnout.theme) fire(themeFns, turnout.theme);
    } else if (m.type === "theme") {
      paint(m.theme, m.vars);
      fire(themeFns, turnout.theme);
    } else if (m.type === "result") {
      var p = pending[m.id];
      if (!p) return;
      finish(p);
      if (typeof m.error === "string") p.reject(new Error(m.error));
      else p.resolve(m.value);
    } else if (m.type === "changed") {
      fire(changeFns);
    }
  });

  window.turnout = turnout;
  try {
    window.parent.postMessage({ turnout: 1, type: "ready" }, "*");
  } catch (e) {
    /* not framed */
  }
})();
