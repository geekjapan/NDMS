// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::CString;

use rquickjs::{Array, Ctx, Error, Function, qjs};

use crate::{SourceDiagnostic, javascript_line_breaks, wire::Failure};

pub(super) const SOURCE_FILE: &str = "nota-script.js";

pub(super) fn compile(ctx: &Ctx<'_>, source: &str) -> Result<(), Failure> {
    let reader = error_reader(ctx).map_err(|error| error.to_string())?;
    let code =
        CString::new(super::strip_export(source).as_bytes()).map_err(|_| "source contains NUL")?;
    let filename = CString::new(SOURCE_FILE).expect("fixed script filename");
    let context = ctx.as_raw().as_ptr();
    // Compile in the same strict script mode as the runtime without evaluating the bytecode.
    let valid = unsafe {
        let value = qjs::JS_Eval(
            context,
            code.as_ptr(),
            code.as_bytes().len() as _,
            filename.as_ptr(),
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
    Err(diagnostic(
        ctx,
        &reader,
        Error::Exception,
        source_line_limit(source),
        240,
        "JavaScript compilation failed",
    ))
}

pub(super) fn source_line_limit(source: &str) -> usize {
    // QuickJS can omit bare CR and Unicode separators inside comments from its line table.
    if javascript_line_breaks(source).any(|end| source.as_bytes()[end - 1] != b'\n') {
        return 0;
    }
    source.bytes().filter(|&byte| byte == b'\n').count() + 1
}

pub(super) fn error_reader<'js>(ctx: &Ctx<'js>) -> rquickjs::Result<Function<'js>> {
    // Keep the intrinsic getter so reading a thrown value cannot invoke script accessors.
    ctx.eval(
        r#"(() => {
        const describe = Object.getOwnPropertyDescriptor;
        const stack = Function.call.bind(describe(Error.prototype, 'stack').get);
        const prepare = Function.call.bind(describe(Error, 'prepareStackTrace').get, Error);
        return error => {
            const own = describe(error, 'message');
            const message = own && describe(own, 'value')?.value;
            const trace = typeof prepare() !== 'function' ? stack(error) : undefined;
            return [typeof message === 'string' ? message : undefined,
                    typeof trace === 'string' ? trace : undefined];
        };
    })()"#,
    )
}

pub(super) fn diagnostic<'js>(
    ctx: &Ctx<'js>,
    reader: &Function<'js>,
    error: Error,
    max_line: usize,
    message_limit: usize,
    fallback: &str,
) -> Failure {
    if !error.is_exception() {
        return error.to_string().into();
    }
    let thrown = ctx.catch();
    if !thrown.is_error() {
        return fallback.into();
    }
    let details = reader.call::<_, Array>((thrown,)).and_then(|details| {
        Ok((
            details.get::<Option<String>>(0)?,
            details.get::<Option<String>>(1)?,
        ))
    });
    let Ok((message, stack)) = details else {
        if ctx.has_exception() {
            let _ = ctx.catch();
        }
        return fallback.into();
    };
    let message = message.map_or_else(
        || fallback.into(),
        |message| message.chars().take(message_limit).collect(),
    );
    let location = stack.as_deref().and_then(|stack| {
        stack.lines().find_map(|frame| {
            let frame = frame.trim_start().strip_prefix("at ")?;
            let site = frame
                .strip_suffix(')')
                .and_then(|frame| frame.rsplit_once(" ("))
                .map_or(frame, |(_, site)| site);
            let position = site.strip_prefix(SOURCE_FILE)?.strip_prefix(':')?;
            let (line, column) = position.split_once(':')?;
            let line: std::num::NonZeroU32 = line.parse().ok()?;
            let column: i32 = column.parse().ok()?;
            let column = u32::try_from(column)
                .ok()
                .and_then(std::num::NonZeroU32::new);
            (line.get() as usize <= max_line).then_some((line, column))
        })
    });
    match location {
        Some((line, column)) => Failure::Source(SourceDiagnostic {
            line,
            column,
            message,
            log: Vec::new(),
            warnings: Vec::new(),
        }),
        None => message.into(),
    }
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
            let Failure::Source(invalid) = invalid else { panic!("{invalid:?}") };
            assert_eq!(invalid.line.get(), 2);
            assert!(invalid.column.is_some());
            let import = compile(&ctx, "import thing from './local.js';").unwrap_err();
            let Failure::Source(import) = import else { panic!("{import:?}") };
            assert_eq!(import.line.get(), 1);
            assert!(import.column.is_some());
        });
    }
}

#[cfg(test)]
#[test]
fn worker_reports_owned_source_lines_for_parse_and_runtime_errors() {
    use crate::{
        arrangement::Arrangement,
        project_view::ProjectView,
        wire::{Outcome, Request, RunMode},
    };

    let run = |source: &str, mode: RunMode| {
        let request = Request {
            mode,
            source: source.into(),
            arguments: serde_json::json!({}),
            project: ProjectView::default(),
            new_track_ids: None,
            user_tools: Vec::new(),
            arrangement: Arrangement::default(),
        };
        let mut reply = Vec::new();
        super::serve(serde_json::to_vec(&request).unwrap().as_slice(), &mut reply).unwrap();
        serde_json::from_slice::<Outcome<Failure>>(&reply).unwrap()
    };

    for (source, mode, expected_line, message) in [
        (
            "// synthetic\r\nexport\r\ndefault tool({name:'Synthetic', run() {\r\n  throw Error('synthetic runtime');\r\n}});",
            RunMode::Run,
            4,
            Some("synthetic runtime"),
        ),
        ("// synthetic\nconst value = ;", RunMode::Run, 2, None),
        (
            "// synthetic\r\nexport default tool({\n  run( { });",
            RunMode::CheckSyntax,
            3,
            None,
        ),
        (
            "const problem = Error('synthetic');\nproblem.stack = '    at nota-script.js:99:1';\nObject.defineProperty(problem, 'message', { get() { throw Error('getter ran'); } });\nthrow problem;",
            RunMode::Run,
            1,
            Some("JavaScript exception"),
        ),
    ] {
        let Err(Failure::Source(diagnostic)) = run(source, mode) else {
            panic!("missing source diagnostic for {source}");
        };
        assert_eq!(diagnostic.line.get(), expected_line);
        if let Some(message) = message {
            assert_eq!(diagnostic.message, message);
        }
        assert!(!diagnostic.to_string().contains(SOURCE_FILE));
    }

    assert!(matches!(
        run("// synthetic\u{2028}const value = ;", RunMode::CheckSyntax),
        Err(Failure::Rejected(_))
    ));
    assert!(matches!(
        run(
            "Error.prepareStackTrace = () => 'at nota-script.js:1:1';\nthrow Error('custom stack');",
            RunMode::Run,
        ),
        Err(Failure::Rejected(message)) if message == "custom stack"
    ));
}
