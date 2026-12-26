// SPDX-License-Identifier: AGPL-3.0-only

use std::cell::{Cell, RefCell};
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::time::Instant;

use rquickjs::{Context, Ctx, Error, Exception, Function, Runtime, Value};

use crate::listeners::MAX_LISTENERS;
use crate::process::read_bounded;
use crate::wire::{
    Edit, MAX_ARGUMENTS, MAX_EDITS, MAX_REQUEST, MAX_RESPONSE, MAX_TRACKS, OPERATIONS, Outcome,
    Output, Request, RunMode,
};
use crate::{Fingerprint, ListenerSpec, StopMode, ToolAccess, ToolDeclaration};

use crate::worker_heap::LimitedHeap;

mod syntax;

const STACK_BYTES: usize = 128 * 1024;
const MAX_METADATA_BYTES: usize = 16 * 1024;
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
    let listener = matches!(request.mode, RunMode::Event { .. });
    let started = Instant::now();
    let timeout = request.mode.timeout();
    let max_polls = if listener { 50 } else { 1000 };
    let heap = LimitedHeap::new((if listener { 16 } else { 64 }) * 1024 * 1024);
    let heap_exceeded = heap.exceeded.clone();
    let runtime = Runtime::new_with_alloc(heap).map_err(|error| error.to_string())?;
    runtime.set_max_stack_size(STACK_BYTES);
    let limit = Rc::new(Cell::new(None));
    runtime.set_interrupt_handler(Some(Box::new({
        let limit = limit.clone();
        let mut polls = 0;
        move || {
            polls += 1;
            if started.elapsed() >= timeout {
                limit.set(Some("time limit reached"));
            } else if polls >= max_polls {
                limit.set(Some("interpreter work limit reached"));
            }
            limit.get().is_some()
        }
    })));
    let context = Context::full(&runtime).map_err(|error| error.to_string())?;
    if matches!(request.mode, RunMode::CheckSyntax) {
        context.with(|ctx| syntax::compile(&ctx, &request.source))?;
        return Ok(Output::default());
    }
    let state = Rc::new(RefCell::new(Staging {
        allow_edits: matches!(request.mode, RunMode::Run),
        accepting_declarations: true,
        ..Staging::default()
    }));
    let result = context.with(|ctx| {
        execute(&ctx, request, state.clone()).map_err(|error| format_error(&ctx, error))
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
    if started.elapsed() >= timeout {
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
        declaration: state.declaration.take(),
        listeners: std::mem::take(&mut state.listeners),
        stop_mode: state.stop_mode,
    })
}

