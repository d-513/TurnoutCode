// The globals of `backend.js`. Runs before it, in the same realm, so it keeps its own references
// and never looks anything up on a prototype the backend may have changed. It only asks: the Hub
// checks every question.
(ask, log) => {
  const { defineProperty, freeze } = Object;
  const { parse, stringify } = JSON;
  const { now } = Date;
  const bare = (o) => freeze({ __proto__: null, ...o });

  // JSON drops `undefined`, and a filter without its condition would find everything.
  const strict = (_, v) => {
    if (typeof v === "function") throw new TypeError("a filter can't have a function in it");
    return v === undefined ? null : v;
  };
  const filter = (f) => (typeof f === "object" ? parse(stringify(f, strict)) : f);

  const collection = (name) =>
    bare({
      add: (record) => ask("db.add", name, record),
      get: (id) => ask("db.get", name, id),
      set: (id, record) => ask("db.set", name, id, record),
      update: (id, patch) => ask("db.update", name, id, patch),
      remove: (id) => ask("db.remove", name, id),
      find: (which, options) => ask("db.find", name, filter(which), options),
      count: (which) => ask("db.count", name, filter(which)),
      clear: () => ask("db.clear", name),
    });

  const globals = {
    __proto__: null,
    db: new Proxy(
      bare({}),
      // `then` would make `await db` wait forever.
      bare({ get: (_, name) => (typeof name === "string" && name !== "then" ? collection(name) : undefined) }),
    ),
    project: bare({
      chats: () => ask("project.chats"),
      branches: () => ask("project.branches"),
      checks: () => ask("project.checks"),
    }),
    chats: bare({
      start: (options) => ask("chats.start", options),
      message: (id, text) => ask("chats.message", id, text),
    }),
    fetch: (url, options) => {
      const answer = ask("fetch", `${url}`, options);
      return defineProperty(answer, "json", { __proto__: null, value: () => parse(answer.text) });
    },
    console: bare({
      log: (...args) => log(false, args),
      info: (...args) => log(false, args),
      debug: (...args) => log(false, args),
      warn: (...args) => log(false, args),
      error: (...args) => log(true, args),
    }),
    now: () => now(),
  };
  for (const name in globals) defineProperty(globalThis, name, { __proto__: null, value: globals[name] });
}
