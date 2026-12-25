// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::time::Instant;

use rquickjs::{Context, Ctx, Error, Exception, Function, Runtime, Value};

use crate::Fingerprint;
use crate::process::read_bounded;
use crate::wire::{
    Edit, MAX_ARGUMENTS, MAX_EDITS, MAX_REQUEST, MAX_RESPONSE, MAX_TRACKS, Outcome, Output,
    RUN_TIME, Request,
};

use crate::worker_heap::LimitedHeap;
const STACK_BYTES: usize = 128 * 1024;
const MAX_INTERRUPT_POLLS: usize = 1000;
const MAX_LOG_BYTES: usize = 16 * 1024;
const MAX_RESULT_BYTES: usize = 64 * 1024;
const MAX_EDIT_BYTES: usize = 512;

/// Run a single framed job after the executable has entered its OS sandbox.
pub fn serve(input: impl Read, mut output: impl Write) -> io::Result<()> {
    let input = read_bounded(input, MAX_REQUEST)?;
    let request: Request = serde_json::from_slice(&input).map_err(io::Error::other)?;
    let outcome = evaluate(request);
    let mut response = serde_json::to_vec(&outcome).map_err(io::Error::other)?;
    if response.len() > MAX_RESPONSE {
        response = serde_json::to_vec(&Outcome::Err("response size limit reached".into()))?;
    }
    output.write_all(&response)
}

fn evaluate(request: Request) -> Outcome {
    Fingerprint::of(&request.source).map_err(|err| err.to_string())?;
    if !request.arguments.is_object() || request.tracks.len() > MAX_TRACKS {
        return Err("invalid worker request".into());
    }
    let arguments = request.arguments.to_string();
    if arguments.len() > MAX_ARGUMENTS {
        return Err("tool arguments exceeded their size limit".into());
    }
    let started = Instant::now();
    let heap = LimitedHeap::default();
    let heap_exceeded = heap.exceeded.clone();
    let runtime = Runtime::new_with_alloc(heap).map_err(|error| error.to_string())?;
    runtime.set_max_stack_size(STACK_BYTES);
    let limit = Rc::new(Cell::new(None));
    runtime.set_interrupt_handler(Some(Box::new({
        let limit = limit.clone();
        let mut polls = 0;
        move || {
            polls += 1;
            if started.elapsed() >= RUN_TIME {
                limit.set(Some("time limit reached"));
            } else if polls >= MAX_INTERRUPT_POLLS {
                limit.set(Some("interpreter work limit reached"));
            }
            limit.get().is_some()
        }
    })));
    let context = Context::full(&runtime).map_err(|error| error.to_string())?;
    let state = Rc::new(RefCell::new(Staging::default()));
    let result = context.with(|ctx| {
        execute(&ctx, request, &arguments, state.clone()).map_err(|error| format_error(&ctx, error))
    });
    if runtime.is_job_pending() {
        return Err("asynchronous jobs are unsupported".into());
    }
    if heap_exceeded.get() {
        return Err("memory limit reached".into());
    }
    if let Some(reason) = limit.get() {
        return Err(reason.into());
    }
    if started.elapsed() >= RUN_TIME {
        return Err("time limit reached".into());
    }
    let mut state = state.borrow_mut();
    if let Some(reason) = state.rejected {
        return Err(reason.into());
    }
    Ok(Output {
        edits: std::mem::take(&mut state.edits),
        result: result?,
        log: std::mem::take(&mut state.log),
    })
}

#[derive(Default)]
struct Staging {
    edits: Vec<Edit>,
    log: Vec<String>,
    log_bytes: usize,
    rejected: Option<&'static str>,
    read_only: bool,
}

impl Staging {
    fn reject<'js>(&mut self, ctx: &Ctx<'js>, reason: &'static str) -> Error {
        self.rejected = Some(reason);
        Exception::throw_type(ctx, reason)
    }
}