#[derive(Default)]
struct Staging {
    edits: Vec<Edit>,
    log: Vec<String>,
    log_bytes: usize,
    rejected: Option<&'static str>,
    allow_edits: bool,
    accepting_declarations: bool,
    declaration: Option<ToolDeclaration>,
    listeners: Vec<ListenerSpec>,
    stop_mode: Option<StopMode>,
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
            if !state.allow_edits {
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
        move |ctx: Ctx<'js>, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let mut state = state.borrow_mut();
            if !state.accepting_declarations || state.declaration.is_some() {
                return Err(state.reject(&ctx, "only one top-level tool declaration is allowed"));
            }
            if encoded.len() > MAX_METADATA_BYTES {
                return Err(state.reject(&ctx, "tool declaration exceeds its size limit"));
            }
            let Ok(declaration) = serde_json::from_str::<ToolDeclaration>(&encoded) else {
                return Err(state.reject(&ctx, "invalid tool declaration"));
            };
            if let Err(reason) = declaration.validate(false) {
                return Err(state.reject(&ctx, reason));
            }
            if declaration.can == ToolAccess::Read {
                if !state.edits.is_empty() {
                    return Err(state.reject(&ctx, "edit needs change capability"));
                }
                state.allow_edits = false;
            }
            state.declaration = Some(declaration);
            Ok(())
        }
    })?;
    let register = Function::new(ctx.clone(), {
        let state = state.clone();
        move |ctx: Ctx<'js>, event: String, value: Value<'js>| {
            let encoded = encoded_json(&ctx, value)?;
            let mut state = state.borrow_mut();
            if !state.accepting_declarations || state.listeners.len() >= MAX_LISTENERS {
                return Err(state.reject(
                    &ctx,
                    "listener registrations exceed their scope or count limit",
                ));
            }
            if encoded.len() > MAX_METADATA_BYTES {
                return Err(state.reject(&ctx, "listener options exceed their size limit"));
            }
            let Ok(mut filter) =
                serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&encoded)
            else {
                return Err(state.reject(&ctx, "expected listener options object"));
            };
            let on_stop = match filter.remove("onStop") {
                None => StopMode::Restore,
                Some(word) if word.as_str() == Some("restore") => StopMode::Restore,
                Some(word) if word.as_str() == Some("keep") => StopMode::Keep,
                _ => return Err(state.reject(&ctx, "invalid listener stop mode")),
            };
            let listener = ListenerSpec {
                event,
                filter,
                on_stop,
            };
            if let Err(reason) = listener.validate() {
                return Err(state.reject(&ctx, reason));
            }
            state.listeners.push(listener);
            Ok(())
        }
    })?;
    let prepare: Function = ctx.eval(include_str!("prelude.js"))?;
    let tracks = serialize(&request.tracks)?;
    let transport = serialize(&request.transport)?;
    let operations = serialize(&OPERATIONS)?;
    let finish: Function = prepare.call((
        stage,
        write_log,
        declare,
        register,
        ctx.json_parse(tracks)?,
        ctx.json_parse(transport)?,
        ctx.json_parse(operations)?,
    ))?;
    let _: Value = ctx.eval(strip_export(&request.source).as_ref())?;
    let given = request.arguments.as_object().ok_or(Error::Unknown)?;
    let handlers = {
        let mut state = state.borrow_mut();
        state.accepting_declarations = false;
        match request.mode {
            RunMode::CheckSyntax => unreachable!("syntax check never reaches the evaluator"),
            RunMode::Inspect => return Ok(serde_json::Value::Null),
            RunMode::Published { expected } => {
                if expected.can == ToolAccess::Destroy
                    || state.declaration.as_ref() != Some(&expected)
                {
                    return Err(
                        state.reject(ctx, "published tool declaration or capability changed")
                    );
                }
                state.allow_edits = expected.can == ToolAccess::Change;
                None
            }
            RunMode::Run => None,
            RunMode::Event { event } => {
                let matching: Vec<_> = state
                    .listeners
                    .iter()
                    .enumerate()
                    .filter(|(_, listener)| listener.matches(&event, given))
                    .map(|(index, listener)| (index, listener.on_stop))
                    .collect();
                if matching
                    .first()
                    .is_some_and(|(_, first)| matching.iter().any(|(_, mode)| mode != first))
                {
                    return Err(
                        state.reject(ctx, "listeners for this event have conflicting stop modes")
                    );
                }
                state.stop_mode = matching.first().map(|(_, mode)| *mode);
                state.allow_edits = !state
                    .declaration
                    .as_ref()
                    .is_some_and(|tool| tool.can == ToolAccess::Read);
                Some(
                    matching
                        .into_iter()
                        .map(|(index, _)| index)
                        .collect::<Vec<_>>(),
                )
            }
        }
    };
    let arguments = {
        let mut state = state.borrow_mut();
        if handlers.is_none()
            && let Some(declaration) = &state.declaration
            && !declaration.params.is_empty()
            && let Err(reason) = declaration.validate_arguments(given)
        {
            return Err(state.reject(ctx, reason));
        }
        let mut arguments = serde_json::Map::new();
        if handlers.is_none()
            && let Some(declaration) = &state.declaration
        {
            for (key, parameter) in &declaration.params {
                if let Some(default) = &parameter.default {
                    arguments.insert(key.clone(), default.clone());
                }
            }
        }
        arguments.extend(given.clone());
        serialize(&arguments)?
    };
    let value: Value = finish.call((ctx.json_parse(arguments)?, handlers))?;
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

fn encoded_json<'js>(ctx: &Ctx<'js>, value: Value<'js>) -> rquickjs::Result<String> {
    ctx.json_stringify(value)?
        .map(|value| value.to_string())
        .transpose()
        .map(Option::unwrap_or_default)
}

fn serialize(value: &impl serde::Serialize) -> rquickjs::Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| Error::Unknown)
}

fn strip_export(source: &str) -> std::borrow::Cow<'_, str> {
    let mut body = source.trim_start();
    loop {
        if let Some(comment) = body.strip_prefix("//") {
            body = comment
                .split_once('\n')
                .map_or("", |(_, body)| body)
                .trim_start();
        } else if let Some(comment) = body.strip_prefix("/*") {
            body = comment
                .split_once("*/")
                .map_or("", |(_, body)| body)
                .trim_start();
        } else {
            break;
        }
    }
    let Some(default) = body
        .strip_prefix("export")
        .filter(|tail| tail.starts_with(char::is_whitespace))
    else {
        return source.into();
    };
    let Some(expression) = default
        .trim_start()
        .strip_prefix("default")
        .filter(|tail| tail.starts_with(char::is_whitespace))
    else {
        return source.into();
    };
    let prefix = source.len() - body.len();
    let end = source.len() - expression.len();
    let mut stripped = source[..prefix].to_owned();
    stripped.extend(
        source[prefix..end]
            .chars()
            .map(|ch| if ch.is_whitespace() { ch } else { ' ' }),
    );
    stripped.push_str(expression);
    stripped.into()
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
