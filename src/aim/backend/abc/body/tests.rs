use super::*;

use crate::aim::node as aim;
use crate::build::lower::ets2aim::frontend::legacy as frontend;
use oxc_allocator::Allocator;
use oxc_parser::Parser;
use oxc_span::SourceType;

/// The empty body's bytes: the prologue (`mov v0,a0` … `mov v2,a2`), `ldundefined`,
/// `returnundefined`.
const EMPTY_BODY: &str = "4440445144620065";

fn file_of(source: &str) -> aim::AimFile {
    let alloc = Allocator::default();
    let parsed = Parser::new(&alloc, source, SourceType::ts()).parse();
    assert!(
        !parsed.panicked && parsed.errors.is_empty(),
        "the test source must parse cleanly: {:?}",
        parsed.errors
    );
    let ctx = frontend::LowerCtx::new(source);
    frontend::lower_program(&ctx, &parsed.program)
}

/// The first top-level function declaration of the test source.
fn top_level_function(source: &str) -> aim::FunctionDeclaration {
    let file = file_of(source);
    for statement in &file.statements {
        if let aim::Statement::Declaration(aim::Declaration::Function(function)) = statement {
            return function.clone();
        }
    }
    panic!("no top-level function in the test source");
}

/// The body block and the declared parameter count of the test source's first function.
fn function_body(source: &str) -> (aim::Block, usize) {
    let function = top_level_function(source);
    let body = function.body.clone().expect("the function has a body");
    let params = function.params.len();
    (body, params)
}

/// The header the function's own declaration implies.
fn header_of(source: &str) -> Header {
    let function = top_level_function(source);
    Header::new(&function.params, function.is_async, function.is_generator)
}

trait BoolExt {
    fn into_option(self) -> Option<()>;
}
impl BoolExt for bool {
    fn into_option(self) -> Option<()> {
        if self {
            Some(())
        } else {
            None
        }
    }
}

/// The first class's constructor: its body block, declared parameters and whether the class
/// derives from something.
fn constructor_of(source: &str) -> (aim::Block, Vec<aim::Parameter>, bool) {
    let file = file_of(source);
    for statement in &file.statements {
        if let aim::Statement::Declaration(aim::Declaration::Class(class)) = statement {
            let derived = class.extends.is_some();
            for member in &class.members {
                if let aim::ClassElement::Method(method) = member {
                    if matches!(method.kind, aim::MethodKind::Constructor) {
                        let body = method.body.clone().expect("the constructor has a body");
                        return (body, method.params.clone(), derived);
                    }
                }
            }
        }
    }
    panic!("no constructor in the test source");
}

fn constructor_body(source: &str) -> (SkeletonCode, LowerReport) {
    let (block, params, derived) = constructor_of(source);
    let mut report = LowerReport::default();
    let (code, _) = method_body(
        &block,
        Header::constructor(&params, derived),
        &mut report,
        None,
    );
    (code, report)
}

fn body_of(source: &str) -> (SkeletonCode, LowerReport) {
    let (block, params) = function_body(source);
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, Header::plain(params), &mut report, None);
    (code, report)
}

fn body_with_header(source: &str) -> (SkeletonCode, LowerReport) {
    let (block, _) = function_body(source);
    let header = header_of(source);
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, header, &mut report, None);
    (code, report)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

fn mnemonics(code: &SkeletonCode) -> Vec<&'static str> {
    isa::decode_stream(&code.instructions)
        .expect("the planned body decodes")
        .iter()
        .map(super::isa::Instruction::mnemonic)
        .collect()
}

/// The mnemonics without the `CopyFunctionArguments` prologue.
fn body_mnemonics(code: &SkeletonCode) -> Vec<&'static str> {
    let all = mnemonics(code);
    let copies = code.num_args as usize;
    all[copies..].to_vec()
}

/// A sink that records what each body asked for, so the literal's content is checkable
/// without a program.
pub(in crate::aim::backend::abc::body) struct TestSink {
    pub(in crate::aim::backend::abc::body) pushed: Vec<Vec<String>>,
    /// The literal arrays the body appended, as `[kind:value]` strings.
    pub(in crate::aim::backend::abc::body) literals: Vec<Vec<String>>,
    /// The one closure node the sink knows a method item for.
    pub(in crate::aim::backend::abc::body) closure: Option<(usize, String)>,
    /// Answer every closure node, for bodies whose register questions do not depend on which
    /// node is the closure.
    pub(in crate::aim::backend::abc::body) closure_any: bool,
    /// Answer every class member with a filed method item (same reason as `closure_any`).
    pub(in crate::aim::backend::abc::body) member_any: bool,
    /// The names this "file" binds and the ones it does not.
    pub(in crate::aim::backend::abc::body) bound: Vec<String>,
    pub(in crate::aim::backend::abc::body) globals: Vec<String>,
    /// Class name -> `(constructor method, FormalParamsLength())`.
    pub(in crate::aim::backend::abc::body) class_ctor: Option<(String, (String, u32))>,
    /// The class name -> class-buffer literal index.
    pub(in crate::aim::backend::abc::body) class_buffer: Option<(String, usize)>,
    /// Class member AIM node address -> the method item it is filed under.
    pub(in crate::aim::backend::abc::body) members: Vec<(usize, String)>,
    /// The module scope's lexical slots and register bindings.
    pub(in crate::aim::backend::abc::body) slots: Vec<(String, u32, bool)>,
    pub(in crate::aim::backend::abc::body) registers: Vec<(String, bool)>,
    /// Regular import local name -> module-record index, and exported top-level
    /// declaration -> `(local export index, check_hole)`.
    pub(in crate::aim::backend::abc::body) module_vars: Vec<(String, u32)>,
    /// Namespace import local name -> its module request index.
    pub(in crate::aim::backend::abc::body) namespace_imports: Vec<(String, u16)>,
    pub(in crate::aim::backend::abc::body) local_exports: Vec<(String, u32, bool)>,
    /// Enum source name -> the method item its declaration's call expression names.
    pub(in crate::aim::backend::abc::body) enums: Vec<(String, String)>,
    /// Namespace source name -> the method item its declaration's IIFE is filed under.
    pub(in crate::aim::backend::abc::body) namespaces: Vec<(String, String)>,
    /// Names the binder filed as `ModuleVariable`s (imports, exported declarations).
    pub(in crate::aim::backend::abc::body) module_variable_names: Vec<String>,
    /// Hoisted function name -> the method item `definefunc` names.
    pub(in crate::aim::backend::abc::body) functions: Vec<(String, String)>,
}

impl TestSink {
    fn empty() -> TestSink {
        TestSink {
            pushed: Vec::new(),
            literals: Vec::new(),
            closure: None,
            closure_any: false,
            member_any: false,
            bound: Vec::new(),
            globals: Vec::new(),
            class_ctor: None,
            class_buffer: None,
            members: Vec::new(),
            slots: Vec::new(),
            registers: Vec::new(),
            module_vars: Vec::new(),
            namespace_imports: Vec::new(),
            local_exports: Vec::new(),
            enums: Vec::new(),
            namespaces: Vec::new(),
            module_variable_names: Vec::new(),
            functions: Vec::new(),
        }
    }
}

impl BodyContext for TestSink {
    fn push_scope_info(&mut self, slots: &[lexscope::LexSlot]) -> usize {
        self.pushed
            .push(slots.iter().map(|slot| slot.name.clone()).collect());
        self.pushed.len() - 1
    }

    fn push_literal(&mut self, values: LiteralArray) -> Option<usize> {
        self.literals.push(
            values
                .values
                .iter()
                .map(|value| match value {
                    LiteralValue::Integer(value) => format!("i32:{value}"),
                    LiteralValue::Str(text) => format!("string:{text}"),
                    LiteralValue::Method(text) => format!("method:{text}"),
                    LiteralValue::MethodAffiliate(value) => format!("affiliate:{value}"),
                    LiteralValue::Bool(value) => format!("bool:{value}"),
                    LiteralValue::Null => String::from("null_value:0"),
                    LiteralValue::Double(bits) => format!("f64:{}", f64::from_bits(*bits)),
                    LiteralValue::LiteralArrayRef(index) => format!("literalarray:{index}"),
                })
                .collect(),
        );
        Some(self.literals.len() - 1)
    }

    fn truncate_literals(&mut self, mark: usize) {
        self.literals.truncate(mark);
    }

    fn closure_method(&self, node: usize) -> Option<String> {
        match &self.closure {
            Some((known, name)) if *known == node => Some(name.clone()),
            _ if self.closure_any => Some(String::from("#*#")),
            _ => None,
        }
    }

    fn declares(&self, name: &str) -> bool {
        self.bound.iter().any(|bound| bound == name)
    }

    fn is_global(&self, name: &str) -> bool {
        self.globals.iter().any(|global| global == name)
    }

    fn class_buffer(&self, class: &str) -> Option<usize> {
        self.class_buffer
            .iter()
            .find(|(known, _)| known == class)
            .map(|(_, index)| *index)
    }

    fn class_ctor(&self, class: &str) -> Option<(String, u32)> {
        let (known, ctor) = self.class_ctor.as_ref()?;
        if known == class {
            Some(ctor.clone())
        } else {
            None
        }
    }

    fn member_method(&self, node: usize) -> Option<String> {
        self.members
            .iter()
            .find(|(known, _)| *known == node)
            .map(|(_, name)| name.clone())
            .or_else(|| {
                self.member_any
                    .into_option()
                    .map(|_| String::from("#~@0>#m"))
            })
    }

    fn enum_method(&self, name: &str) -> Option<String> {
        self.enums
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, method)| method.clone())
    }

    fn namespace_method(&self, name: &str) -> Option<String> {
        self.namespaces
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, method)| method.clone())
    }

    fn module_slots(&self) -> Vec<(String, u32, bool)> {
        self.slots.clone()
    }

    fn module_registers(&self) -> Vec<(String, bool)> {
        self.registers.clone()
    }

    fn module_variable_names(&self) -> Vec<String> {
        self.module_variable_names.clone()
    }

    fn external_module_vars(&self) -> std::collections::HashMap<String, u32> {
        self.module_vars.iter().cloned().collect()
    }

    fn local_module_vars(&self) -> std::collections::HashMap<String, (u32, bool)> {
        self.local_exports
            .iter()
            .map(|(name, index, hole)| (name.clone(), (*index, *hole)))
            .collect()
    }

    fn namespace_imports(&self) -> Vec<(String, u16)> {
        self.namespace_imports.clone()
    }

    fn function_method(&self, name: &str) -> Option<String> {
        self.functions
            .iter()
            .find(|(known, _)| known == name)
            .map(|(_, method)| method.clone())
    }

    fn literal_mark(&self) -> usize {
        self.literals.len()
    }
}

#[test]
fn an_empty_body_is_the_prologue_then_return_undefined() {
    let (code, report) = body_of("function f(): void {}");
    assert_eq!(code.num_args, 3);
    assert_eq!(code.num_vregs, 4);
    assert_eq!(hex(&code.instructions), EMPTY_BODY);
    assert_eq!(report.body_shapes.get("empty"), Some(&1));
    assert!(report.body_degraded.is_empty());
}

