use super::*;

pub(super) fn kind(kind: DefinitionKind) -> Option<DiagnosticCode> {
    Some(match kind {
        DefinitionKind::Function | DefinitionKind::Field => DiagnosticCode::NonSnakeCase,
        DefinitionKind::Struct
        | DefinitionKind::Enum
        | DefinitionKind::Union
        | DefinitionKind::Trait
        | DefinitionKind::TypeAlias
        | DefinitionKind::Variant => DiagnosticCode::NonUpperCamelCase,
        DefinitionKind::Const | DefinitionKind::Static => DiagnosticCode::NonScreamingCase,
        _ => return None,
    })
}

pub(super) fn check(
    module: &ParsedModule,
    sources: &SourceMap,
    out: &mut Vec<Diagnostic>,
    code: DiagnosticCode,
    name: &str,
    span: impl FnOnce() -> Span,
) {
    let bare = name.trim_start_matches('_');
    let valid = bare.is_empty()
        || match code {
            DiagnosticCode::NonSnakeCase => bare.bytes().all(|c| !c.is_ascii_uppercase()),
            DiagnosticCode::NonScreamingCase => bare.bytes().all(|c| !c.is_ascii_lowercase()),
            DiagnosticCode::NonUpperCamelCase => {
                bare.as_bytes()[0].is_ascii_uppercase() && !bare.contains('_')
            }
            _ => unreachable!("命名 lint 闭集"),
        };
    if !valid {
        // 只有不合规的名称才需要在语法树中定位标识符。
        emit(module, sources, out, code, name, span());
    }
}
