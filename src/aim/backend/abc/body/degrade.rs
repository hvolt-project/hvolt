use super::*;

// ---------------------------------------------------------------------------
// Degradation reasons
// ---------------------------------------------------------------------------

/// Why a statement keeps its body out of this batch, as a counter key.
pub(in crate::aim::backend::abc::body) fn statement_reason(
    statement: &aim::Statement,
) -> &'static str {
    use aim::Statement::*;
    match statement {
        Block(_) => "block",
        Break(_) => "break",
        Continue(_) => "continue",
        Debugger(_) => "debugger",
        DoWhile(_) => "do-while",
        Empty(_) => "empty-statement",
        Expression(statement) => expression_reason(&statement.expression),
        ForIn(_) => "for-in",
        ForOf(_) => "for-of",
        For(_) => "for",
        If(_) => "if",
        Labeled(_) => "labeled",
        Return(_) => "return-then-more-statements",
        Switch(_) => "switch",
        Throw(_) => "throw",
        Try(_) => "try",
        While(_) => "while",
        With(_) => "with",
        Declaration(declaration) => declaration_reason(declaration),
        ModuleDeclaration(_) => "module-declaration",
        // 临时透传的未建模声明（`aim::node::PendingDeclaration`，过渡实现）：它是程序级
        // 语句，方法体里不可达，只作计数键 —— 真被计到数就说明有未建模声明走进了这条路径。
        #[expect(deprecated)]
        PendingDeclaration(_) => "pending-declaration",
    }
}

fn declaration_reason(declaration: &aim::Declaration) -> &'static str {
    match declaration {
        aim::Declaration::Variable(declaration) => match declaration.declarations.as_slice() {
            [declarator] => match &declarator.binding {
                aim::BindingPattern::Identifier(_) => {
                    if declarator.init.is_some() {
                        "variable-initializer"
                    } else {
                        "variable-without-initializer"
                    }
                }
                _ => "variable-pattern",
            },
            _ => "variable-multiple",
        },
        aim::Declaration::Function(_) => "function-declaration",
        aim::Declaration::Class(_) => "class-declaration",
        aim::Declaration::Using(_) => "using-declaration",
        aim::Declaration::Enum(_) => "enum",
        aim::Declaration::Namespace(_) => "namespace",
        // A TypeScript-only declaration has no body to degrade: the node is the binding it
        // creates (`aim::InterfaceDeclaration`). One key for both spellings so the report does
        // not grow a bucket per keyword.
        aim::Declaration::Interface(_) | aim::Declaration::TypeAlias(_) => "ts-only-declaration",
    }
}

pub(in crate::aim::backend::abc::body) fn expression_reason(
    expression: &aim::Expression,
) -> &'static str {
    use aim::Expression::*;
    match expression {
        Boolean(_) => "boolean-literal",
        Null(_) => "null",
        Numeric(_) => "numeric-literal",
        BigInt(_) => "bigint-literal",
        RegExp(_) => "regexp-literal",
        String(_) => "string-literal",
        Template(_) => "template-literal",
        Identifier(_) => "identifier",
        Array(_) => "array-literal",
        Arrow(_) => "arrow-function",
        Assignment(_) => "assignment",
        Await(_) => "await",
        Binary(_) => "binary",
        Call(_) => "call",
        Chain(_) => "optional-chain",
        Class(_) => "class-expression",
        Conditional(_) => "conditional",
        Function(_) => "function-expression",
        Import(_) => "import",
        Logical(_) => "logical",
        New(_) => "new",
        Object(_) => "object-literal",
        Parenthesized(_) => "parenthesized",
        Sequence(_) => "sequence",
        TaggedTemplate(_) => "tagged-template",
        This(_) => "this",
        Unary(_) => "unary",
        Update(_) => "update",
        Yield(_) => "yield",
        MetaProperty(_) => "meta-property",
        Super(_) => "super",
        PrivateIn(_) => "private-in",
        JsxElement(_) | JsxFragment(_) => "jsx",
        TsAs(_) => "ts-as",
        TsSatisfies(_) => "ts-satisfies",
        TsTypeAssertion(_) => "ts-type-assertion",
        TsNonNull(_) => "ts-non-null",
        TsInstantiation(_) => "ts-instantiation",
        ComputedMember(_) | StaticMember(_) | PrivateField(_) => "member",
    }
}

/// The opcode a comparison operator lowers to, when this batch has measured its bytes.
///
/// `compare_opcode` is the set `PandaGen::Condition` accepts (`compiler/core/pandagen.cpp:885-927`);
/// `binary_opcode` additionally has the arithmetic operators `PandaGen::Binary` accepts. All of
/// them share one format, `op_imm_8_v_8`, whose first immediate is the type-info slot the
/// producer always writes as zero (measured on `add2`, `greater`, `lesseq`).
pub(in crate::aim::backend::abc::body) fn compare_opcode(operator: &str) -> Option<&'static str> {
    Some(match operator {
        "==" => "eq",
        "!=" => "noteq",
        "===" => "stricteq",
        "!==" => "strictnoteq",
        "<" => "less",
        "<=" => "lesseq",
        ">" => "greater",
        ">=" => "greatereq",
        _ => return None,
    })
}

pub(in crate::aim::backend::abc::body) fn binary_opcode(operator: &str) -> Option<&'static str> {
    if let Some(opcode) = compare_opcode(operator) {
        return Some(opcode);
    }
    Some(match operator {
        "+" => "add2",
        "-" => "sub2",
        "*" => "mul2",
        "/" => "div2",
        "%" => "mod2",
        "**" => "exp",
        "<<" => "shl2",
        ">>" => "ashr2",
        ">>>" => "shr2",
        "&" => "and2",
        "|" => "or2",
        "^" => "xor2",
        // `PandaGen::Binary` (`compiler/core/pandagen.cpp:1065-1071`) emits both with a zero
        // immediate and the left operand's register; the zero is only the placeholder that
        // `UpdateIcSlot` overwrites with the slot number (`assign_ic_slots`), exactly as it
        // does for `add2` and the comparisons, whose immediate is a JIT slot too.
        "in" => "isin",
        "instanceof" => "instanceof",
        _ => return None,
    })
}