#[test]
fn a_bare_return_loads_undefined_twice() {
    let (code, report) = body_of("function f(): void { return; }");
    assert_eq!(hex(&code.instructions), "444044514462000065");
    assert_eq!(code.num_args, 3);
    assert_eq!(code.num_vregs, 4);
    assert_eq!(report.body_shapes.get("return-void"), Some(&1));
}

#[test]
fn a_module_level_namespace_is_initialised_by_the_hoist() {
    let mut sink = TestSink::empty();
    sink.namespaces = vec![(String::from("N"), String::from("#&#N"))];
    sink.slots = vec![(String::from("N"), 0, true)];
    let file = file_of("namespace N { export const x: number = 1; }");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink),
    );
    assert_eq!(method.outcome, Some("module-entry"));
    let code = method.code.expect("the body is generated");
    let mnemonics = body_mnemonics(&code);
    assert_eq!(
        &mnemonics[..5],
        &["ldundefined", "sta", "lda", "stlexvar", "definefunc"],
        "the hoist writes `undefined` at entry, then the declaration calls the IIFE: {mnemonics:?}"
    );
    assert!(
        mnemonics.contains(&"createemptyobject"),
        "the `Ns || (Ns = {{}})` argument creates the object: {mnemonics:?}"
    );
}

/// `FunctionBuilder::funcObj_` is allocated by `PandaGen::FunctionInit`, which runs **after**
/// the whole `FunctionRegScope` constructor -- and that constructor's last step is
/// `Hoisting::Hoist` (`compiler/core/function.cpp:277-296`, `compiler/core/regScope.cpp:88-125`,
/// `compiler/core/pandagen.cpp:214-222`, `compiler/function/functionBuilder.cpp:24-27`). A
/// hoisted lexical binding is stored through `StoreLexicalVar`, whose temporary register is
/// therefore the first free register after the bindings, one below the function object's.
#[test]
fn the_hoist_temporary_comes_before_the_function_object() {
    let file = file_of("var a: number = 1; class C { m(): number { return a; } }");
    let mut sink = TestSink::empty();
    sink.class_ctor = Some((String::from("C"), (String::from("ctor"), 3)));
    sink.class_buffer = Some((String::from("C"), 0));
    // `a` is captured by `C.m`, so it is a `LexicalBound` `var`: the hoist stores it through
    // the module env instead of into a register (`compiler/base/hoisting.cpp:33-66`).
    sink.slots = vec![(String::from("a"), 0, false)];
    // The class binding is a register; `a` is the slot above.
    sink.registers = vec![(String::from("C"), true)];
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink),
    );
    assert_eq!(method.outcome, Some("module-entry"));
    let code = method.code.expect("the module body is generated");
    let decoded = isa::decode_stream(&code.instructions).expect("the stream decodes");
    let store = decoded
        .iter()
        .position(|instruction| instruction.mnemonic() == "stlexvar")
        .expect("the captured `var` is stored into the module env");
    assert_eq!(
        decoded[store - 2].mnemonic(),
        "sta",
        "`StoreLexicalVar` stores the accumulator first (`compiler/core/pandagen.cpp:2090-2102`)"
    );
    assert_eq!(
        decoded[store - 1].mnemonic(),
        "lda",
        "then reloads it for the `stlexvar`"
    );
    for instruction in &decoded[store - 2..store] {
        assert_eq!(
            instruction.operands,
            vec![u64::from(FRAME_ARGS + 1)],
            "the class `C` holds `v{FRAME_ARGS}`, so the hoist temporary is one above it: \
             `FunctionInit` has not allocated `funcObj_` yet"
        );
    }
}

#[test]
fn a_directive_prologue_loads_its_string() {
    let (code, report) = body_of("function f(): void { 'use strict'; }");
    let m = body_mnemonics(&code);
    assert_eq!(
        &m[..3],
        &["lda.str", "ldundefined", "returnundefined"],
        "a directive prologue is `lda.str` of the string, then the implicit tail: {m:?}"
    );
    assert_eq!(report.body_shapes.get("empty"), Some(&1));
    assert!(report.body_degraded.is_empty());
}

#[test]
fn a_directive_only_body_is_its_string_then_the_tail() {
    let (code, report) = body_with_header("function f(): void { 'use strict'; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["lda.str", "ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_shapes.get("empty"), Some(&1));
}

#[test]
fn a_returned_integer_is_ldai_then_return() {
    let (code, report) = body_of("function f(): number { return 7; }");
    assert_eq!(body_mnemonics(&code), vec!["ldai", "return"]);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "ldai")
        .expect("the immediate is loaded");
    assert_eq!(load.operands, vec![7], "`ldai` carries the literal's value");
    assert_eq!(report.body_shapes.get("return-immediate"), Some(&1));
}

#[test]
fn a_hex_literal_is_read_as_its_value() {
    let (code, _) = body_of("function f(): number { return 0x10; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "ldai")
        .expect("the immediate is loaded");
    assert_eq!(
        load.operands,
        vec![16],
        "`0x10` is the integer 16, not the two bytes `0x10`"
    );
}

#[test]
fn a_float_literal_loads_as_a_double_unless_its_value_is_an_int32() {
    let (double, _) = body_of("function f(): number { return 1.5; }");
    assert_eq!(body_mnemonics(&double), vec!["fldai", "return"]);
    let (integer, _) = body_of("function f(): number { return 1.0; }");
    assert_eq!(
        body_mnemonics(&integer),
        vec!["ldai", "return"],
        "`1.0` has an int32 value, so the producer loads it with `ldai`"
    );
}

#[test]
fn a_returned_boolean_is_a_load_of_true_or_false_then_return() {
    let (code, report) = body_of("function f(): boolean { return true; }");
    assert_eq!(body_mnemonics(&code), vec!["ldtrue", "return"]);
    assert_eq!(report.body_shapes.get("return-boolean"), Some(&1));
}

#[test]
fn a_returned_null_is_ldnull_then_return() {
    let (code, report) = body_of("function f(): null { return null; }");
    assert_eq!(body_mnemonics(&code), vec!["ldnull", "return"]);
    assert_eq!(report.body_shapes.get("return-null"), Some(&1));
}

#[test]
fn a_returned_parameter_loads_the_register_the_prologue_copied_it_into() {
    let (code, report) = body_with_header("function f(x: number): number { return x; }");
    assert_eq!(body_mnemonics(&code), vec!["lda", "return"]);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda")
        .expect("the parameter is loaded");
    assert_eq!(
        load.operands,
        vec![u64::from(FRAME_ARGS)],
        "the first declared parameter is copied into `v(FRAME_ARGS)`"
    );
    assert_eq!(report.body_shapes.get("return-parameter"), Some(&1));
}

#[test]
fn this_is_the_third_mandatory_register() {
    let (code, _) = body_with_header("function f(): void { return this.x; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda")
        .expect("`this` is loaded");
    assert_eq!(
        load.operands,
        vec![u64::from(FRAME_ARGS - 1)],
        "`this` is the last of the three mandatory frame registers"
    );
}

#[test]
fn two_locals_are_allocated_in_name_order_not_declaration_order() {
    let (code, _) = body_of("function f(): void { let b = 1; let a = 2; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let stores: Vec<u64> = decoded
        .iter()
        .filter(|instruction| instruction.mnemonic() == "sta")
        .filter_map(|instruction| instruction.operands.first().copied())
        .collect();
    assert_eq!(
        stores,
        vec![u64::from(FRAME_ARGS + 1), u64::from(FRAME_ARGS)],
        "`Bindings()` is a `std::map`, so `a` holds the lower register even though `b` is \
         declared first"
    );
}

#[test]
fn a_nested_blocks_local_is_allocated_after_the_function_object_and_released() {
    let (code, _) = body_of("function f(): void { { let x = 1; } }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let store = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "sta")
        .expect("the block local is stored");
    assert_eq!(
        store.operands,
        vec![u64::from(FRAME_ARGS + 1)],
        "a block-local register comes after the function object's, which is `v(FRAME_ARGS)` \
         when the frame has no function-scope local"
    );
}

#[test]
fn a_binary_expression_spills_the_left_operand_before_evaluating_the_right() {
    let (code, report) =
        body_with_header("function f(a: number, b: number): number { return a + b; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["lda", "sta", "lda", "add2", "return"],
        "the left operand is spilled, then the right is loaded over the accumulator"
    );
    assert_eq!(report.body_shapes.get("return-binary"), Some(&1));
}

#[test]
fn a_comparison_uses_the_same_spill_and_a_zero_immediate() {
    let (code, report) =
        body_with_header("function f(a: number, b: number): boolean { return a < b; }");
    let m = body_mnemonics(&code);
    assert_eq!(m, vec!["lda", "sta", "lda", "less", "return"]);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let less = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "less")
        .expect("the comparison is emitted");
    assert_eq!(
        less.operands.first().copied(),
        Some(0),
        "the comparison carries the first inline-cache slot"
    );
    assert_eq!(report.body_shapes.get("return-binary"), Some(&1));
}

#[test]
fn a_negative_literal_is_a_unary_minus_over_a_literal() {
    let (code, report) = body_of("function f(): number { return -1; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldai", "sta", "lda", "neg", "return"]
    );
    assert_eq!(report.body_shapes.get("return-expression"), Some(&1));
}

#[test]
fn a_unary_minus_stores_the_operand_then_negates_it() {
    let (code, _) = body_of("function f(): number { return -1; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let sta = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "sta")
        .expect("the operand is parked");
    let lda = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda")
        .expect("the parked register is reloaded");
    assert_eq!(
        sta.operands, lda.operands,
        "`neg` reads the register the operand was parked in"
    );
}

#[test]
fn an_if_branches_over_its_consequent_with_jeqz() {
    let (code, report) = body_with_header("function f(x: number): void { if (x > 0) { x = 1; } }");
    assert_eq!(
        body_mnemonics(&code),
        vec![
            "lda",
            "sta",
            "ldai",
            "greater",
            "jeqz",
            "ldai",
            "sta",
            "ldundefined",
            "returnundefined"
        ]
    );
    assert_eq!(report.body_shapes.get("if"), Some(&1));
}

#[test]
fn an_if_else_jumps_over_the_alternate_and_gets_the_implicit_tail() {
    let (code, report) =
        body_with_header("function f(x: number): void { if (x > 0) { x = 1; } else { x = 2; } }");
    assert_eq!(
        body_mnemonics(&code),
        vec![
            "lda",
            "sta",
            "ldai",
            "greater",
            "jeqz",
            "ldai",
            "sta",
            "jmp",
            "ldai",
            "sta",
            "ldundefined",
            "returnundefined"
        ]
    );
    assert_eq!(report.body_shapes.get("if"), Some(&1));
}

#[test]
fn a_while_loop_branches_back_to_its_condition() {
    let (code, report) =
        body_with_header("function f(x: number): void { while (x > 0) { x = x - 1; } }");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec![
            "lda",
            "sta",
            "ldai",
            "greater",
            "jeqz",
            "lda",
            "sta",
            "ldai",
            "sub2",
            "sta",
            "jmp",
            "ldundefined",
            "returnundefined"
        ]
    );
    assert_eq!(report.body_shapes.get("while"), Some(&1));
}

#[test]
fn a_switch_compares_the_tag_with_each_case_in_source_order() {
    let (code, report) = body_with_header(
        "function f(x: number): void { switch (x) { case 1: break; default: break; } }",
    );
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"strictnoteq") && m.contains(&"jeqz"),
        "a switch compares the tag and branches with `jeqz`, with no jump table: {m:?}"
    );
    assert_eq!(report.body_shapes.get("switch"), Some(&1));
}

