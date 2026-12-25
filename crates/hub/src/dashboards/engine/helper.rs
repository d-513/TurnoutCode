//! The helper's side: QuickJS with the globals of `docs/Dashboards.md`, each of them a question to
//! the Hub.

use super::{
    BACKEND, CPU, DashboardLogLine, ERROR_CHARS, HELPER_ARG, LOG_LINE_CHARS, LOG_LINES,
    MAX_ASK_BYTES, MAX_RESULT_BYTES, MEMORY_BYTES, Said, Say, Start, cut, fits, lockdown,
    out_of_cpu, out_of_memory, pack,
};
use rquickjs::{
    Array, Context, Ctx, Error, Exception, Function, Module, Object, Runtime, Value,
    function::Args, function::Rest,
};
use serde::de::DeserializeOwned;
use serde_json::Value as Json;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    io::{Read, Write},
    os::fd::FromRawFd,
    rc::Rc,
    time::Duration,
};
use turnout_protocol::now_ms;

/// Called first thing in `main`: if this program was started as the helper, be that and never
/// return.
pub fn helper_if_asked() {
    if std::env::args_os().nth(1).is_none_or(|a| a != HELPER_ARG) {
        return;
    }
    // SAFETY: they are ours alone; nothing else in this process uses them.
    let (input, mut output) =
        unsafe { (std::fs::File::from_raw_fd(0), std::fs::File::from_raw_fd(1)) };
    if let Err(e) = lockdown::enter() {
        let said = Said {
            log: Vec::new(),
            say: Say::Unsafe(e.to_string()),
        };
        let _ = pack(&said).map(|bytes| output.write_all(&bytes));
    } else {
        serve(input, output);
    }
    // SAFETY: no exit handlers, they may want what is locked away.
    unsafe { libc::_exit(0) }
}

/// Run the one call that comes in.
pub fn serve(input: impl Read + 'static, output: impl Write + 'static) {
    let mut link = Link {
        input: Box::new(input),
        output: Box::new(output),
        log: VecDeque::new(),
    };
    let Ok(start) = link.hear() else { return };
    let run = Run {
        link: Rc::new(RefCell::new(link)),
        stop: Rc::default(),
    };
    let result = run.call(start);
    let _ = run.link.borrow_mut().say(Say::Done(result));
}

struct Link {
    input: Box<dyn Read>,
    output: Box<dyn Write>,
    log: VecDeque<DashboardLogLine>,
}

impl Link {
    fn say(&mut self, say: Say) -> anyhow::Result<()> {
        let log = std::mem::take(&mut self.log).into();
        self.output.write_all(&pack(&Said { log, say })?)?;
        Ok(())
    }

    fn hear<T: DeserializeOwned>(&mut self) -> anyhow::Result<T> {
        let mut len = [0; 4];
        self.input.read_exact(&mut len)?;
        let mut frame = vec![0; u32::from_be_bytes(len) as usize];
        self.input.read_exact(&mut frame)?;
        Ok(serde_json::from_slice(&frame)?)
    }
}

/// Why the script must end, whatever it catches.
#[derive(Clone, Copy, PartialEq)]
enum Stop {
    Cpu,
    HubGone,
}

#[derive(Clone)]
struct Run {
    link: Rc<RefCell<Link>>,
    stop: Rc<Cell<Option<Stop>>>,
}

impl Run {
    fn call(&self, start: Start) -> Result<Json, String> {
        let rt = Runtime::new().map_err(|e| e.to_string())?;
        rt.set_memory_limit(MEMORY_BYTES);
        rt.set_max_stack_size(1 << 20);
        let (stop, from) = (self.stop.clone(), cpu_time());
        rt.set_interrupt_handler(Some(Box::new(move || {
            if stop.get().is_none() && cpu_time().saturating_sub(from) > CPU {
                stop.set(Some(Stop::Cpu));
            }
            stop.get().is_some()
        })));
        let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
        ctx.with(|ctx| {
            let result = self.in_context(&ctx, start);
            match (result, self.stop.get()) {
                // Also if the script went on after the limit and finished.
                (Ok(_), Some(_)) => Err(out_of_cpu()),
                (Ok(v), None) => Ok(v),
                (Err(e), _) => Err(self.why(&rt, &ctx, e)),
            }
        })
    }

