// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::CString;

use rquickjs::{Ctx, Exception, qjs};

pub(super) fn compile(ctx: &Ctx<'_>, source: &str) -> Result<(), String> {
    let source =
        CString::new(super::strip_export(source).as_bytes()).map_err(|_| "source contains NUL")?;
    let context = ctx.as_raw().as_ptr();
    // Compile in the same strict script mode as the runtime without evaluating the bytecode.
    let valid = unsafe {
        let value = qjs::JS_Eval(
            context,
            source.as_ptr(),
            source.as_bytes().len() as _,
            c"draft.js".as_ptr(),
            (qjs::JS_EVAL_TYPE_GLOBAL | qjs::JS_EVAL_FLAG_STRICT | qjs::JS_EVAL_FLAG_COMPILE_ONLY)
                as i32,
        );
        let valid = !qjs::JS_IsException(value);
        qjs::JS_FreeValue(context, value);
        valid
    };
    if valid {
        return Ok(());
    }
    let exception = ctx.catch().into_object().and_then(Exception::from_object);
    let message = exception
        .as_ref()
        .and_then(Exception::message)
        .map(|message| message.chars().take(240).collect::<String>())
        .unwrap_or_else(|| "JavaScript compilation failed".into());
    let stack = exception.as_ref().and_then(Exception::stack);
    let location = stack.as_ref().and_then(|stack| {
        let position = stack.lines().next()?.trim().strip_prefix("at draft.js:")?;
        let (line, column) = position.split_once(':')?;
        Some((line.parse::<u32>().ok()?, column.parse::<u32>().ok()?))
    });
    Err(match location {
        Some((line, column)) => format!("line {line}, column {column}: {message}"),
        None => message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_compiler_validates_syntax_without_evaluating_the_source() {
        let runtime = rquickjs::Runtime::new().unwrap();
        let context = rquickjs::Context::full(&runtime).unwrap();
        context.with(|ctx| {
            compile(
                &ctx,
                "// review\nexport default tool({ name: 'Synthetic', run() { return 1; } });\nthrow Error('must not evaluate');",
            )
            .unwrap();
            let invalid = compile(&ctx, "// review\nexport default tool({ run( { });").unwrap_err();
            assert!(invalid.contains("line 2, column "), "{invalid}");
            let import = compile(&ctx, "import thing from './local.js';").unwrap_err();
            assert!(import.contains("line 1, column "), "{import}");
        });
    }
}