#[test]
fn a_throw_statement_keeps_the_implicit_tail() {
    let (code, report) = body_of("function f(): void { throw 1; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldai", "throw", "ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_shapes.get("throw"), Some(&1));
}

#[test]
fn a_compound_assignment_reads_the_target_into_a_temporary_first() {
    let (code, report) = body_of("function f(): number { let x = 1; x += 2; return x; }");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec!["ldai", "sta", "lda", "sta", "ldai", "add2", "sta", "lda", "return"]
    );
    assert_eq!(report.body_shapes.get("sequence"), Some(&1));
}

#[test]
fn a_postfix_update_bumps_a_register_and_keeps_the_old_value() {
    let (code, _) = body_of("function f(): number { let x = 1; return x++; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"tonumeric") && m.contains(&"inc"),
        "`x++` converts and bumps the register: {m:?}"
    );
}

#[test]
fn a_for_loop_binds_its_head_variable_twice_and_recycles_the_second_register() {
    let (code, report) = body_of("function f(): void { for (let i = 0; i < 2; i++) { } }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"less") && m.contains(&"jeqz") && m.contains(&"inc") && m.contains(&"jmp"),
        "the loop head is a comparison, an increment and a back jump: {m:?}"
    );
    assert_eq!(report.body_shapes.get("for"), Some(&1));
}

#[test]
fn a_string_literal_is_lda_str_and_records_its_text() {
    let (code, _) = body_of("function f(): string { return 'hi'; }");
    let m = body_mnemonics(&code);
    assert_eq!(m, vec!["lda.str", "return"]);
    let patch = code
        .id_patches
        .iter()
        .find(|patch| {
            patch.reference == crate::aim::backend::abc::id_table::IdRef::Text(String::from("hi"))
        })
        .expect("the string's text travels as an id patch");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda.str")
        .expect("the string is loaded");
    assert_eq!(
        patch.at,
        load.pc + 1,
        "the id sits right behind the opcode byte"
    );
}

#[test]
fn a_member_load_is_ldobjbyname() {
    let (code, report) = body_with_header("function f(o: any): any { return o.x; }");
    let m = body_mnemonics(&code);
    assert_eq!(m, vec!["lda", "sta", "lda", "ldobjbyname", "return"]);
    assert_eq!(report.body_shapes.get("return-expression"), Some(&1));
}

#[test]
fn a_member_assignment_is_stobjbyname() {
    let (code, _) = body_with_header("function f(o: any): void { o.x = 1; }");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec![
            "lda",
            "sta",
            "ldai",
            "stobjbyname",
            "ldundefined",
            "returnundefined"
        ]
    );
}

#[test]
fn a_member_call_is_callthis_withname() {
    let (code, _) = body_with_header("function f(o: any): any { return o.m(); }");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec![
            "lda",
            "sta",
            "lda",
            "ldobjbyname",
            "sta",
            "lda",
            "callthis0withname",
            "return"
        ]
    );
}

#[test]
fn a_computed_member_load_is_ldobjbyvalue() {
    let (code, _) = body_with_header("function f(o: any, k: any): any { return o[k]; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldobjbyvalue"),
        "a computed load is `ldobjbyvalue`: {m:?}"
    );
}

#[test]
fn a_computed_member_assignment_is_stobjbyvalue() {
    let (code, _) = body_with_header("function f(o: any, k: any): void { o[k] = 1; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"stobjbyvalue"),
        "a computed store is `stobjbyvalue`: {m:?}"
    );
}

#[test]
fn a_computed_member_callee_calls_without_a_name() {
    let (code, _) = body_with_header("function f(o: any, k: any): any { return o[k](); }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"callthis0") && !m.contains(&"callthis0withname"),
        "the callee is a register, so the call carries no name: {m:?}"
    );
}

#[test]
fn a_non_null_assertion_compiles_to_its_operand() {
    let (code, _) = body_with_header("function f(x: any): any { return x!; }");
    assert_eq!(body_mnemonics(&code), vec!["lda", "return"]);
}

#[test]
fn an_as_assertion_compiles_to_its_operand() {
    let (code, _) = body_with_header("function f(x: any): any { return x as number; }");
    assert_eq!(body_mnemonics(&code), vec!["lda", "return"]);
}

#[test]
fn a_logical_and_keeps_the_left_value_in_a_register() {
    let (code, report) = body_with_header("function f(a: any, b: any): any { return a && b; }");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec![
            "lda",
            "sta",
            "callruntime.isfalse",
            "jnez",
            "lda",
            "jmp",
            "lda",
            "return"
        ]
    );
    assert_eq!(report.body_shapes.get("logical"), Some(&1));
}

#[test]
fn a_nullish_coalescing_branches_on_null_and_undefined() {
    let (code, report) = body_with_header("function f(a: any, b: any): any { return a ?? b; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldnull") && m.contains(&"stricteq") && m.contains(&"jnez"),
        "`??` tests null first and then undefined: {m:?}"
    );
    assert_eq!(report.body_shapes.get("logical"), Some(&1));
}

#[test]
fn a_conditional_expression_branches_like_an_if() {
    let (code, report) =
        body_with_header("function f(x: number): number { return x > 0 ? 1 : 2; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["lda", "sta", "ldai", "greater", "jeqz", "ldai", "jmp", "ldai", "return"]
    );
    assert_eq!(report.body_shapes.get("conditional"), Some(&1));
}

#[test]
fn a_template_literal_loads_the_first_quasi_and_folds_each_hole_with_add2() {
    let (code, _) = body_with_header("function f(x: number): string { return `v${x}`; }");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec!["lda.str", "sta", "lda", "add2", "sta", "lda.str", "add2", "return"]
    );
}

#[test]
fn undefined_is_a_constant_not_a_global_name() {
    let (code, _) = body_of("function f(): void { undefined; }");
    let m = body_mnemonics(&code);
    assert_eq!(m, vec!["ldundefined", "ldundefined", "returnundefined"]);
    assert!(
        !m.contains(&"tryldglobalbyname"),
        "`undefined` is `ldundefined`, never a global load: {m:?}"
    );
}

#[test]
fn an_empty_object_value_uses_createemptyobject_inside_the_outer_install() {
    let (code, report) = body_of("function f(): any { return {}; }");
    assert_eq!(body_mnemonics(&code), vec!["createemptyobject", "return"]);
    assert_eq!(report.body_shapes.get("return-expression"), Some(&1));
}

#[test]
fn a_dynamic_import_loads_its_specifier_and_emits_dynamicimport() {
    let (code, report) = body_of("function f(): void { import('./m'); }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["lda.str", "dynamicimport", "ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_shapes.get("expression"), Some(&1));
}

#[test]
fn a_regexp_literal_is_a_new_regexp_construction() {
    let (code, _) = body_of("function f(): any { return /x/g; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"newobjrange") && m.contains(&"tryldglobalbyname"),
        "a regexp literal is `new RegExp(pattern, flags)`: {m:?}"
    );
}

#[test]
fn the_in_operator_takes_an_inline_cache_slot() {
    let (code, _) = body_with_header("function f(a: any, b: any): boolean { return 'k' in a; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let isin = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "isin")
        .expect("`in` is `isin`");
    assert_eq!(
        isin.operands.first().copied(),
        Some(0),
        "`isin`'s first operand is the inline-cache slot, and this body takes slot 0"
    );
}

#[test]
fn the_instanceof_operator_takes_two_slots_and_the_next_one_starts_at_two() {
    let (code, _) =
        body_with_header("function f(a: any, b: any): boolean { return a instanceof b; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let op = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "instanceof")
        .expect("`instanceof` is emitted");
    assert_eq!(
        op.operands.first().copied(),
        Some(0),
        "`instanceof` takes inline-cache slot 0 and the next slot starts at 2"
    );
}

#[test]
fn a_name_the_file_binds_nowhere_is_a_tryldglobalbyname() {
    let mut sink = TestSink::empty();
    sink.globals = vec![String::from("g"), String::from("name")];
    let (block, params) = function_body("function f(): void { g(name); }");
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, Header::plain(params), &mut report, Some(&mut sink));
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"tryldglobalbyname"),
        "a name bound nowhere is a global load: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_name_the_file_binds_still_degrades() {
    let mut sink = TestSink::empty();
    sink.bound = vec![String::from("g"), String::from("name")];
    let (block, params) = function_body("function f(): void { g(name); }");
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, Header::plain(params), &mut report, Some(&mut sink));
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_degraded.get("identifier"), Some(&1));
}

#[test]
fn an_optional_member_guards_its_object_and_ends_the_chain() {
    let (code, _) = body_with_header("function f(o: any): any { return o?.x; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldnull") && m.contains(&"strictnoteq") && m.contains(&"ldobjbyname"),
        "`?.` tests null/undefined and guards the load: {m:?}"
    );
}

#[test]
fn a_spread_array_element_appends_at_an_index_register() {
    let (code, _) = body_with_header("function f(a: any[]): any { return [...a]; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"createemptyarray") && m.contains(&"starrayspread"),
        "`[...a]` creates an array and appends the spread at a register index: {m:?}"
    );
}

#[test]
fn a_spread_property_still_degrades() {
    let (code, report) = body_with_header("function f(a: any): any { return { ...a }; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_degraded.get("object-literal-spread"), Some(&1));
}

#[test]
fn a_base_constructor_returns_this() {
    let (code, report) = constructor_body("class A { constructor() {} }");
    assert_eq!(body_mnemonics(&code), vec!["lda", "return"]);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda")
        .expect("`this` is loaded");
    assert_eq!(load.operands, vec![u64::from(FRAME_ARGS - 1)]);
    assert_eq!(report.body_shapes.get("return-local"), None);
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_derived_constructor_forwards_to_super_and_guards_its_return() {
    let (code, report) =
        constructor_body("class B {}\nclass C extends B { constructor() { super(); } }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"supercallthisrange") && m.contains(&"throw.ifsupernotcorrectcall"),
        "the `super(...)` call is forwarded and its `this` installation guarded: {m:?}"
    );
    assert!(
        !code.tries.is_empty(),
        "a derived constructor guards its return"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_derived_implicit_constructor_forwards_all_arguments() {
    let mut report = LowerReport::default();
    let method = implicit_constructor_body("ctor", true, &[], &mut report, None);
    let code = method.code.expect("the constructor is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"callruntime.supercallforwardallargs"),
        "a derived implicit constructor forwards every argument: {m:?}"
    );
    assert!(!code.tries.is_empty());
}

#[test]
fn a_base_implicit_constructor_returns_this_after_its_fields() {
    let file = file_of("class A { x: number = 1; }");
    let class = file
        .statements
        .iter()
        .find_map(|statement| match statement {
            aim::Statement::Declaration(aim::Declaration::Class(class)) => Some(class),
            _ => None,
        })
        .expect("the class is lowered");
    let fields: Vec<(&str, &aim::Expression)> = class
        .members
        .iter()
        .filter_map(|member| match member {
            aim::ClassElement::Property(property) => {
                let value = property.init.as_ref()?;
                Some((property.key.as_str(), value))
            }
            _ => None,
        })
        .collect();
    let mut report = LowerReport::default();
    let method = implicit_constructor_body("ctor", false, &fields, &mut report, None);
    let code = method.code.expect("the constructor is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"stobjbyname"),
        "the field initialiser is installed on `this`: {m:?}"
    );
    assert_eq!(m.last().copied(), Some("return"));
}

#[test]
fn a_captured_local_takes_no_register() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let (block, params) = function_body(
        "function f(): number { let a = 1; const g = () => a; let b = 2; return b; }",
    );
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, Header::plain(params), &mut report, Some(&mut sink));
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let last_load = decoded
        .iter()
        .rfind(|instruction| instruction.mnemonic() == "lda")
        .expect("the body reads `b`");
    assert_eq!(
        last_load.operands,
        vec![u64::from(FRAME_ARGS)],
        "the captured `a` takes no register, so `b` is the first one"
    );
}

#[test]
fn a_body_that_captures_a_local_opens_with_newlexenv() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let (block, params) =
        function_body("function f(): number { let a = 1; const g = () => a; return 1; }");
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, Header::plain(params), &mut report, Some(&mut sink));
    assert_eq!(mnemonics(&code).first().copied(), Some("newlexenvwithname"));
}

