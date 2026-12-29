// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet, HashSet};

use super::*;
use crate::wire::{MAX_USER_TOOLS, UserTool};

const MAX_CALLS: usize = 64;
const MAX_DEPTH: usize = 8;

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) tools: Rc<BTreeMap<String, UserTool>>,
    active: Vec<[u8; 16]>,
    pub(super) used: Option<BTreeSet<[u8; 16]>>,
    calls: usize,
    transferred: usize,
}

impl Catalog {
    pub(super) fn from_request(tools: Vec<UserTool>, mode: &RunMode) -> Result<Self, Failure> {
        if tools.len() > MAX_USER_TOOLS || (!tools.is_empty() && !mode.allows_user_tools()) {
            return Err("invalid user tool catalogue".into());
        }
        let mut ids = HashSet::new();
        let mut entries = BTreeMap::new();
        for tool in tools {
            Fingerprint::of(&tool.source).map_err(|err| err.to_string())?;
            tool.declaration.validate(true)?;
            if tool.declaration.can == ToolAccess::Destroy
                || !ids.insert(tool.id)
                || entries.insert(tool.declaration.mcp_name(), tool).is_some()
            {
                return Err("invalid or duplicate user tool grant".into());
            }
        }
        Ok(Self {
            used: (!entries.is_empty()).then(BTreeSet::new),
            tools: Rc::new(entries),
            ..Self::default()
        })
    }

    pub(super) fn record_use(&mut self, tool: &UserTool) {
        if tool.root {
            self.used = None;
        } else if let Some(used) = &mut self.used {
            used.insert(tool.id);
        }
    }

    pub(super) fn is_running(&self) -> bool {
        !self.active.is_empty()
    }

    pub(super) fn invoked(&self) -> bool {
        self.calls != 0
    }

    fn charge(&mut self, bytes: usize) -> Result<(), &'static str> {
        self.transferred += bytes;
        if self.transferred > MAX_RESPONSE {
            return Err("user tool data limit reached");
        }
        Ok(())
    }
}

pub(super) fn invoke<'js>(
    ctx: Ctx<'js>,
    state: &Rc<RefCell<Staging>>,
    caller: Option<[u8; 16]>,
    name: String,
    value: Value<'js>,
    check_number: Function<'js>,
) -> rquickjs::Result<Value<'js>> {
    let deny = |reason| state.borrow_mut().deny(&ctx, reason);
    let catalog = state.borrow().user_tools.tools.clone();
    let tool = catalog
        .get(&name)
        .ok_or_else(|| deny("user tool is unavailable"))?;
    {
        let mut state = state.borrow_mut();
        // A getter in the caller's realm can run while encoding a child's arguments.
        if (state.listener && state.user_tools.active.last().copied() != caller)
            || (state.accepting_declarations && (!state.local_run || state.declaration.is_some()))
            || (tool.declaration.can == ToolAccess::Change && !state.allow_edits)
        {
            return Err(state.deny(&ctx, "user tool exceeds the current run capability"));
        }
        if tool.root || state.user_tools.active.contains(&tool.id) {
            return Err(state.deny(&ctx, "recursive user tool call"));
        }
        if state.user_tools.calls >= MAX_CALLS || state.user_tools.active.len() >= MAX_DEPTH {
            return Err(state.deny(&ctx, "user tool call or depth limit reached"));
        }
        // Charge before JSON conversion, which can re-enter the bridge through a getter.
        state.user_tools.calls += 1;
        state.user_tools.active.push(tool.id);
        state.user_tools.record_use(tool);
    }
    let kept = state.borrow().calls.len();
    let result = call(&ctx, state, tool, value, check_number);
    let _paused = state.borrow().operation();
    let mut state = state.borrow_mut();
    state.user_tools.active.pop();
    if result.is_err() && state.calls.len() > kept {
        // A failed tool takes its own edits back. Its caller may catch the error.
        super::undo_calls(&ctx, &mut state, kept)?;
    }
    result
}