fn execute<'js>(
    ctx: &Ctx<'js>,
    request: Request,
    arguments: &str,
    state: Rc<RefCell<Staging>>,
) -> rquickjs::Result<serde_json::Value> {
    let stage = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, operation: String, value: Value<'js>| {
            let Some(object) = value.as_object() else {
                return Err(state
                    .borrow_mut()
                    .reject(&ctx, "expected an arguments object"));
            };
            let encoded = ctx.json_stringify(object.clone())?;
            let arguments = encoded
                .map(|json| json.to_string())
                .transpose()?
                .unwrap_or_default();
            let mut state = state.borrow_mut();
            if state.read_only {
                return Err(state.reject(&ctx, "edit needs change capability"));
            }
            if arguments.len() > MAX_EDIT_BYTES || state.edits.len() >= MAX_EDITS {
                return Err(state.reject(&ctx, "edit size or count limit reached"));
            }
            let Ok(mut fields) =
                serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&arguments)
            else {
                return Err(state.reject(&ctx, "expected plain edit arguments"));
            };
            if fields
                .insert("operation".into(), operation.into())
                .is_some()
            {
                return Err(state.reject(&ctx, "unexpected edit argument"));
            }
            let Ok(edit) = serde_json::from_value(serde_json::Value::Object(fields)) else {
                return Err(state.reject(&ctx, "invalid Nota edit arguments"));
            };
            state.edits.push(edit);
            Ok(())
        }
    })?;
    let write_log = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, line: String| {
            let mut state = state.borrow_mut();
            if state.log_bytes + line.len() > MAX_LOG_BYTES || state.log.len() >= 256 {
                return Err(state.reject(&ctx, "log size limit reached"));
            }
            state.log_bytes += line.len();
            state.log.push(line);
            Ok(())
        }
    })?;
    let declare = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, ceiling: String| {
            let mut state = state.borrow_mut();
            match ceiling.as_str() {
                "read" if state.edits.is_empty() => state.read_only = true,
                "read" => return Err(state.reject(&ctx, "edit needs change capability")),
                "change" | "destroy" => (),
                _ => return Err(state.reject(&ctx, "invalid declared tool capability")),
            }
            Ok(())
        }
    })?;
    let reject_listener =
        Function::new(ctx.clone(), move |ctx: Ctx<'js>| -> rquickjs::Result<()> {
            Err(state
                .borrow_mut()
                .reject(&ctx, "event listeners require a listener host"))
        })?;
    let prepare: Function = ctx.eval(include_str!("prelude.js"))?;
    let tracks = serde_json::to_vec(&request.tracks).map_err(|_| Error::Unknown)?;
    let transport = serde_json::to_vec(&request.transport).map_err(|_| Error::Unknown)?;
    let finish: Function = prepare.call((
        stage,
        write_log,
        declare,
        reject_listener,
        ctx.json_parse(tracks)?,
        ctx.json_parse(transport)?,
    ))?;
    let source = request.source.trim_start();
    let source = source
        .strip_prefix("export default ")
        .unwrap_or(&request.source);
    let _: Value = ctx.eval(source)?;
    let value: Value = finish.call((ctx.json_parse(arguments)?,))?;
    if value.is_promise() {
        return Err(Exception::throw_type(
            ctx,
            "async tool results are unsupported",
        ));
    }
    let Some(encoded) = ctx.json_stringify(value)? else {
        return Ok(serde_json::Value::Null);
    };
    let result = encoded.to_string()?;
    if result.len() > MAX_RESULT_BYTES {
        return Err(Exception::throw_range(ctx, "result size limit reached"));
    }
    serde_json::from_str(&result)
        .map_err(|_| Exception::throw_type(ctx, "expected plain JSON result"))
}

fn format_error(ctx: &Ctx<'_>, error: Error) -> String {
    if !error.is_exception() {
        return error.to_string();
    }
    ctx.catch()
        .into_object()
        .and_then(Exception::from_object)
        .and_then(|exception| exception.message())
        .map(|message| message.chars().take(512).collect())
        .unwrap_or_else(|| "JavaScript exception".into())
}