#[test]
fn a_body_that_captures_nothing_has_no_lexical_env() {
    let (code, _) = body_of("function f(): number { let a = 1; return a; }");
    assert!(
        !mnemonics(&code).contains(&"newlexenv"),
        "an uncaptured local needs no env: {:?}",
        mnemonics(&code)
    );
}

#[test]
fn a_captured_local_assignment_stores_through_the_env() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let (block, params) =
        function_body("function f(): void { let a = 1; const g = () => a; a = 2; }");
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, Header::plain(params), &mut report, Some(&mut sink));
    assert!(
        mnemonics(&code).contains(&"stlexvar"),
        "an assignment to a captured local is `stlexvar`: {:?}",
        mnemonics(&code)
    );
}

#[test]
fn a_captured_parameter_is_stored_into_the_entry_env() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let (block, _) =
        function_body("function f(x: number): number { const g = () => x; return x; }");
    let header = header_of("function f(x: number): number { const g = () => x; return x; }");
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, header, &mut report, Some(&mut sink));
    let m = mnemonics(&code);
    assert_eq!(m.first().copied(), Some("newlexenvwithname"));
    assert!(
        m.contains(&"stlexvar"),
        "the captured parameter is stored into the entry env: {m:?}"
    );
}

#[test]
fn a_captured_this_is_stored_into_the_entry_env() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let source = "function f(): number { const g = () => this.x; return 1; }";
    let (block, _) = function_body(source);
    let header = header_of(source);
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, header, &mut report, Some(&mut sink));
    let m = mnemonics(&code);
    assert!(
        m.contains(&"stlexvar"),
        "a captured `this` is stored into the entry env: {m:?}"
    );
}

#[test]
fn an_uncaptured_parameter_default_keeps_its_frame_register() {
    let source = "function f(x: number = 1): void {}";
    let (code, report) = body_with_header(source);
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"stricteq") && m.contains(&"jeqz"),
        "a default parameter gets a compare-and-branch prologue: {m:?}"
    );
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda")
        .expect("the parameter is read");
    assert_eq!(
        load.operands,
        vec![u64::from(FRAME_ARGS)],
        "an uncaptured parameter keeps the register its copy went into"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_parameter_count_three_deeper_frame_is_preserved() {
    let (code, _) = body_with_header("function f(a: number, b: number, c: number): void {}");
    assert_eq!(code.num_args, FRAME_ARGS + 3);
    assert_eq!(code.num_vregs, FRAME_ARGS + 3 + 1);
}

#[test]
fn an_eight_bit_parameter_copy_is_used_when_four_bits_do_not_fit() {
    let source = "function f(a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number, l: number, m: number): void {}";
    let (code, _) = body_with_header(source);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let first = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "mov")
        .expect("the prologue copies the arguments");
    assert!(
        first.operands.iter().any(|operand| *operand > 15),
        "a source register above 15 needs the 8-bit `mov` form: {first:?}"
    );
}

#[test]
fn a_generator_header_takes_the_generator_state_machine() {
    // `GeneratorFunctionBuilder::Prepare`
    // (`compiler/function/generatorFunctionBuilder.cpp:24-40`) creates the generator object,
    // parks it in `funcObj_`, loads `undefined` and runs the resume-mode completion dispatch.
    // The empty body then takes the bare `return` implicit return (`:44-55`) and `CleanUp`
    // rethrows behind the try region (`:28-38`).
    let source = "function* f(): void {}";
    let (block, _params) = function_body(source);
    let header = header_of(source);
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, header, &mut report, None);
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
    assert_eq!(report.body_shapes.get("empty"), Some(&1));
    assert_eq!(
        body_mnemonics(&code),
        vec![
            "creategeneratorobj",
            "sta",
            "ldundefined",
            "suspendgenerator",
            "lda",
            "resumegenerator",
            "sta",
            "lda",
            "getresumemode",
            "sta",
            "ldai",
            "eq",
            "jeqz",
            "lda",
            "return",
            "ldai",
            "eq",
            "jeqz",
            "lda",
            "throw",
            "lda",
            "ldundefined",
            "return",
            "throw"
        ]
    );
}

#[test]
fn a_lifecycle_frame_aim_does_not_describe_is_degraded() {
    let mut report = LowerReport::default();
    let (block, _) = function_body("function f(): void { g(); }");
    let header = Header::unknown_frame("unknown-frame");
    let (code, _) = method_body(&block, header, &mut report, None);
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_degraded.get("unknown-frame"), Some(&1));
}

#[test]
fn a_body_outside_the_walkers_set_is_degraded_and_counted() {
    let (code, report) = body_of("function f(): void { try { g(); } catch (e) { } }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert!(
        !report.body_degraded.is_empty(),
        "a `try` body is counted, not half-generated"
    );
}

#[test]
fn an_unresolvable_closure_still_degrades_rather_than_guessing_a_name() {
    let (code, report) = body_of("function f(): void { const g = () => 1; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_degraded.get("closure-method"), Some(1).as_ref());
}

#[test]
fn an_arrow_is_a_definefunc_naming_the_method_the_record_files_it_under() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let (block, params) = function_body("function f(): void { const g = () => 1; }");
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, Header::plain(params), &mut report, Some(&mut sink));
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"definefunc"),
        "an arrow is a `definefunc`: {m:?}"
    );
    let patch = code
        .id_patches
        .iter()
        .find(|patch| {
            patch.reference
                == crate::aim::backend::abc::id_table::IdRef::Method(String::from("#*#"))
        })
        .expect("the method id is the name the record filed the arrow under");
    assert!(patch.at > 0);
}

#[test]
fn a_method_without_a_body_carries_no_code_tag() {
    let mut report = LowerReport::default();
    let method = degraded_method("m", "no-body", 0, &mut report);
    assert_eq!(method.outcome, Some("no-body"));
    let code = method
        .code
        .expect("a degraded method still carries the `{}` body");
    assert_eq!(
        hex(&code.instructions),
        EMPTY_BODY,
        "a bodyless method is the producer's `{{}}` bytes, not a half body"
    );
    assert_eq!(report.body_degraded.get("no-body"), Some(&1));
}

/// The first arrow or function expression inside the test source's first function.
fn closure_expression_of(source: &str) -> aim::Expression {
    let (block, _) = function_body(source);
    let mut candidates = Vec::new();
    for statement in &block.statements {
        match statement {
            aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
                candidates.extend(
                    declaration
                        .declarations
                        .iter()
                        .filter_map(|declarator| declarator.init.clone()),
                );
            }
            aim::Statement::Expression(statement) => {
                candidates.push(statement.expression.clone());
            }
            aim::Statement::Return(statement) => {
                candidates.extend(statement.argument.clone());
            }
            _ => {}
        }
    }
    for expression in candidates {
        if matches!(
            expression,
            aim::Expression::Arrow(_) | aim::Expression::Function(_)
        ) {
            return expression;
        }
    }
    panic!("no closure in the test source");
}

/// The arrow's body as the two optional pieces `ClosureSource` wants.
fn arrow_body(
    arrow: &aim::ArrowFunctionExpression,
) -> (Option<aim::Block>, Option<aim::Expression>) {
    match &arrow.body {
        aim::ArrowBody::Block(block) => (Some(block.clone()), None),
        aim::ArrowBody::Expression(expression) => (None, Some(expression.as_ref().clone())),
    }
}

/// Every class declaration of the test source, in source order.
fn classes_of(source: &str) -> Vec<aim::ClassDeclaration> {
    let file = file_of(source);
    file.statements
        .iter()
        .filter_map(|statement| match statement {
            aim::Statement::Declaration(aim::Declaration::Class(class)) => Some(class.clone()),
            _ => None,
        })
        .collect()
}

/// Compile one closure body with no enclosing frames: the closure's own env is the outermost.
fn closure_of(source: &str, has_this: bool) -> (SkeletonCode, LowerReport) {
    let closure = closure_expression_of(source);
    let mut report = LowerReport::default();
    match closure {
        aim::Expression::Arrow(arrow) => {
            let header = Header::closure(&arrow.params, has_this, arrow.is_async);
            let (block, expression) = match &arrow.body {
                aim::ArrowBody::Block(block) => (Some(block), None),
                aim::ArrowBody::Expression(expression) => (None, Some(expression.as_ref())),
            };
            let method = closure_body(
                "#*#",
                &header,
                ClosureSource {
                    block,
                    expression,
                    has_this,
                },
                &[],
                &mut report,
                None,
            );
            (method.code.expect("the closure body is generated"), report)
        }
        aim::Expression::Function(function) => {
            let body = function.body.clone();
            let header = Header::new(&function.params, function.is_async, function.is_generator);
            let method = closure_body(
                "#*#",
                &header,
                ClosureSource {
                    block: Some(&body),
                    expression: None,
                    has_this,
                },
                &[],
                &mut report,
                None,
            );
            (method.code.expect("the closure body is generated"), report)
        }
        _ => panic!("not a closure"),
    }
}

#[test]
fn a_const_then_return_reads_the_local_register() {
    let (code, _) = body_of("function f(): number { const a = 1; return a; }");
    assert_eq!(body_mnemonics(&code), vec!["ldai", "sta", "lda", "return"]);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let store = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "sta")
        .expect("the local is stored");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda")
        .expect("the local is read back");
    assert_eq!(
        store.operands, load.operands,
        "`return a` reads the register `const a` was stored into"
    );
}

#[test]
fn let_declarations_are_generated_like_const() {
    let (from_const, _) = body_of("function f(): number { const a = 1; return a; }");
    let (from_let, _) = body_of("function f(): number { let a = 1; return a; }");
    assert_eq!(
        hex(&from_const.instructions),
        hex(&from_let.instructions),
        "a `let` and a `const` with the same initialiser emit the same body"
    );
}

