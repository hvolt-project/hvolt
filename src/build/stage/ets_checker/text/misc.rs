//! 其余文本规则：`@Require`/禁止初始化的组件属性、Kit 的命名空间导入、
//! `@Concurrent`、`@Extend` 参数个数、函数级装饰器。判据全是 `ctx.source` 上的文本扫描。

use super::super::{
    concurrent_on_method_violations, extend_argument_count_violations,
    forbidden_initialization_violations, global_function_decorator_violations,
    kit_namespace_import_violations, required_not_initialized_violations, TextFinding,
};

pub(in super::super) fn forbidden_initialization_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, name, property, decorator, code) in forbidden_initialization_violations(source) {
        found.push((Some(at), "ERROR", code, format!(
                "The '@{decorator}' property '{property}' in the custom component '{name}' cannot be initialized here (forbidden to specify)."
            )));
    }
    found
}

pub(in super::super) fn required_not_initialized_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (at, name, property, code) in required_not_initialized_violations(source) {
        let message = if code == "10905316" {
            format!("The property '{property}' in the custom component '{name}' is missing (mandatory to specify).")
        } else {
            format!(
                "'@Require' decorated '{property}' must be initialized through the component constructor."
            )
        };
        found.push((Some(at), "ERROR", code, message));
    }
    found
}

pub(in super::super) fn kit_namespace_import_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for at in kit_namespace_import_violations(source) {
        found.push((
            Some(at),
            "ERROR",
            "10311007",
            "Namespace import or export of Kit is not supported currently.".to_string(),
        ));
    }
    found
}

pub(in super::super) fn concurrent_on_method_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for at in concurrent_on_method_violations(source) {
        found.push((
            Some(at),
            "ERROR",
            "10905123",
            "'@Concurrent' can not be used on method, please use it on function declaration."
                .to_string(),
        ));
    }
    found
}

pub(in super::super) fn extend_argument_count_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for at in extend_argument_count_violations(source) {
        found.push((
            Some(at),
            "ERROR",
            "10905108",
            "'@Extend' should have one and only one parameter.".to_string(),
        ));
    }
    found
}

pub(in super::super) fn global_function_decorator_text(source: &str) -> Vec<TextFinding> {
    let mut found: Vec<TextFinding> = Vec::new();
    for (offset, code, message) in global_function_decorator_violations(source) {
        found.push((Some(offset), "ERROR", code, message));
    }
    found
}
