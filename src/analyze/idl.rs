//! `hvolt analyze <file.idl> --idl`: the front half of the SDK `idl` compiler, in process.
//!
//! Upstream basis (the shipped `idl` toolchain binary, whose help text declares the surface):
//! `idl [options] file`, with `--intf-type sa|hdi` picking the dialect, `--dump-ast` printing the
//! parsed module and `--gen-c/cpp/java/rust/ts` producing code. This module implements the parse
//! and dump half only: one recursive-descent pass over the grammar hvolt needs (package and import
//! headers, `sequenceable`/`rawdata` declarations, enums, structs and interfaces with annotated
//! parameters), a JSON AST and a text dump. No SDK process is spawned and no file is written.
//!
//! Dialects. The HDI dialect (`--intf-type hdi`; the 503 real `drivers_interface` files use it)
//! carries a `package` header, `import` statements, `sequenceable`/`rawdata` declarations and
//! methods whose return type may be omitted (the reference prints that as `void`). The SA dialect
//! declares interfaces and enums without a package header. Both are parsed; the payload records
//! which headers were present instead of rejecting a dialect at the door.
//!
//! What this slice does not do, registered as remaining gaps rather than silently claimed: code
//! generation (`--gen-*`), the metadata body (`--dump-metadata`: its `magic_`/`size_` fields come
//! from the reference's metadata builder) and `--hash` (whose algorithm is not in any tree on this
//! host). Those need the reference's codegen templates and metadata builder, which are not
//! vendored here.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use super::{input_value, sha256_hex, Input};
use crate::support::result::Error;

/// Payload version of the JSON AST.
pub(crate) const SCHEMA: &str = "hvolt.analyze.idl/v1";

/// One parsed module: the text dump and the JSON AST.
#[derive(Debug)]
pub(crate) struct Module {
    pub(crate) text: String,
    pub(crate) data: Value,
}

fn idl_error(message: String) -> Error {
    Error::new(super::code("ANALYZE.IDL"), message)
}

/// Parse `path` and render it.
pub(crate) fn parse_file(path: &Path) -> Result<Module, Error> {
    let bytes = std::fs::read(path)
        .map_err(|error| idl_error(format!("cannot read `{}`: {error}", path.display())))?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|error| idl_error(format!("`{}` is not UTF-8: {error}", path.display())))?;
    let parsed = parse(source).map_err(|error| {
        idl_error(format!(
            "`{}`:{}:{}: {}",
            path.display(),
            error.line,
            error.column,
            error.message
        ))
    })?;
    let input = Input {
        path: path.to_path_buf(),
        bytes: bytes.len() as u64,
        sha256: sha256_hex(&bytes),
        format: "idl".to_string(),
    };
    Ok(render(&input, &parsed))
}

/// One declaration in the module.
#[derive(Debug, PartialEq, Eq)]
enum Decl {
    Sequenceable(String),
    Rawdata(String),
    Enum {
        name: String,
        items: Vec<(String, Option<String>)>,
    },
    Struct {
        name: String,
        fields: Vec<Field>,
    },
    Union {
        name: String,
        fields: Vec<Field>,
    },
    Interface {
        name: String,
        methods: Vec<Method>,
    },
}

#[derive(Debug, PartialEq, Eq)]
struct Field {
    ty: String,
    name: String,
}

#[derive(Debug, PartialEq, Eq)]
struct Method {
    name: String,
    return_type: Option<String>,
    oneway: bool,
    params: Vec<Param>,
}