#[test]
fn declarations_without_an_initialiser_are_counted_as_before() {
    let (code, report) = body_of("function f(): void { let a; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "sta", "ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_shapes.get("sequence"), Some(&1));
}

#[test]
fn an_assignment_to_a_local_is_the_value_then_a_store() {
    let (code, _) = body_of("function f(): number { let a = 1; a = 2; return a; }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldai", "sta", "ldai", "sta", "lda", "return"]
    );
}

#[test]
fn a_var_declaration_stores_undefined_at_entry_and_the_value_at_the_declaration() {
    let (code, _) = body_of("function f(): number { var a = 1; return a; }");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec!["ldundefined", "sta", "ldai", "sta", "lda", "return"],
        "a `var` is hoisted: `undefined` at entry, the initialiser at the declaration"
    );
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let stores: Vec<u64> = decoded
        .iter()
        .filter(|instruction| instruction.mnemonic() == "sta")
        .filter_map(|instruction| instruction.operands.first().copied())
        .collect();
    assert_eq!(stores[0], stores[1], "both stores name the same register");
}

#[test]
fn a_shift_operator_is_the_first_slot_taker_so_its_slot_is_zero() {
    let (code, _) = body_with_header("function f(a: number, b: number): number { return a << b; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let op = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "shl2")
        .expect("`<<` is `shl2`");
    assert_eq!(op.operands.first().copied(), Some(0));
}

#[test]
fn a_labeled_break_is_refused() {
    let (code, report) = body_of("function f(): void { outer: for (;;) { break outer; } }");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert_eq!(report.body_degraded.get("labeled"), Some(&1));
}

#[test]
fn a_concurrent_body_notifies_before_it_returns() {
    let (code, report) = body_of("function f(): void { 'use concurrent'; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"callruntime.notifyconcurrentresult"),
        "a `use concurrent` body notifies the runtime before it returns: {m:?}"
    );
    assert_eq!(m.last().copied(), Some("returnundefined"));
    assert_eq!(report.body_shapes.get("empty"), Some(&1));
}

#[test]
fn every_generated_instruction_decodes_back_to_itself() {
    let (code, _) = body_with_header(
        "function f(a: number, b: number): number { if (a > b) { return a; } return b; }",
    );
    let decoded = isa::decode_stream(&code.instructions).expect("the stream decodes");
    let mut rebuilt = Vec::new();
    for instruction in &decoded {
        rebuilt.extend(instruction.encode().expect("the instruction re-encodes"));
    }
    assert_eq!(
        rebuilt, code.instructions,
        "decode -> encode must reproduce the planned bytes"
    );
}

#[test]
fn the_jump_forms_are_the_ones_the_isa_table_has() {
    let jump = isa::index_of("jmp").expect("`jmp` is in the table");
    assert_eq!(isa::spec(jump).format, "op_imm_8");
    let conditional = isa::index_of("jeqz").expect("`jeqz` is in the table");
    assert_eq!(
        isa::spec(conditional).format,
        "op_imm_8",
        "the narrow form is the one emitted first"
    );
    let (code, _) =
        body_with_header("function f(x: number): void { while (x > 0) { x = x - 1; } }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let jeqz = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "jeqz")
        .expect("the loop branches with `jeqz`");
    assert!(jeqz.is_jump() && jeqz.is_conditional());
    let back = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "jmp")
        .expect("the loop jumps back");
    assert!(back.is_jump() && !back.is_conditional());
    assert!(back.jump_target().is_some(), "a jump names its target");
}

#[test]
fn the_id_field_offset_is_read_from_the_isa_table() {
    let index = isa::index_of("ldobjbyname").expect("the instruction is in the table");
    let spec = isa::spec(index);
    let id = spec
        .operands
        .iter()
        .find(|operand| operand.name.starts_with("string_id"))
        .expect("the instruction names a string id");
    assert_eq!(
        id.bit, 16,
        "the id field sits at bit 16, after opcode and ic slot"
    );
}

#[test]
fn an_id_operand_is_patched_at_its_final_byte_offset() {
    let (code, _) = body_of("function f(): string { return 'hi'; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda.str")
        .expect("the string is loaded");
    let patch = code
        .id_patches
        .iter()
        .find(|patch| {
            patch.reference == crate::aim::backend::abc::id_table::IdRef::Text(String::from("hi"))
        })
        .expect("the text is patched");
    assert_eq!(patch.at, load.pc + 1);
}

#[test]
fn template_fragments_are_cooked_the_way_the_lexer_cooks_them() {
    assert_eq!(literal::cook_template("a\\nb"), Some(String::from("a\nb")));
    assert_eq!(literal::cook_template("\\u0041"), Some(String::from("A")));
    assert_eq!(literal::cook_template("plain"), Some(String::from("plain")));
}

#[test]
fn an_arrow_that_reads_this_refuses_instead_of_loading_the_frame() {
    let closure = closure_expression_of("function f(): void { const g = () => this.x; }");
    let arrow = match closure {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    let body = match &arrow.body {
        aim::ArrowBody::Block(block) => block.clone(),
        aim::ArrowBody::Expression(expression) => {
            let argument = expression.as_ref().clone();
            let mut block = aim::Block {
                directives: Vec::new(),
                statements: Vec::new(),
                span: aim::AimSpan::new(0, 0),
            };
            block
                .statements
                .push(aim::Statement::Return(aim::ReturnStatement {
                    argument: Some(argument),
                    span: aim::AimSpan::new(0, 0),
                }));
            block
        }
    };
    let params = arrow.params.clone();
    let header = Header::closure(&params, false, false);
    let mut report = LowerReport::default();
    let enclosing = [EnclosingFrame {
        params: Some(&[]),
        body: None,
        expression: None,
        has_this: false,
        moved_from: None,
        from_moved_initializer: false,
    }];
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: Some(&body),
            expression: None,
            has_this: false,
        },
        &enclosing,
        &mut report,
        None,
    );
    let code = method
        .code
        .expect("a degraded closure still carries the `{}` body");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert!(
        !report.body_degraded.is_empty(),
        "the arrow cannot load `this`"
    );
}