fn call<'js>(
    ctx: &Ctx<'js>,
    state: &Rc<RefCell<Staging>>,
    tool: &UserTool,
    value: Value<'js>,
    check_number: Function<'js>,
) -> rquickjs::Result<Value<'js>> {
    let encoded = ctx
        .json_stringify_replacer(value, check_number)?
        .ok_or_else(|| Exception::throw_type(ctx, "expected user tool arguments object"))?
        .to_string()?;
    let paused = state.borrow().operation();
    if encoded.len() > MAX_ARGUMENTS {
        return Err(state
            .borrow_mut()
            .reject(ctx, "user tool arguments exceed their size limit"));
    }
    let mut arguments = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(
        &encoded,
    )
    .map_err(|_| {
        state
            .borrow_mut()
            .reject(ctx, "expected user tool arguments object")
    })?;
    tool.declaration
        .validate_arguments(&arguments)
        .map_err(|reason| state.borrow_mut().reject(ctx, reason))?;
    for (name, parameter) in &tool.declaration.params {
        if let Some(default) = &parameter.default {
            arguments
                .entry(name.clone())
                .or_insert_with(|| default.clone());
        }
    }
    let arguments = serialize(&arguments)?;
    let parent = {
        let mut state = state.borrow_mut();
        // Defaults also count against the shared budget.
        state
            .user_tools
            .charge(encoded.len() + arguments.len())
            .map_err(|reason| state.reject(ctx, reason))?;
        (
            std::mem::replace(&mut state.allow_edits, false),
            std::mem::replace(&mut state.local_run, false),
            std::mem::replace(&mut state.accepting_declarations, true),
            state.declaration.take(),
            std::mem::take(&mut state.listeners),
        )
    };
    drop(paused);
    let result = run_in_realm(state, tool, arguments);
    let _paused = state.borrow().operation();
    {
        let mut state = state.borrow_mut();
        (
            state.allow_edits,
            state.local_run,
            state.accepting_declarations,
            state.declaration,
            state.listeners,
        ) = parent;
    }
    let result = result.map_err(|message| Exception::throw_type(ctx, &message))?;
    let encoded = serialize(&result)?;
    let mut state = state.borrow_mut();
    state
        .user_tools
        .charge(encoded.len())
        .map_err(|reason| state.reject(ctx, reason))?;
    drop(state);
    ctx.json_parse(encoded)
}

const FAILED: &str = "user tool failed";

#[inline(never)]
fn run_in_realm(
    state: &Rc<RefCell<Staging>>,
    tool: &UserTool,
    arguments: Vec<u8>,
) -> Result<serde_json::Value, String> {
    // Isolate caller globals and intrinsics while charging the same heap and execution budget.
    let budget = state.borrow().budget.clone().ok_or(FAILED)?;
    // Account for the new interpreter's interval before its first interrupt check.
    if budget.charge_poll() {
        return Err(FAILED.into());
    }
    let started = budget.uncharged(|| {
        let runtime = budget.runtime()?;
        Context::full(&runtime).map(|context| (context, runtime))
    });
    let (context, runtime) = started.map_err(|error| error.to_string())?;
    let result = context.with(|child| {
        let reader = budget.uncharged(|| super::syntax::error_reader(&child));
        let reader = reader.map_err(|error| error.to_string())?;
        let run = || run_tool(&child, state, tool, arguments);
        run().map_err(|error| {
            super::syntax::diagnostic(&child, &reader, error, 0, 512, FAILED)
                .message()
                .to_owned()
        })
    });
    if runtime.is_job_pending() {
        return Err(FAILED.into());
    }
    budget.uncharged(|| drop((context, runtime)));
    result
}

fn run_tool<'js>(
    child: &Ctx<'js>,
    state: &Rc<RefCell<Staging>>,
    tool: &UserTool,
    arguments: Vec<u8>,
) -> rquickjs::Result<serde_json::Value> {
    let budget = state.borrow().budget.clone().ok_or(Error::Unknown)?;
    let finish = budget.uncharged(|| install_bridge(child, state, false, Some(tool.id)))?;
    let mut options = EvalOptions::default();
    options.filename = Some("user-tool.js".into());
    let _: Value = child.eval_with_options(strip_export(&tool.source).as_ref(), options)?;
    {
        let mut state = state.borrow_mut();
        if state.declaration.as_ref() != Some(&tool.declaration) {
            return Err(state.deny(child, "user tool declaration changed since publication"));
        }
        state.accepting_declarations = false;
        state.allow_edits = tool.declaration.can == ToolAccess::Change;
    }
    let value: Value = finish.call((child.json_parse(arguments)?, Option::<Vec<usize>>::None))?;
    result_json(child, value).map(|result| {
        if result.is_null() {
            "ok".into()
        } else {
            result
        }
    })
}