#[derive(Debug, PartialEq, Eq)]
struct Param {
    ty: String,
    name: String,
    direction: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedModule {
    package: Option<String>,
    imports: Vec<String>,
    decls: Vec<Decl>,
}

fn render(input: &Input, module: &ParsedModule) -> Module {
    let mut text = String::new();
    let _ = writeln!(text, "# {SCHEMA}");
    let _ = writeln!(
        text,
        "# input: {} ({} bytes, sha256 {})",
        input.path.display(),
        input.bytes,
        input.sha256
    );
    if let Some(package) = &module.package {
        let _ = writeln!(text, "package: {package}");
    }
    for import in &module.imports {
        let _ = writeln!(text, "import: {import}");
    }
    for decl in &module.decls {
        match decl {
            Decl::Sequenceable(name) => {
                let _ = writeln!(text, "sequenceable {name};");
            }
            Decl::Rawdata(name) => {
                let _ = writeln!(text, "rawdata {name};");
            }
            Decl::Enum { name, items } => {
                let listed: Vec<String> = items
                    .iter()
                    .map(|(item, value)| match value {
                        Some(value) => format!("{item} = {value}"),
                        None => item.clone(),
                    })
                    .collect();
                let _ = writeln!(text, "enum {name} {{ {} }}", listed.join(", "));
            }
            Decl::Struct { name, fields } => {
                let listed: Vec<String> = fields
                    .iter()
                    .map(|field| format!("{} {};", field.ty, field.name))
                    .collect();
                let _ = writeln!(text, "struct {name} {{ {} }}", listed.join(" "));
            }
            Decl::Union { name, fields } => {
                let listed: Vec<String> = fields
                    .iter()
                    .map(|field| format!("{} {};", field.ty, field.name))
                    .collect();
                let _ = writeln!(text, "union {name} {{ {} }}", listed.join(" "));
            }
            Decl::Interface { name, methods } => {
                let _ = writeln!(text, "interface {name} {{");
                for method in methods {
                    let params: Vec<String> = method
                        .params
                        .iter()
                        .map(|param| match &param.direction {
                            Some(direction) => {
                                format!("[{direction}] {} {}", param.ty, param.name)
                            }
                            None => format!("{} {}", param.ty, param.name),
                        })
                        .collect();
                    let _ = writeln!(
                        text,
                        "  {} {}({});",
                        method.return_type.as_deref().unwrap_or("void"),
                        method.name,
                        params.join(", ")
                    );
                }
                let _ = writeln!(text, "}}");
            }
        }
    }
    let data = json!({
        "schema": SCHEMA,
        "input": input_value(input),
        "package": module.package,
        "imports": module.imports,
        "declarations": module.decls.iter().map(decl_value).collect::<Vec<_>>(),
        "count": module.decls.len(),
    });
    Module { text, data }
}

fn decl_value(decl: &Decl) -> Value {
    match decl {
        Decl::Sequenceable(name) => json!({"kind": "sequenceable", "name": name}),
        Decl::Rawdata(name) => json!({"kind": "rawdata", "name": name}),
        Decl::Enum { name, items } => json!({
            "kind": "enum",
            "name": name,
            "items": items
                .iter()
                .map(|(item, value)| json!({"name": item, "value": value}))
                .collect::<Vec<_>>(),
        }),
        Decl::Struct { name, fields } => json!({
            "kind": "struct",
            "name": name,
            "fields": fields
                .iter()
                .map(|field| json!({"type": field.ty, "name": field.name}))
                .collect::<Vec<_>>(),
        }),
        Decl::Union { name, fields } => json!({
            "kind": "union",
            "name": name,
            "fields": fields
                .iter()
                .map(|field| json!({"type": field.ty, "name": field.name}))
                .collect::<Vec<_>>(),
        }),
        Decl::Interface { name, methods } => json!({
            "kind": "interface",
            "name": name,
            "methods": methods
                .iter()
                .map(|method| {
                    json!({
                        "name": method.name,
                        "return": method.return_type.as_deref().unwrap_or("void"),
                        "oneway": method.oneway,
                        "params": method
                            .params
                            .iter()
                            .map(|param| json!({
                                "type": param.ty,
                                "name": param.name,
                                "direction": param.direction,
                            }))
                            .collect::<Vec<_>>(),
                    })
                })
                .collect::<Vec<_>>(),
        }),
    }
}

/// One parse error with a line and a column, both 1-based.
#[derive(Debug)]
struct ParseError {
    line: usize,
    column: usize,
    message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    Ident(String),
    Number(String),
    String(String),
    Punct(char),
    End,
}

#[derive(Debug, Clone)]
struct Spanned {
    token: Token,
    line: usize,
    column: usize,
}

struct Lexer<'a> {
    bytes: &'a [u8],
    position: usize,
    line: usize,
    column: usize,
}