    fn in_context(&self, ctx: &Ctx<'_>, start: Start) -> Result<Json, Failed> {
        let glue: Function = ctx.eval(include_str!("glue.js"))?;
        let run = self.clone();
        let ask = Function::new(ctx.clone(), ask_fn(run))?;
        let run = self.clone();
        let log = Function::new(ctx.clone(), log_fn(run))?;
        glue.call::<_, ()>((ask, log))?;

        let module = Module::declare(ctx.clone(), BACKEND, start.source)?;
        let (module, loaded) = module.eval()?;
        loaded.finish::<()>().map_err(|e| match e {
            Error::WouldBlock => Failed::Why(format!("{BACKEND} waits forever while it loads")),
            e => e.into(),
        })?;

        let exports = module.namespace()?;
        let f = exports.get::<_, Value>(start.function.as_str())?;
        let Some(f) = f.as_function().cloned() else {
            return Err(Failed::Why(missing(&exports, &start.function)?));
        };
        let mut args = Args::new(ctx.clone(), start.args.len());
        for arg in &start.args {
            args.push_arg(ctx.json_parse(arg.to_string())?)?;
        }
        let mut value: Value = f.call_arg(args)?;
        if let Some(promise) = value.as_promise() {
            value = promise.clone().finish().map_err(|e| match e {
                Error::WouldBlock => Failed::Why(format!(
                    "{} returned a promise that never settles: nothing is left to wait for",
                    start.function
                )),
                e => e.into(),
            })?;
        }
        // What it started and didn't wait for is part of the call. An error there is nobody's.
        while ctx.drain_jobs().is_err() && self.stop.get().is_none() {}
        match to_json(ctx, value)? {
            Some(v) => match fits(&v, MAX_RESULT_BYTES) {
                Ok(()) => Ok(v),
                Err(e) => Err(Failed::Why(format!(
                    "what {} returned is {e}",
                    start.function
                ))),
            },
            None => Ok(Json::Null),
        }
    }

    /// A question to the Hub, and its answer as a JavaScript value.
    fn ask<'js>(&self, ctx: &Ctx<'js>, args: Rest<Value<'js>>) -> rquickjs::Result<Value<'js>> {
        let throw = |why: &str| Exception::throw_message(ctx, why);
        // Before the link is taken: this runs the script's `toJSON`s, which may ask too.
        let mut json = Vec::new();
        for arg in args.0 {
            if arg.is_function() {
                return Err(Exception::throw_type(
                    ctx,
                    "a function can't be sent to Turnout",
                ));
            }
            json.push(to_json(ctx, arg)?.unwrap_or_default());
        }
        let name = match json.remove(0) {
            Json::String(name) => name,
            _ => return Err(throw("no name")),
        };
        if let Err(e) = fits(&json, MAX_ASK_BYTES) {
            return Err(throw(&format!("what {name} got is {e}")));
        }
        let answer = {
            let mut link = self.link.borrow_mut();
            link.say(Say::Ask { name, args: json })
                .and_then(|()| link.hear::<Result<Json, String>>())
        };
        match answer {
            Ok(Ok(v)) => {
                let text = v.to_string();
                drop(v);
                ctx.json_parse(text)
            }
            Ok(Err(why)) => Err(throw(&why)),
            Err(_) => {
                self.stop.set(Some(Stop::HubGone));
                Err(throw("the Hub is gone"))
            }
        }
    }

    fn log<'js>(&self, ctx: &Ctx<'js>, error: bool, args: Array<'js>) -> rquickjs::Result<()> {
        let mut text = String::new();
        for (i, arg) in args.iter::<Value>().enumerate() {
            if i > 0 {
                text.push(' ');
            }
            text.push_str(&shown(ctx, arg?));
            cut(&mut text, LOG_LINE_CHARS);
        }
        let log = &mut self.link.borrow_mut().log;
        if log.len() == LOG_LINES {
            log.pop_front();
        }
        log.push_back(DashboardLogLine {
            at: now_ms(),
            error,
            text,
        });
        Ok(())
    }

    /// What went wrong, for who called.
    fn why(&self, rt: &Runtime, ctx: &Ctx<'_>, e: Failed) -> String {
        let e = match e {
            Failed::Why(why) => return why,
            Failed::Js(e) => e,
        };
        let thrown = ctx.catch();
        let line = thrown.as_exception().and_then(line_of);
        let mut why = match e {
            Error::Allocation => out_of_memory(),
            Error::Exception => match thrown.as_exception() {
                Some(e) if e.message().as_deref() == Some("out of memory") => out_of_memory(),
                None if thrown.is_null()
                    && rt.memory_usage().malloc_size as usize >= MEMORY_BYTES / 2 =>
                {
                    out_of_memory()
                }
                _ => shown(ctx, thrown),
            },
            e => e.to_string(),
        };
        // Asked last: what was thrown may have run on while it was looked at.
        // Without a line: QuickJS only knows the one of the last call.
        if self.stop.get().is_some() {
            return out_of_cpu();
        }
        cut(&mut why, ERROR_CHARS);
        match line {
            Some(line) => format!("{why} ({BACKEND}:{line})"),
            None => why,
        }
    }
}