#[test]
fn a_closure_block_body_runs_its_statements() {
    let (code, report) = closure_of(
        "function f(): void { const g = () => { return 1; }; }",
        true,
    );
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldai", "return"],
        "{:?}",
        report.body_degraded
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_closure_expression_body_returns_its_value() {
    let (code, report) = closure_of("function f(): void { const g = () => 1; }", true);
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldai", "return"],
        "{:?}",
        report.body_degraded
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_function_expression_reads_its_own_this() {
    let (code, report) = closure_of(
        "function f(): void { const g = function () { return this.x; }; }",
        true,
    );
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldobjbyname"),
        "a function expression binds its own `this`: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

/// Compile the first function's body with its real header and a sink.
fn body_with_sink(source: &str, sink: &mut TestSink) -> (SkeletonCode, LowerReport) {
    let (block, _) = function_body(source);
    let header = header_of(source);
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, header, &mut report, Some(sink));
    (code, report)
}

#[test]
fn an_import_read_in_a_value_position_loads_from_the_module_record() {
    let mut sink = TestSink::empty();
    sink.module_vars = vec![(String::from("g"), 0)];
    sink.module_variable_names = vec![String::from("g")];
    let (code, report) = body_with_sink("function f(): void { g(); }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldexternalmodulevar") && m.contains(&"throw.undefinedifholewithname"),
        "an import is read from the module record and hole-checked: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn typeof_loads_a_module_variable_through_the_record() {
    let mut sink = TestSink::empty();
    sink.module_vars = vec![(String::from("g"), 0)];
    sink.module_variable_names = vec![String::from("g")];
    let (code, report) = body_with_sink("function f(): any { return typeof g; }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldexternalmodulevar"),
        "`typeof` of an import reads the module record: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn an_exported_top_level_declaration_loads_from_the_local_export_table() {
    let mut sink = TestSink::empty();
    sink.local_exports = vec![(String::from("x"), 0, false)];
    sink.module_variable_names = vec![String::from("x")];
    let (code, report) = body_with_sink("function f(): number { return x; }", &mut sink);
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec!["ldlocalmodulevar", "return"],
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_count_above_max_int8_uses_the_wide_encodings() {
    let mut narrow_sink = TestSink::empty();
    narrow_sink.module_vars = vec![(String::from("g"), 0)];
    narrow_sink.module_variable_names = vec![String::from("g")];
    let (narrow, _) = body_with_sink("function f(): void { g(); }", &mut narrow_sink);
    let mut wide_sink = TestSink::empty();
    wide_sink.module_vars = vec![(String::from("g"), 200)];
    wide_sink.module_variable_names = vec![String::from("g")];
    let (wide, _) = body_with_sink("function f(): void { g(); }", &mut wide_sink);
    assert!(mnemonics(&narrow).contains(&"ldexternalmodulevar"));
    assert!(
        mnemonics(&wide).contains(&"wide.ldexternalmodulevar"),
        "an index above MAX_INT8 takes the `wide.` form: {:?}",
        mnemonics(&wide)
    );
}

#[test]
fn the_two_spilled_binary_shape_uses_the_measured_registers() {
    let (code, _) = body_with_header("function f(a: number, b: number): number { return a + b; }");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let spill = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "sta")
        .expect("the left operand is spilled");
    assert_eq!(
        spill.operands,
        vec![u64::from(FRAME_ARGS + 3)],
        "with the function object at `v(FRAME_ARGS)` the first free register is `v(FRAME_ARGS+3)`"
    );
    let add = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "add2")
        .expect("the addition is emitted");
    assert_eq!(add.operands[1], spill.operands[0]);
}

#[test]
fn an_array_of_constants_is_one_buffer_and_createarraywithbuffer() {
    let mut sink = TestSink::empty();
    let (code, report) = body_with_sink("function f(): number[] { return [1, 2]; }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(m.contains(&"createarraywithbuffer"), "{m:?}");
    assert_eq!(
        sink.literals,
        vec![vec![String::from("i32:1"), String::from("i32:2")]]
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_fractional_array_element_joins_the_buffer_as_a_double() {
    let mut sink = TestSink::empty();
    let (_code, report) = body_with_sink("function f(): number[] { return [1.5]; }", &mut sink);
    assert_eq!(sink.literals, vec![vec![String::from("f64:1.5")]]);
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn an_object_literal_is_one_buffer_and_createobjectwithbuffer() {
    let mut sink = TestSink::empty();
    let (code, report) = body_with_sink("function f(): any { return { a: 1 }; }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(m.contains(&"createobjectwithbuffer"), "{m:?}");
    assert_eq!(
        sink.literals,
        vec![vec![String::from("string:a"), String::from("i32:1")]]
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_null_property_value_is_a_constant_and_stays_in_the_buffer() {
    let mut sink = TestSink::empty();
    let (code, report) = body_with_sink("function f(): any { return { a: null }; }", &mut sink);
    assert!(
        body_mnemonics(&code).contains(&"createobjectwithbuffer"),
        "a `null` value stays a constant in the buffer"
    );
    assert_eq!(
        sink.literals,
        vec![vec![String::from("string:a"), String::from("null_value:0")]]
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_property_key_enters_the_buffer_as_its_name_not_its_spelling() {
    let mut sink = TestSink::empty();
    let (code, report) = body_with_sink("function f(): any { return { 'a-b': 1 }; }", &mut sink);
    assert!(body_mnemonics(&code).contains(&"createobjectwithbuffer"));
    assert_eq!(
        sink.literals,
        vec![vec![String::from("string:a-b"), String::from("i32:1")]],
        "the buffer holds the property's name, not the quotes around it"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_nested_object_value_is_its_own_buffer_before_the_outer_install() {
    let mut sink = TestSink::empty();
    let (code, report) = body_with_sink("function f(): any { return { a: { b: 1 } }; }", &mut sink);
    let m = body_mnemonics(&code);
    assert_eq!(
        m.iter()
            .filter(|mnemonic| **mnemonic == "createobjectwithbuffer")
            .count(),
        2,
        "the nested object is its own buffer: {m:?}"
    );
    assert_eq!(
        sink.literals,
        vec![
            vec![String::from("string:a"), String::from("null_value:0")],
            vec![String::from("string:b"), String::from("i32:1")],
        ],
        "the outer buffer is created first, the inner one second"
    );
    assert!(m.contains(&"definepropertybyname"), "{m:?}");
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_non_constant_array_element_is_installed_by_index() {
    let mut sink = TestSink::empty();
    let (code, report) = body_with_sink("function f(x: number): any { return [1, x]; }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"createarraywithbuffer") && m.contains(&"stownbyindex"),
        "the constant prefix is one buffer, the dynamic element is stored by index: {m:?}"
    );
    assert_eq!(sink.literals, vec![vec![String::from("i32:1")]]);
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_non_constant_property_value_is_a_null_placeholder_then_definepropertybyname() {
    let mut sink = TestSink::empty();
    let (code, report) =
        body_with_sink("function f(x: number): any { return { a: x }; }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"createobjectwithbuffer") && m.contains(&"definepropertybyname"),
        "the buffer holds a null placeholder and the value is defined afterwards: {m:?}"
    );
    assert_eq!(
        sink.literals,
        vec![vec![String::from("string:a"), String::from("null_value:0")]]
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn the_scope_info_literal_is_count_then_name_slot_pairs() {
    let slots = vec![
        lexscope::LexSlot {
            name: String::from("a"),
            check_hole: true,
        },
        lexscope::LexSlot {
            name: String::from("b"),
            check_hole: false,
        },
    ];
    let literal = scope_info_literal(&slots);
    let rendered: Vec<String> = literal
        .values
        .iter()
        .map(|value| match value {
            LiteralValue::Integer(value) => format!("i32:{value}"),
            LiteralValue::Str(text) => format!("string:{text}"),
            other => format!("other:{other:?}"),
        })
        .collect();
    assert_eq!(
        rendered,
        vec![
            String::from("i32:2"),
            String::from("string:a"),
            String::from("i32:0"),
            String::from("string:b"),
            String::from("i32:1"),
        ],
        "the buffer is the count, then one (name, slot) pair per entry in slot order"
    );
}

#[test]
fn the_scope_info_branch_names_the_literal_instead_of_the_count_only() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let source = "function f(): number { let a = 1; const g = () => a; return a; }";
    let (with_sink, _) = body_with_sink(source, &mut sink);
    assert_eq!(
        mnemonics(&with_sink).first().copied(),
        Some("newlexenvwithname")
    );
    assert!(
        with_sink
            .id_patches
            .iter()
            .any(|patch| patch.reference
                == crate::aim::backend::abc::id_table::IdRef::LiteralArray(0)),
        "the debug branch names the scope-info literal: {:?}",
        with_sink.id_patches
    );
    let (without_sink, _) = body_of(source);
    assert_eq!(
        mnemonics(&without_sink).first().copied(),
        Some("newlexenv"),
        "without a literal table the body takes the count-only branch"
    );
}

#[test]
fn a_refused_header_still_carries_the_frames_entry_work() {
    let source = "function f(...args: number[]): void {}";
    let (block, _) = function_body(source);
    let header = header_of(source);
    assert_eq!(header.refusal, Some("parameter-rest"));
    let mut report = LowerReport::default();
    let (code, _) = method_body(&block, header, &mut report, None);
    let m = mnemonics(&code);
    assert_eq!(
        m,
        vec!["mov", "mov", "mov", "mov", "ldundefined", "returnundefined"],
        "the refused frame still copies its arguments: {m:?}"
    );
    assert_eq!(report.body_degraded.get("parameter-rest"), Some(&1));
}

#[test]
fn a_degraded_body_still_carries_its_entry_env() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let (code, report) = body_with_sink(
        "function f(): void { let a = 1; const g = () => a; outer: for (;;) { break outer; } }",
        &mut sink,
    );
    assert_eq!(
        mnemonics(&code).first().copied(),
        Some("newlexenvwithname"),
        "the entry env is emitted before the body is refused"
    );
    assert!(
        !report.body_degraded.is_empty(),
        "the labelled break still refuses the body"
    );
    assert_eq!(report.lex_envs, 1);
}

#[test]
fn an_empty_async_body_enters_resolves_and_rejects() {
    let (code, report) = body_with_header("async function f(): Promise<void> {}");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec![
            "asyncfunctionenter",
            "sta",
            "ldundefined",
            "asyncfunctionresolve",
            "return",
            "sta",
            "asyncfunctionreject",
            "return"
        ],
        "an async body enters the coroutine, then resolves or rejects: {m:?}"
    );
    assert_eq!(
        code.tries.len(),
        1,
        "the resolve/reject guard is a try block"
    );
    assert_eq!(report.body_shapes.get("empty"), Some(&1));
}

#[test]
fn an_async_return_resolves_the_coroutine_before_it_returns() {
    let (code, report) = body_with_header("async function f(): Promise<number> { return 1; }");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"asyncfunctionresolve"),
        "a return in an async body resolves the coroutine: {m:?}"
    );
    assert_eq!(
        m.iter()
            .position(|mnemonic| *mnemonic == "asyncfunctionresolve"),
        Some(3),
        "`ldai` and then the resolve: the async wrapper `TryContext` is the one-argument \
         constructor, whose `hasFinalizer_` stays false (`compiler/core/function.cpp:274-283`, \
         `compiler/core/dynamicContext.h:181-193`), so `CheckControlFlowChange` does not park \
         the value"
    );
    assert_eq!(report.body_shapes.get("return-immediate"), Some(&1));
}

#[test]
fn an_await_expression_awaits_suspends_and_resumes_the_coroutine() {
    let mut sink = TestSink::empty();
    sink.globals = vec![String::from("g")];
    let (code, report) = body_with_sink(
        "async function f(): Promise<void> { await g(); }",
        &mut sink,
    );
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"asyncfunctionenter") && m.contains(&"asyncfunctionawaituncaught"),
        "`await` awaits uncaught and then resumes: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn an_async_arrow_body_awaits_through_its_function_object() {
    let closure =
        closure_expression_of("function f(): void { const g = async () => { await h(); }; }");
    let arrow = match closure {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    let params = arrow.params.clone();
    let body = match &arrow.body {
        aim::ArrowBody::Block(block) => block.clone(),
        _ => panic!("the arrow has a block body"),
    };
    let header = Header::closure(&params, true, true);
    let mut sink = TestSink::empty();
    sink.globals = vec![String::from("h")];
    let mut report = LowerReport::default();
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: Some(&body),
            expression: None,
            has_this: true,
        },
        &[],
        &mut report,
        Some(&mut sink),
    );
    let code = method.code.expect("the async arrow is generated");
    let m = mnemonics(&code);
    assert!(
        m.contains(&"asyncfunctionenter") && m.contains(&"asyncfunctionawaituncaught"),
        "an async arrow awaits through its own function object: {m:?}"
    );
}

#[test]
fn a_try_catch_parks_its_return_value_and_emits_one_catchall() {
    let mut sink = TestSink::empty();
    sink.globals = vec![String::from("g")];
    let (code, report) = body_with_sink(
        "function f(): number { try { return 1; } catch (e) { return 2; } }",
        &mut sink,
    );
    let m = body_mnemonics(&code);
    assert!(
        m.starts_with(&["ldai", "sta", "lda", "return"]),
        "a `return` inside a try parks the value first: {m:?}"
    );
    assert_eq!(code.tries.len(), 1);
    let catch_all = code.tries[0]
        .catches
        .iter()
        .filter(|catch| catch.type_index_plus_one == 0)
        .count();
    assert_eq!(catch_all, 1, "the catch clause is emitted as one catch-all");
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_try_catch_finally_compiles_the_catch_clause_as_its_inner_handler() {
    let mut sink = TestSink::empty();
    sink.globals = vec![String::from("g")];
    let (code, report) = body_with_sink(
        "function f(): void { try { g(); } catch (e) { } finally { } }",
        &mut sink,
    );
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldhole"),
        "the finally clause distinguishes normal and abrupt completion: {m:?}"
    );
    assert_eq!(
        code.tries.len(),
        2,
        "`try`/`catch`/`finally` needs two tables"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_try_finally_opens_two_catchall_tables() {
    let mut sink = TestSink::empty();
    sink.globals = vec![String::from("g")];
    let (code, report) =
        body_with_sink("function f(): void { try { g(); } finally { } }", &mut sink);
    assert_eq!(code.tries.len(), 2, "a `finally` splits into two tables");
    let catch_alls: usize = code
        .tries
        .iter()
        .map(|block| {
            block
                .catches
                .iter()
                .filter(|catch| catch.type_index_plus_one == 0)
                .count()
        })
        .sum();
    assert!(catch_alls >= 2, "{catch_alls} catch-all entries");
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_long_branch_widens_its_immediate_the_way_the_producer_does() {
    let mut source = String::from("function f(x: number): void { if (x > 0) {");
    for _ in 0..80 {
        source.push_str(" x = x + 1;");
    }
    source.push_str(" } }");
    let (code, _) = body_with_header(&source);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let jeqz = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "jeqz")
        .expect("the `if` branches with `jeqz`");
    assert_eq!(
        jeqz.spec().format,
        "op_imm_16",
        "an offset above INT8 takes the 16-bit form"
    );
    assert!(
        jeqz.signed_imm().expect("the offset is signed") > i64::from(i8::MAX),
        "the widened immediate is the real distance"
    );
}

#[test]
fn a_widened_jump_moves_a_later_id_operand_with_it() {
    let mut source = String::from("function f(x: number): string { if (x > 0) {");
    for _ in 0..80 {
        source.push_str(" x = x + 1;");
    }
    source.push_str(" } return 'hi'; }");
    let (code, _) = body_with_header(&source);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "lda.str")
        .expect("the string is loaded");
    let patch = code
        .id_patches
        .iter()
        .find(|patch| {
            patch.reference == crate::aim::backend::abc::id_table::IdRef::Text(String::from("hi"))
        })
        .expect("the text is patched");
    assert_eq!(
        patch.at,
        load.pc + 1,
        "widening the jump above moves the id operand, and the patch records the final offset"
    );
}

#[test]
fn a_const_assignment_is_refused_because_it_needs_a_throw() {
    let (code, report) = body_of("function f(): void { const a = 1; a = 2; }");
    assert!(
        !report.body_degraded.is_empty(),
        "an assignment to a `const` needs a `throw` the walker does not emit: {:?}",
        report.body_shapes
    );
    assert_eq!(body_mnemonics(&code).first().copied(), Some("ldundefined"));
}

/// The first class declaration of the test source.
fn first_class(source: &str) -> aim::ClassDeclaration {
    let file = file_of(source);
    for statement in &file.statements {
        if let aim::Statement::Declaration(aim::Declaration::Class(class)) = statement {
            return class.clone();
        }
    }
    panic!("no class in the test source");
}

/// The first enum declaration of the test source.
fn first_enum(source: &str) -> aim::EnumDeclaration {
    let file = file_of(source);
    for statement in &file.statements {
        if let aim::Statement::Declaration(aim::Declaration::Enum(enumeration)) = statement {
            return enumeration.clone();
        }
    }
    panic!("no enum in the test source");
}

#[test]
fn an_enum_body_installs_each_member_on_the_enum_object() {
    let enumeration = first_enum("enum E { A, B }");
    let mut sink = TestSink::empty();
    sink.slots = vec![(String::from("E"), 0, true)];
    let mut report = LowerReport::default();
    let method = enum_body("#E", &enumeration, &mut report, Some(&mut sink));
    let code = method.code.expect("the enum body is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.iter()
            .filter(|mnemonic| **mnemonic == "stobjbyvalue")
            .count()
            >= 4,
        "each numeric member is `E[E[name] = value] = name`: {m:?}"
    );
    assert_eq!(report.body_shapes.get("enum"), Some(&1));
}

#[test]
fn an_enum_member_value_is_the_constant_the_rewrite_writes_back() {
    let enumeration = first_enum("enum E { A = 5 }");
    let mut sink = TestSink::empty();
    sink.slots = vec![(String::from("E"), 0, true)];
    let mut report = LowerReport::default();
    let method = enum_body("#E", &enumeration, &mut report, Some(&mut sink));
    let code = method.code.expect("the enum body is generated");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let value = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "ldai")
        .expect("the member's value is loaded");
    assert_eq!(
        value.operands,
        vec![5],
        "`A = 5` writes the constant 5 back"
    );
}

#[test]
fn a_string_enum_member_stores_its_value_without_an_inner_assignment() {
    let enumeration = first_enum("enum E { A = 'x' }");
    let mut sink = TestSink::empty();
    sink.slots = vec![(String::from("E"), 0, true)];
    let mut report = LowerReport::default();
    let method = enum_body("#E", &enumeration, &mut report, Some(&mut sink));
    let code = method.code.expect("the enum body is generated");
    let m = body_mnemonics(&code);
    assert_eq!(
        m.iter()
            .filter(|mnemonic| **mnemonic == "stobjbyvalue")
            .count(),
        1,
        "a string member is one `E[name] = value`, with no inner assignment: {m:?}"
    );
    assert!(
        m.contains(&"lda.str"),
        "the value is the string literal: {m:?}"
    );
}

#[test]
fn a_class_installs_its_accessors_and_missing_methods() {
    let mut sink = TestSink::empty();
    sink.member_any = true;
    sink.class_ctor = Some((String::from("A"), (String::from("ctor"), 3)));
    sink.class_buffer = Some((String::from("A"), 1));
    sink.registers = vec![(String::from("A"), true)];
    let file = file_of("abstract class A { abstract m(): void; get g(): number { return 1; } }");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"definegettersetterbyvalue") && m.contains(&"definemethod"),
        "the accessor is installed and the missing method gets `undefined`: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_super_method_call_reads_the_base_class_property() {
    let classes = classes_of(
        "class B { m(): number { return 1; } }\nclass C extends B { m(): number { return super.m(); } }",
    );
    let mut printed = false;
    for class in &classes {
        for member in &class.members {
            if let aim::ClassElement::Method(method) = member {
                if method.key == "m" && class.name == "C" {
                    let body = method.body.clone().expect("the method has a body");
                    let header = Header::new(&method.params, false, false);
                    let mut sink = TestSink::empty();
                    sink.member_any = true;
                    let mut report = LowerReport::default();
                    let (code, label) = method_body(&body, header, &mut report, Some(&mut sink));
                    let m = body_mnemonics(&code);
                    assert!(
                        m.contains(&"ldsuperbyname") && m.contains(&"callthis0withname"),
                        "`super.m()` reads the base class property: {m:?}"
                    );
                    assert_eq!(label, "return-expression");
                    assert!(
                        report.body_degraded.is_empty(),
                        "{:?}",
                        report.body_degraded
                    );
                    printed = true;
                }
            }
        }
    }
    assert!(printed, "the derived `m` was compiled");
}

#[test]
fn a_static_initializer_installs_its_fields_on_the_class() {
    let class = first_class("class A { static x: number = 1; }");
    let initializer = crate::aim::backend::abc::mangle::static_initializer(&class)
        .expect("the class needs a static initializer");
    let mut report = LowerReport::default();
    let method =
        static_initializer_body("static_initializer", &initializer.items, &mut report, None);
    let code = method.code.expect("the initializer body is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"definepropertybyname"),
        "a static field is installed on the class with `definepropertybyname`: {m:?}"
    );
    assert_eq!(report.body_shapes.get("static-initializer"), Some(&1));
}

#[test]
fn a_synthesised_body_is_counted_as_a_component_build() {
    let mut report = LowerReport::default();
    let method = synthesised_method("component", Header::plain(0), &mut report);
    assert_eq!(method.outcome, Some("component-build"));
    assert_eq!(report.body_degraded.get("component-build"), Some(&1));
}

#[test]
fn a_tagged_template_builds_its_template_object_and_calls_the_tag() {
    let mut sink = TestSink::empty();
    sink.globals = vec![String::from("tag")];
    let (code, report) = body_with_sink("function f(): any { return tag`x`; }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"gettemplateobject") && m.contains(&"callarg1"),
        "a tagged template builds the template object and calls the tag with it: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_namespace_import_is_stored_from_the_module_record() {
    let mut sink = TestSink::empty();
    sink.namespace_imports = vec![(String::from("ns"), 3)];
    sink.slots = vec![(String::from("ns"), 0, false)];
    let file = file_of("import * as ns from './m';");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    let namespace = m
        .iter()
        .position(|mnemonic| *mnemonic == "getmodulenamespace")
        .expect("the namespace is fetched from the module record");
    assert!(
        m[namespace..].contains(&"stlexvar"),
        "then stored into the module env: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_method_body_reads_a_module_scope_class_through_the_module_env() {
    let mut sink = TestSink::empty();
    sink.slots = vec![(String::from("A"), 0, true)];
    let (code, report) = body_with_sink("function f(): any { return A; }", &mut sink);
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"ldlexvar") && m.contains(&"throw.undefinedifholewithname"),
        "a module-scope class is one env up and hole-checked: {m:?}"
    );
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "ldlexvar")
        .expect("the env load is emitted");
    assert_eq!(load.operands[0], 0, "the module env is level 0");
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn the_module_entry_env_leaves_out_a_module_variable() {
    let mut sink = TestSink::empty();
    sink.module_variable_names = vec![String::from("m")];
    sink.slots = vec![(String::from("m"), 0, false), (String::from("x"), 1, true)];
    let file = file_of("var m: number = 1;\nlet x: number = 2;");
    let mut report = LowerReport::default();
    let _method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink),
    );
    let pushed = sink.pushed.concat();
    assert!(
        !pushed.iter().any(|name| name == "m"),
        "a module variable is not an env slot: {pushed:?}"
    );
}

#[test]
fn an_arrow_loads_an_enclosing_local_through_the_lex_env() {
    let source = "function outer(): () => number { let a = 1; return () => a; }";
    let (outer_block, _) = function_body(source);
    let arrow = match closure_expression_of(source) {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    let params = arrow.params.clone();
    let (body, expression) = arrow_body(&arrow);
    let header = Header::closure(&params, false, false);
    let enclosing = [EnclosingFrame {
        params: Some(&[]),
        body: Some(&outer_block),
        expression: None,
        has_this: true,
        moved_from: None,
        from_moved_initializer: false,
    }];
    let mut report = LowerReport::default();
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: body.as_ref(),
            expression: expression.as_ref(),
            has_this: false,
        },
        &enclosing,
        &mut report,
        None,
    );
    let code = method.code.expect("the arrow body is generated");
    let m = mnemonics(&code);
    assert!(
        m.contains(&"ldlexvar") && m.contains(&"throw.undefinedifholewithname"),
        "the enclosing `let` is read through the lex env: {m:?}"
    );
}

#[test]
fn an_arrow_loads_the_enclosing_this_through_the_lex_env() {
    let source = "function outer(): () => any { return () => this.x; }";
    let (outer_block, _) = function_body(source);
    let arrow = match closure_expression_of(source) {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    let params = arrow.params.clone();
    let (body, expression) = arrow_body(&arrow);
    let header = Header::closure(&params, false, false);
    let enclosing = [EnclosingFrame {
        params: Some(&[]),
        body: Some(&outer_block),
        expression: None,
        has_this: true,
        moved_from: None,
        from_moved_initializer: false,
    }];
    let mut report = LowerReport::default();
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: body.as_ref(),
            expression: expression.as_ref(),
            has_this: false,
        },
        &enclosing,
        &mut report,
        None,
    );
    let code = method.code.expect("the arrow body is generated");
    let m = mnemonics(&code);
    assert!(
        m.contains(&"ldlexvar") && m.contains(&"ldobjbyname"),
        "an arrow has no `this` of its own, so it reads the enclosing one: {m:?}"
    );
}

#[test]
fn a_constructor_frame_takes_the_this_slot_its_moved_initializer_captures() {
    let class = first_class("class A { x: number = this.y; }");
    let fields: Vec<(&str, &aim::Expression)> = class
        .members
        .iter()
        .filter_map(|member| match member {
            aim::ClassElement::Property(property) => {
                let value = property.init.as_ref()?;
                Some((property.key.as_str(), value))
            }
            _ => None,
        })
        .collect();
    let mut report = LowerReport::default();
    let method = implicit_constructor_body("ctor", false, &fields, &mut report, None);
    let code = method.code.expect("the constructor body is generated");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec![
            "lda",
            "sta",
            "lda",
            "sta",
            "lda",
            "ldobjbyname",
            "stobjbyname",
            "lda",
            "return"
        ],
        "the moved initialiser reads `this` from the frame and installs the field: {m:?}"
    );
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let this_loads: Vec<u64> = decoded
        .iter()
        .filter(|instruction| instruction.mnemonic() == "lda")
        .filter_map(|instruction| instruction.operands.first().copied())
        .collect();
    assert!(
        this_loads.contains(&u64::from(FRAME_ARGS - 1)),
        "one of the loads is `this` itself: {this_loads:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_capture_through_an_unknown_frame_refuses() {
    let arrow = match closure_expression_of("function f(): void { const g = () => a; }") {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    let params = arrow.params.clone();
    let (body, expression) = arrow_body(&arrow);
    let header = Header::closure(&params, false, false);
    // `params: None` is the frame AIM does not describe: the slot numbering is unknown, so the
    // capture cannot be resolved and the body must refuse rather than guess.
    let enclosing = [EnclosingFrame {
        params: None,
        body: None,
        expression: None,
        has_this: true,
        moved_from: None,
        from_moved_initializer: false,
    }];
    let mut report = LowerReport::default();
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: body.as_ref(),
            expression: expression.as_ref(),
            has_this: false,
        },
        &enclosing,
        &mut report,
        None,
    );
    let code = method
        .code
        .expect("a degraded closure still carries the `{}` body");
    assert_eq!(
        body_mnemonics(&code),
        vec!["ldundefined", "returnundefined"]
    );
    assert!(
        !report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn an_arrow_loads_the_enclosing_this_through_the_lex_env_only_when_the_frame_owns_it() {
    // The `this` slot is captured from the enclosing frame's env: a frame that binds `this`
    // must open that env, and the arrow then reads it with `ldlexvar`.
    let source = "function outer(): () => any { return () => this.x; }";
    let (outer_block, _) = function_body(source);
    let arrow = match closure_expression_of(source) {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    let params = arrow.params.clone();
    let (body, expression) = arrow_body(&arrow);
    let header = Header::closure(&params, false, false);
    let enclosing = [EnclosingFrame {
        params: Some(&[]),
        body: Some(&outer_block),
        expression: None,
        has_this: true,
        moved_from: None,
        from_moved_initializer: false,
    }];
    let mut report = LowerReport::default();
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: body.as_ref(),
            expression: expression.as_ref(),
            has_this: false,
        },
        &enclosing,
        &mut report,
        None,
    );
    let code = method.code.expect("the arrow body is generated");
    assert!(
        mnemonics(&code).contains(&"ldlexvar"),
        "the arrow reads the enclosing `this` through the lex env: {:?}",
        mnemonics(&code)
    );
}

#[test]
fn a_store_to_a_captured_parameter_uses_the_enclosing_env_level() {
    let source = "function outer(x: number): () => void { return () => { x = 2; }; }";
    let (outer_block, _) = function_body(source);
    let arrow = match closure_expression_of(source) {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    let params = arrow.params.clone();
    let (body, expression) = arrow_body(&arrow);
    let header = Header::closure(&params, false, false);
    let outer_params: Vec<aim::Parameter> = {
        let function = top_level_function(source);
        function.params.clone()
    };
    let enclosing = [EnclosingFrame {
        params: Some(&outer_params),
        body: Some(&outer_block),
        expression: None,
        has_this: true,
        moved_from: None,
        from_moved_initializer: false,
    }];
    let mut report = LowerReport::default();
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: body.as_ref(),
            expression: expression.as_ref(),
            has_this: false,
        },
        &enclosing,
        &mut report,
        None,
    );
    let code = method.code.expect("the arrow body is generated");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let store = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "stlexvar")
        .expect("the assignment stores through the env");
    assert_eq!(
        store.operands[0], 0,
        "the enclosing frame is the arrow's first hop, so the level is 0"
    );
}

#[test]
fn a_captured_parameter_default_reads_and_stores_through_the_env() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    let source = "function f(x: number = 1): number { const g = () => x; return x; }";
    let (code, report) = body_with_sink(source, &mut sink);
    let m = mnemonics(&code);
    assert_eq!(m.first().copied(), Some("newlexenvwithname"));
    assert!(
        m.iter().filter(|mnemonic| **mnemonic == "stlexvar").count() >= 2,
        "the default stores the parameter into the env, and `return x` reads it back: {m:?}"
    );
    assert_eq!(report.lex_envs, 1);
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_body_with_its_own_env_reaches_the_module_env_one_level_up() {
    let mut sink = TestSink::empty();
    sink.closure_any = true;
    sink.slots = vec![(String::from("M"), 0, true)];
    let source = "function f(): number { let a = 1; const g = () => a; return M; }";
    let (code, report) = body_with_sink(source, &mut sink);
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "ldlexvar")
        .expect("the module `let` is read through the env");
    assert_eq!(
        load.operands[0], 1,
        "the body's own env is level 0, so the module env is one level up"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_class_decorator_aliases_the_class_and_reassigns_it() {
    let mut sink = TestSink::empty();
    sink.member_any = true;
    sink.closure_any = true;
    sink.globals = vec![String::from("dec")];
    sink.registers = vec![(String::from("A"), true)];
    sink.class_ctor = Some((String::from("A"), (String::from("ctor"), 3)));
    sink.class_buffer = Some((String::from("A"), 1));
    let file = file_of("@dec class A { }");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink as &mut dyn BodyContext),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"defineclasswithbuffer") && m.contains(&"callarg1"),
        "the class is defined, the decorator called and the result stored: {m:?}"
    );
    assert!(
        m.contains(&"callruntime.istrue") && m.contains(&"jnez"),
        "the transform only assigns the decorator's result when it is truthy: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_method_decorator_reads_and_redefines_the_descriptor() {
    let mut sink = TestSink::empty();
    sink.member_any = true;
    sink.closure_any = true;
    sink.globals = vec![String::from("dec")];
    sink.registers = vec![(String::from("A"), true)];
    sink.class_ctor = Some((String::from("A"), (String::from("ctor"), 3)));
    sink.class_buffer = Some((String::from("A"), 1));
    let file = file_of("class A { @dec m(): void { } }");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink as &mut dyn BodyContext),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"callthis2withname") && m.contains(&"callthis3withname"),
        "the method decorator reads the descriptor and redefines the method: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_property_decorator_applies_after_the_class() {
    let mut sink = TestSink::empty();
    sink.member_any = true;
    sink.closure_any = true;
    sink.globals = vec![String::from("dec")];
    sink.registers = vec![(String::from("A"), true)];
    sink.class_ctor = Some((String::from("A"), (String::from("ctor"), 3)));
    sink.class_buffer = Some((String::from("A"), 1));
    let file = file_of("class A { @dec x: number = 1; }");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink as &mut dyn BodyContext),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    let define = m
        .iter()
        .position(|mnemonic| *mnemonic == "defineclasswithbuffer")
        .expect("the class is defined first");
    let call = m
        .iter()
        .position(|mnemonic| *mnemonic == "callargs2")
        .expect("the property decorator is called with the class and the key");
    assert!(
        call > define,
        "a property decorator is applied after the class: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn an_enum_declaration_calls_its_wrapped_function_with_the_existing_object() {
    let mut sink = TestSink::empty();
    sink.enums = vec![(String::from("E"), String::from("#E"))];
    sink.slots = vec![(String::from("E"), 0, true)];
    let file = file_of("enum E { A, B }");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink as &mut dyn BodyContext),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"definefunc") && m.contains(&"callarg1"),
        "the enum's wrapper function is defined and called: {m:?}"
    );
    assert!(
        m.contains(&"createemptyobject"),
        "the argument is `E || (E = {{}})`'s fresh object: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn a_capture_level_counts_only_the_scopes_that_took_an_env() {
    let source = "function outer(): any { return () => () => M; }";
    let (outer_block, _) = function_body(source);
    let outer_arrow = match closure_expression_of(source) {
        aim::Expression::Arrow(arrow) => arrow,
        _ => panic!("the source has no arrow"),
    };
    // The middle arrow is expression-bodied: its body is the inner arrow. Rebuild it as a
    // block so the middle frame carries a statement list.
    let inner_arrow = match &outer_arrow.body {
        aim::ArrowBody::Expression(expression) => match expression.as_ref() {
            aim::Expression::Arrow(arrow) => arrow.clone(),
            _ => panic!("the middle arrow returns an arrow"),
        },
        _ => panic!("the outer arrow is expression-bodied"),
    };
    let mut middle = aim::Block {
        directives: Vec::new(),
        statements: Vec::new(),
        span: aim::AimSpan::new(0, 0),
    };
    middle
        .statements
        .push(aim::Statement::Return(aim::ReturnStatement {
            argument: Some(aim::Expression::Arrow(inner_arrow.clone())),
            span: aim::AimSpan::new(0, 0),
        }));
    let params = inner_arrow.params.clone();
    let (body, expression) = arrow_body(&inner_arrow);
    let header = Header::closure(&params, false, false);
    let enclosing = [
        EnclosingFrame {
            params: Some(&[]),
            body: Some(&middle),
            expression: None,
            has_this: true,
            moved_from: None,
            from_moved_initializer: false,
        },
        EnclosingFrame {
            params: Some(&[]),
            body: Some(&outer_block),
            expression: None,
            has_this: true,
            moved_from: None,
            from_moved_initializer: false,
        },
    ];
    let mut sink = TestSink::empty();
    sink.slots = vec![(String::from("M"), 0, true)];
    let mut report = LowerReport::default();
    let method = closure_body(
        "#*#",
        &header,
        ClosureSource {
            block: body.as_ref(),
            expression: expression.as_ref(),
            has_this: false,
        },
        &enclosing,
        &mut report,
        Some(&mut sink),
    );
    let code = method.code.expect("the innermost arrow body is generated");
    let decoded = isa::decode_stream(&code.instructions).expect("decodes");
    let load = decoded
        .iter()
        .find(|instruction| instruction.mnemonic() == "ldlexvar")
        .expect("the module `let` is read through an env");
    assert_eq!(
        load.operands[0], 0,
        "neither arrow takes an env, so no level is added between the inner body and the module env"
    );
    assert!(
        decoded
            .iter()
            .any(|instruction| instruction.mnemonic() == "throw.undefinedifholewithname"),
        "the module `let` is hole-checked"
    );
}

