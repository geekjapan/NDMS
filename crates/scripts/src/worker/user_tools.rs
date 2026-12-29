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
    budget: Option<Rc<ExecutionBudget>>,
}

impl Catalog {
    pub(super) fn from_request(
        tools: Vec<UserTool>,
        mode: &RunMode,
        budget: Rc<ExecutionBudget>,
    ) -> Result<Self, Failure> {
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
            budget: Some(budget),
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
    let reject = |reason| state.borrow_mut().reject(&ctx, reason);
    let catalog = state.borrow().user_tools.tools.clone();
    let tool = catalog
        .get(&name)
        .ok_or_else(|| reject("user tool is unavailable"))?;
    {
        let mut state = state.borrow_mut();
        // A getter in the caller's realm can run while encoding a child's arguments.
        if (state.listener && state.user_tools.active.last().copied() != caller)
            || (state.accepting_declarations && (!state.local_run || state.declaration.is_some()))
            || (tool.declaration.can == ToolAccess::Change && !state.allow_edits)
        {
            return Err(state.reject(&ctx, "user tool exceeds the current run capability"));
        }
        if tool.root || state.user_tools.active.contains(&tool.id) {
            return Err(state.reject(&ctx, "recursive user tool call"));
        }
        if state.user_tools.calls >= MAX_CALLS || state.user_tools.active.len() >= MAX_DEPTH {
            return Err(state.reject(&ctx, "user tool call or depth limit reached"));
        }
        // Charge before JSON conversion, which can re-enter the bridge through a getter.
        state.user_tools.calls += 1;
        state.user_tools.active.push(tool.id);
        state.user_tools.record_use(tool);
    }
    let result = call(&ctx, state, tool, value, check_number);
    state.borrow_mut().user_tools.active.pop();
    if result.is_err() && state.borrow().rejected.is_none() {
        state.borrow_mut().rejected = Some("user tool call failed");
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
    let result = run_in_realm(state, tool, arguments);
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
    let result = result.map_err(|_| Exception::throw_type(ctx, "user tool failed"))?;
    let encoded = serialize(&result)?;
    let mut state = state.borrow_mut();
    state
        .user_tools
        .charge(encoded.len())
        .map_err(|reason| state.reject(ctx, reason))?;
    drop(state);
    ctx.json_parse(encoded)
}

#[inline(never)]
fn run_in_realm(
    state: &Rc<RefCell<Staging>>,
    tool: &UserTool,
    arguments: Vec<u8>,
) -> rquickjs::Result<serde_json::Value> {
    // Isolate caller globals and intrinsics while charging the same heap and execution budget.
    let budget = state
        .borrow()
        .user_tools
        .budget
        .clone()
        .ok_or(Error::Unknown)?;
    // Account for the new interpreter's interval before its first interrupt check.
    if budget.charge_poll() {
        return Err(Error::Unknown);
    }
    let (runtime, context) = budget.uncharged(|| {
        let runtime = budget.runtime()?;
        Context::full(&runtime).map(|context| (runtime, context))
    })?;
    let result = context.with(|child| {
        let finish = budget.uncharged(|| install_bridge(&child, state, false, Some(tool.id)))?;
        let mut options = EvalOptions::default();
        options.filename = Some("user-tool.js".into());
        let _: Value = child.eval_with_options(strip_export(&tool.source).as_ref(), options)?;
        {
            let mut state = state.borrow_mut();
            if state.declaration.as_ref() != Some(&tool.declaration) {
                return Err(state.reject(&child, "user tool declaration changed since publication"));
            }
            state.accepting_declarations = false;
            state.allow_edits = tool.declaration.can == ToolAccess::Change;
        }
        let value: Value =
            finish.call((child.json_parse(arguments)?, Option::<Vec<usize>>::None))?;
        result_json(&child, value).map(|result| {
            if result.is_null() {
                "ok".into()
            } else {
                result
            }
        })
    });
    if runtime.is_job_pending() {
        return Err(Error::Unknown);
    }
    budget.uncharged(|| drop((context, runtime)));
    result
}