// Functions, so that the closures get the lifetimes QuickJS asks for.
fn ask_fn(
    run: Run,
) -> impl for<'js> Fn(Ctx<'js>, Rest<Value<'js>>) -> rquickjs::Result<Value<'js>> {
    move |ctx, args| run.ask(&ctx, args)
}

fn log_fn(run: Run) -> impl for<'js> Fn(Ctx<'js>, bool, Array<'js>) -> rquickjs::Result<()> {
    move |ctx, error, args| run.log(&ctx, error, args)
}

enum Failed {
    /// Thrown, or a limit of QuickJS.
    Js(Error),
    Why(String),
}

impl From<Error> for Failed {
    fn from(e: Error) -> Self {
        Self::Js(e)
    }
}

fn missing(exports: &Object<'_>, function: &str) -> rquickjs::Result<String> {
    let mut has = Vec::new();
    for name in exports.keys::<String>() {
        let name = name?;
        if exports.get::<_, Value>(name.as_str())?.is_function() {
            has.push(name);
        }
    }
    let has = if has.is_empty() {
        "no functions".into()
    } else {
        has.join(", ")
    };
    Ok(format!(
        "{BACKEND} exports no function {function:?}; it exports {has}"
    ))
}

/// As `JSON.stringify` has it; None for `undefined`.
fn to_json<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> rquickjs::Result<Option<Json>> {
    let Some(text) = ctx.json_stringify(v)? else {
        return Ok(None);
    };
    // Half of an emoji, say, is fine for JavaScript but not for JSON.
    let parsed = serde_json::from_str(&text.to_string()?);
    parsed
        .map(Some)
        .map_err(|e| Exception::throw_type(ctx, &format!("can't be kept as JSON: {e}")))
}

/// A value for people: strings as they are, errors with their name, the rest as JSON.
fn shown<'js>(ctx: &Ctx<'js>, v: Value<'js>) -> String {
    if let Some(e) = v.as_exception() {
        let name = e.get::<_, String>("name").unwrap_or_default();
        let message = e.message().unwrap_or_default();
        ctx.catch();
        return match (name.as_str(), message.as_str()) {
            ("" | "Error", "") => "Error".into(),
            ("" | "Error", _) => message,
            (_, "") => name,
            _ => format!("{name}: {message}"),
        };
    }
    if let Some(s) = v.as_string() {
        return s.to_string().unwrap_or_default();
    }
    if v.is_undefined() {
        return "undefined".into();
    }
    if v.is_function() {
        return "[function]".into();
    }
    match ctx.json_stringify(v) {
        Ok(Some(s)) => s.to_string().unwrap_or_default(),
        Ok(None) => "[symbol]".into(),
        Err(_) => {
            let why = ctx.catch();
            let why = why.as_exception().and_then(|e| e.message());
            format!("[{}]", why.unwrap_or_else(|| "not JSON".into()))
        }
    }
}

/// The first line of `backend.js` in an error's stack.
fn line_of(e: &Exception<'_>) -> Option<u32> {
    let stack = e.stack()?;
    let (_, after) = stack.split_once(&format!("{BACKEND}:"))?;
    let digits = after.split(|c: char| !c.is_ascii_digit()).next()?;
    digits.parse().ok()
}

/// CPU time of this thread, which is all of the helper.
fn cpu_time() -> Duration {
    // SAFETY: `t` is ours; the clock always exists.
    let t = unsafe {
        let mut t = std::mem::zeroed::<libc::timespec>();
        libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t);
        t
    };
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}