impl<'a> Lexer<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            position: 0,
            line: 1,
            column: 1,
        }
    }

    fn after(&self) -> (usize, usize) {
        (self.line, self.column)
    }

    fn error(&self, message: impl Into<String>) -> ParseError {
        ParseError {
            line: self.line,
            column: self.column,
            message: message.into(),
        }
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.position)?;
        self.position += 1;
        if byte == b'\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(byte)
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.position).copied()
    }

    fn skip_space_and_comments(&mut self) -> Result<(), ParseError> {
        loop {
            match self.peek() {
                Some(byte) if byte.is_ascii_whitespace() => {
                    self.bump();
                }
                Some(b'/') if self.bytes.get(self.position + 1) == Some(&b'/') => {
                    while let Some(byte) = self.bump() {
                        if byte == b'\n' {
                            break;
                        }
                    }
                }
                Some(b'/') if self.bytes.get(self.position + 1) == Some(&b'*') => {
                    self.bump();
                    self.bump();
                    loop {
                        match self.bump() {
                            None => return Err(self.error("unterminated block comment")),
                            Some(b'*') if self.peek() == Some(b'/') => {
                                self.bump();
                                break;
                            }
                            Some(_) => {}
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    fn token(&mut self) -> Result<Token, ParseError> {
        self.skip_space_and_comments()?;
        let Some(byte) = self.peek() else {
            return Ok(Token::End);
        };
        if byte.is_ascii_alphabetic() || byte == b'_' {
            let mut text = String::new();
            while let Some(byte) = self.peek() {
                if byte.is_ascii_alphanumeric() || byte == b'_' {
                    text.push(byte as char);
                    self.bump();
                } else {
                    break;
                }
            }
            return Ok(Token::Ident(text));
        }
        if byte.is_ascii_digit() {
            let mut text = String::new();
            while let Some(byte) = self.peek() {
                if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.' {
                    text.push(byte as char);
                    self.bump();
                } else {
                    break;
                }
            }
            return Ok(Token::Number(text));
        }
        if byte == b'"' {
            self.bump();
            let mut text = String::new();
            loop {
                match self.bump() {
                    None => return Err(self.error("unterminated string literal")),
                    Some(b'"') => break,
                    Some(b'\\') => {
                        if let Some(escaped) = self.bump() {
                            text.push(escaped as char);
                        }
                    }
                    Some(other) => text.push(other as char),
                }
            }
            return Ok(Token::String(text));
        }
        self.bump();
        Ok(Token::Punct(byte as char))
    }
}

fn tokenize(source: &str) -> Result<Vec<Spanned>, ParseError> {
    let mut lexer = Lexer::new(source);
    let mut tokens = Vec::new();
    loop {
        let (line, column) = lexer.after();
        let token = lexer.token()?;
        let end = token == Token::End;
        tokens.push(Spanned {
            token,
            line,
            column,
        });
        if end {
            return Ok(tokens);
        }
    }
}

struct Parser {
    tokens: Vec<Spanned>,
    index: usize,
}

impl Parser {
    fn new(tokens: Vec<Spanned>) -> Self {
        Self { tokens, index: 0 }
    }

    fn position(&self) -> (usize, usize) {
        // Past the end, report where the input stopped instead of a meaningless 0:0.
        self.tokens
            .get(self.index)
            .or_else(|| self.tokens.last())
            .map(|span| (span.line, span.column))
            .unwrap_or((1, 1))
    }

    fn error(&self, message: impl Into<String>) -> ParseError {
        let (line, column) = self.position();
        ParseError {
            line,
            column,
            message: message.into(),
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.index).map(|span| &span.token)
    }

    fn advance(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.index).map(|span| span.token.clone());
        if token.is_some() {
            self.index += 1;
        }
        token
    }

    fn eat_punct(&mut self, punct: char) -> bool {
        if self.peek() == Some(&Token::Punct(punct)) {
            self.index += 1;
            return true;
        }
        false
    }

    fn expect_punct(&mut self, punct: char) -> Result<(), ParseError> {
        match self.advance() {
            Some(Token::Punct(found)) if found == punct => Ok(()),
            other => Err(self.error(format!("expected `{punct}`, found {other:?}"))),
        }
    }

    fn expect_ident(&mut self) -> Result<String, ParseError> {
        match self.advance() {
            Some(Token::Ident(name)) => Ok(name),
            other => Err(self.error(format!("expected an identifier, found {other:?}"))),
        }
    }

    fn parse_module(mut self) -> Result<ParsedModule, ParseError> {
        let mut module = ParsedModule::default();
        while self.peek().is_some() && self.peek() != Some(&Token::End) {
            if self.eat_punct(';') {
                continue;
            }
            let Some(Token::Ident(word)) = self.peek().cloned() else {
                return Err(self.error("expected a module item"));
            };
            match word.as_str() {
                "package" => {
                    self.index += 1;
                    module.package = Some(self.parse_path()?);
                    self.expect_punct(';')?;
                }
                "import" => {
                    self.index += 1;
                    module.imports.push(self.parse_path()?);
                    self.expect_punct(';')?;
                }
                "sequenceable" => {
                    self.index += 1;
                    module.decls.push(Decl::Sequenceable(self.expect_ident()?));
                    self.expect_punct(';')?;
                }
                "rawdata" => {
                    self.index += 1;
                    module.decls.push(Decl::Rawdata(self.expect_ident()?));
                    self.expect_punct(';')?;
                }
                "enum" => module.decls.push(self.parse_enum()?),
                "struct" => module.decls.push(self.parse_struct()?),
                "union" => module.decls.push(self.parse_union()?),
                "interface" => module.decls.push(self.parse_interface()?),
                other => {
                    return Err(self.error(format!("unsupported module item `{other}`")));
                }
            }
        }
        Ok(module)
    }

    fn parse_path(&mut self) -> Result<String, ParseError> {
        let mut parts = vec![self.expect_ident()?];
        while self.eat_punct('.') {
            parts.push(self.expect_ident()?);
        }
        Ok(parts.join("."))
    }

    fn parse_annotations(&mut self) -> Result<Vec<String>, ParseError> {
        let mut annotations = Vec::new();
        while self.eat_punct('[') {
            loop {
                annotations.push(self.expect_ident()?);
                if self.eat_punct(',') {
                    continue;
                }
                break;
            }
            self.expect_punct(']')?;
        }
        Ok(annotations)
    }

    fn parse_enum(&mut self) -> Result<Decl, ParseError> {
        self.index += 1; // `enum`
        let name = self.expect_ident()?;
        self.expect_punct('{')?;
        let mut items = Vec::new();
        loop {
            if self.eat_punct('}') {
                break;
            }
            let item = self.expect_ident()?;
            let value = if self.eat_punct('=') {
                Some(self.capture_expression()?)
            } else {
                None
            };
            items.push((item, value));
            if !self.eat_punct(',') {
                self.expect_punct('}')?;
                break;
            }
        }
        self.eat_punct(';');
        Ok(Decl::Enum { name, items })
    }

    fn parse_struct(&mut self) -> Result<Decl, ParseError> {
        self.index += 1; // `struct`
        let name = self.expect_ident()?;
        self.expect_punct('{')?;
        let mut fields = Vec::new();
        loop {
            if self.eat_punct('}') {
                break;
            }
            self.parse_annotations()?;
            let ty = self.parse_type()?;
            let field = self.expect_ident()?;
            self.expect_punct(';')?;
            fields.push(Field { ty, name: field });
        }
        self.eat_punct(';');
        Ok(Decl::Struct { name, fields })
    }

    fn parse_union(&mut self) -> Result<Decl, ParseError> {
        self.index += 1; // `union`
        let name = self.expect_ident()?;
        self.expect_punct('{')?;
        let mut fields = Vec::new();
        loop {
            if self.eat_punct('}') {
                break;
            }
            self.parse_annotations()?;
            let ty = self.parse_type()?;
            let field = self.expect_ident()?;
            self.expect_punct(';')?;
            fields.push(Field { ty, name: field });
        }
        self.eat_punct(';');
        Ok(Decl::Union { name, fields })
    }

    fn parse_interface(&mut self) -> Result<Decl, ParseError> {
        self.index += 1; // `interface`
        let name = self.expect_ident()?;
        self.expect_punct('{')?;
        let mut methods = Vec::new();
        loop {
            if self.eat_punct('}') {
                break;
            }
            let annotations = self.parse_annotations()?;
            let first = self.expect_ident()?;
            let (return_type, member) = if self.peek() == Some(&Token::Punct('(')) {
                (None, first)
            } else {
                let ty = self.parse_type_suffix(first)?;
                (Some(ty), self.expect_ident()?)
            };
            self.expect_punct('(')?;
            let mut params = Vec::new();
            loop {
                if self.eat_punct(')') {
                    break;
                }
                let param_annotations = self.parse_annotations()?;
                let ty = self.parse_type()?;
                let param = self.expect_ident()?;
                let direction = if param_annotations.is_empty() {
                    None
                } else {
                    Some(param_annotations.join(", "))
                };
                params.push(Param {
                    ty,
                    name: param,
                    direction,
                });
                if !self.eat_punct(',') {
                    self.expect_punct(')')?;
                    break;
                }
            }
            self.expect_punct(';')?;
            methods.push(Method {
                name: member,
                return_type,
                oneway: annotations.iter().any(|annotation| annotation == "oneway"),
                params,
            });
        }
        self.eat_punct(';');
        Ok(Decl::Interface { name, methods })
    }

    /// Capture an enum value expression as text, up to a top-level `,` or `}`.
    fn capture_expression(&mut self) -> Result<String, ParseError> {
        let mut depth = 0_i32;
        let mut parts = Vec::new();
        while let Some(token) = self.peek().cloned() {
            match &token {
                Token::Punct(punct) if depth == 0 && (*punct == ',' || *punct == '}') => break,
                Token::Punct(punct) if *punct == '(' || *punct == '[' => depth += 1,
                Token::Punct(punct) if *punct == ')' || *punct == ']' => depth -= 1,
                _ => {}
            }
            self.index += 1;
            parts.push(match token {
                Token::Ident(word) => word,
                Token::Number(number) => number,
                Token::String(text) => format!("\"{text}\""),
                Token::Punct(punct) => punct.to_string(),
                Token::End => break,
            });
        }
        if parts.is_empty() {
            return Err(self.error("expected an enum value"));
        }
        Ok(join_expression(&parts))
    }

    fn parse_type(&mut self) -> Result<String, ParseError> {
        let first = self.expect_ident()?;
        // The HDI dialect spells some types with a leading keyword: `unsigned char[]`,
        // `struct X[]`, `enum NfcStatus`, `sequenceable Foo`, `long long`.
        let base = match first.as_str() {
            "unsigned" | "signed" | "struct" | "union" | "enum" | "sequenceable" | "rawdata"
            | "interface" => format!("{first} {}", self.expect_ident()?),
            "long" if self.peek() == Some(&Token::Ident("long".to_string())) => {
                self.index += 1;
                String::from("long long")
            }
            _ => first,
        };
        self.parse_type_suffix(base)
    }

    fn parse_type_suffix(&mut self, base: String) -> Result<String, ParseError> {
        let mut ty = base;
        loop {
            if self.eat_punct('<') {
                let mut args = vec![self.parse_type()?];
                while self.eat_punct(',') {
                    args.push(self.parse_type()?);
                }
                self.expect_punct('>')?;
                ty = format!("{ty}<{}>", args.join(", "));
                continue;
            }
            if self.peek() == Some(&Token::Punct('['))
                && self.tokens.get(self.index + 1).map(|span| &span.token)
                    == Some(&Token::Punct(']'))
            {
                self.index += 2;
                ty.push_str("[]");
                continue;
            }
            return Ok(ty);
        }
    }
}

/// Join expression tokens: no spaces between operators, one space between words.
fn join_expression(parts: &[String]) -> String {
    let mut out = String::new();
    for part in parts {
        let word = part
            .chars()
            .next()
            .map(|character| {
                character.is_ascii_alphanumeric() || character == '_' || character == '"'
            })
            .unwrap_or(false);
        let previous_word = out
            .chars()
            .last()
            .map(|character| {
                character.is_ascii_alphanumeric() || character == '_' || character == '"'
            })
            .unwrap_or(false);
        if word && previous_word {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// Parse one IDL source.
fn parse(source: &str) -> Result<ParsedModule, ParseError> {
    Parser::new(tokenize(source)?).parse_module()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SA_SAMPLE: &str = r#"
// The SA dialect: no package header.
interface IIdlTestService {
    void idl_ipc_test_basic_001();
    [oneway] void idl_ipc_test_basic_002();
    boolean idl_ipc_test_basic_101([in] boolean iBool);
    int idl_ipc_test_basic_104([in] int iInt);
    boolean idl_ipc_test_basic_199([in] boolean iBool, [in] long iLong, [in] float iFloat,
        [in] double iDouble, [in] String iString);
}
"#;

    const HDI_SAMPLE: &str = r#"
package ohos.hdi.thermal.v1_0;

import ohos.hdi.thermal.v1_0.ThermalTypes;

sequenceable ThermalData;
rawdata ThermalRaw;

enum ThermalLevel {
    THERMAL_LEVEL_LOW = 1,
    THERMAL_LEVEL_HIGH,
};

struct ThermalInfo {
    int level;
    String name;
};

interface IThermalInterface {
    SetCpuFreq([in] int freq);
    int GetTemperature([in] int type, [out] int[] values);
    [oneway] void Subscribe([in] IThermalCallback callback);
}
"#;

    #[test]
    fn the_sa_sample_parses_to_its_interface() {
        let module = parse(SA_SAMPLE).expect("parse sa sample");
        assert_eq!(module.package, None);
        assert_eq!(module.decls.len(), 1);
        let Decl::Interface { name, methods } = &module.decls[0] else {
            panic!("expected an interface, got {:?}", module.decls[0]);
        };
        assert_eq!(name, "IIdlTestService");
        assert_eq!(methods.len(), 5);
        assert_eq!(methods[0].return_type.as_deref(), Some("void"));
        assert!(!methods[0].oneway);
        assert!(methods[1].oneway);
        assert_eq!(methods[4].params.len(), 5);
        assert_eq!(methods[4].params[1].ty, "long");
        assert_eq!(methods[4].params[4].direction.as_deref(), Some("in"));
    }

    #[test]
    fn the_hdi_sample_keeps_its_headers_and_declarations() {
        let module = parse(HDI_SAMPLE).expect("parse hdi sample");
        assert_eq!(module.package.as_deref(), Some("ohos.hdi.thermal.v1_0"));
        assert_eq!(module.imports, ["ohos.hdi.thermal.v1_0.ThermalTypes"]);
        assert_eq!(module.decls.len(), 5);
        assert_eq!(module.decls[0], Decl::Sequenceable("ThermalData".into()));
        assert_eq!(module.decls[1], Decl::Rawdata("ThermalRaw".into()));
        let Decl::Enum { name, items } = &module.decls[2] else {
            panic!("expected an enum");
        };
        assert_eq!(name, "ThermalLevel");
        assert_eq!(items[0].1.as_deref(), Some("1"));
        assert_eq!(items[1].1, None);
        let Decl::Struct { name, fields } = &module.decls[3] else {
            panic!("expected a struct");
        };
        assert_eq!(name, "ThermalInfo");
        assert_eq!(fields[1].ty, "String");
        let Decl::Interface { name, methods } = &module.decls[4] else {
            panic!("expected an interface");
        };
        assert_eq!(name, "IThermalInterface");
        // An HDI method without a return type is printed as `void`.
        assert_eq!(methods[0].name, "SetCpuFreq");
        assert_eq!(methods[0].return_type, None);
        assert_eq!(methods[1].return_type.as_deref(), Some("int"));
        assert_eq!(methods[1].params[1].ty, "int[]");
        assert_eq!(methods[1].params[1].direction.as_deref(), Some("out"));
        assert!(methods[2].oneway);
    }

    #[test]
    fn generic_types_survive_the_round_trip() {
        let source = "interface IService { List<Map<String, int>> Load([in] int n); };";
        let module = parse(source).expect("parse generics");
        let Decl::Interface { methods, .. } = &module.decls[0] else {
            panic!("expected an interface");
        };
        assert_eq!(
            methods[0].return_type.as_deref(),
            Some("List<Map<String, int>>")
        );
        assert_eq!(methods[0].params[0].ty, "int");
    }

    #[test]
    fn comments_and_blank_lines_are_ignored() {
        let source = "/* block */ // line\n\ninterface I {\n  /* inner */ void m();\n}\n";
        let module = parse(source).expect("parse comments");
        assert_eq!(module.decls.len(), 1);
    }

    #[test]
    fn an_unsupported_module_item_is_an_error() {
        let error = parse("callback C = void(int x);").expect_err("unsupported item");
        assert!(
            error.message.contains("unsupported module item"),
            "{error:?}"
        );
    }

    #[test]
    fn a_missing_group_brace_is_an_error_with_a_position() {
        let error = parse("interface I { void m(); ").expect_err("unterminated interface");
        assert!(error.line >= 1, "{error:?}");
        assert!(!error.message.is_empty(), "{error:?}");
    }

    #[test]
    fn the_text_form_lists_every_declaration() {
        let module = parse(HDI_SAMPLE).expect("parse hdi sample");
        let input = Input {
            path: std::path::PathBuf::from("IThermalInterface.idl"),
            bytes: HDI_SAMPLE.len() as u64,
            sha256: sha256_hex(HDI_SAMPLE.as_bytes()),
            format: "idl".to_string(),
        };
        let rendered = render(&input, &module);
        assert!(rendered.text.contains("package: ohos.hdi.thermal.v1_0"));
        assert!(rendered.text.contains("sequenceable ThermalData;"));
        assert!(rendered
            .text
            .contains("enum ThermalLevel { THERMAL_LEVEL_LOW = 1"));
        assert!(rendered.text.contains("void SetCpuFreq([in] int freq);"));
        assert_eq!(rendered.data["count"], 5);
        assert_eq!(rendered.data["declarations"][4]["kind"], "interface");
    }

    #[test]
    fn a_qualified_type_keeps_its_keyword_and_array_suffix() {
        let source = "interface I { void m([in] unsigned char[] data, [out] struct Info[] info); }";
        let module = parse(source).expect("parse qualified types");
        let Decl::Interface { methods, .. } = &module.decls[0] else {
            panic!("expected an interface");
        };
        assert_eq!(methods[0].params[0].ty, "unsigned char[]");
        assert_eq!(methods[0].params[1].ty, "struct Info[]");
    }

    #[test]
    fn a_union_parses_like_a_struct() {
        let source = "union Value { int i; String s; };";
        let module = parse(source).expect("parse union");
        let Decl::Union { name, fields } = &module.decls[0] else {
            panic!("expected a union");
        };
        assert_eq!(name, "Value");
        assert_eq!(fields[1].ty, "String");
    }

    #[test]
    fn an_enum_value_may_be_an_expression() {
        let source = "enum Pin { PIN_NONE = 0, PIN_SHIFT = 1 << 2, PIN_LAST };";
        let module = parse(source).expect("parse enum expressions");
        let Decl::Enum { items, .. } = &module.decls[0] else {
            panic!("expected an enum");
        };
        assert_eq!(items[1].1.as_deref(), Some("1<<2"));
        assert_eq!(items[2].1, None);
    }
}