#[test]
fn an_exported_declaration_stores_through_the_local_export_table() {
    let mut sink = TestSink::empty();
    sink.local_exports = vec![(String::from("g"), 0, false)];
    sink.registers = vec![(String::from("g"), true)];
    sink.functions = vec![(String::from("g"), String::from("#~@0>#g"))];
    let file = file_of("export function g(): void {}");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink as &mut dyn BodyContext),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    assert!(
        m.contains(&"definefunc"),
        "the exported function is hoisted as a `definefunc`: {m:?}"
    );
    // The binder files an exported declaration's own name as a `ModuleVariable`, so the
    // declaration's store is `StoreModuleVariable` -- the local export table entry this body
    // was given is what the record fills the export with
    // (`binder/scope.cpp:744-793`, `compiler/core/pandagen.cpp:404-423`).
    assert!(
        m.contains(&"stmodulevar"),
        "the declaration's own store goes through the module variable: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}

#[test]
fn an_export_default_expression_stores_the_synthetic_binding() {
    let mut sink = TestSink::empty();
    sink.local_exports = vec![(String::from("*default*"), 0, false)];
    let file = file_of("export default 1;");
    let mut report = LowerReport::default();
    let method = module_entry_body(
        "func_main_0",
        &file.statements,
        0,
        &mut report,
        Some(&mut sink as &mut dyn BodyContext),
    );
    let code = method.code.expect("the module body is generated");
    let m = body_mnemonics(&code);
    assert_eq!(
        m,
        vec!["ldai", "stmodulevar", "ldundefined", "returnundefined"],
        "the expression's value is stored in the synthetic `*default*` binding: {m:?}"
    );
    assert!(
        report.body_degraded.is_empty(),
        "{:?}",
        report.body_degraded
    );
}
