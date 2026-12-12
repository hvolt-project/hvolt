//! `hvolt analyze <file.taihe> --taihe`: the front half of the taihe IDL compiler, in process.
//!
//! Upstream basis: the taihe compiler in `arkcompiler/runtime_core/taihe/compiler` (a Python
//! package driving the ANTLR grammar `compiler/Taihe.g4`, shipped as the `taihe`/`taihec` wrapper),
//! whose CLI exposes `--generate abi-header|abi-source|c-author|cpp-common|cpp-author|cpp-user|
//! pretty-print|modobj-ipc`. The grammar file is the design basis here: this module implements one
//! recursive-descent pass over its declaration surface — `use`/`from ... use`, module-scope
//! attributes (`@!name(...)`), `enum` with an underlying type, `struct`, `union`, `interface`
//! (with `extends`), global `function`, declaration decorators (`@name`, with arguments) and the
//! type forms (`pkg.Name`, `Name<T, ...>`, callback `(name: T) => R`). No Python process is
//! spawned and no file is written.
//!
//! What this slice does not do, registered as remaining gaps: code generation (`--generate
//! abi-header`, `-c-author`, ...), the ANTLR-generated error recovery and the semantic passes
//! (name resolution, mangling, resource tables). Those need the compiler's codegen templates and
//! semantic modules; a parse plus AST is the honest first slice.

use std::fmt::Write as _;
use std::path::Path;

use serde_json::{json, Value};

use super::{input_value, sha256_hex, Input};
use crate::support::result::Error;

/// Payload version of the JSON AST.
pub(crate) const SCHEMA: &str = "hvolt.analyze.taihe/v1";

/// One parsed module: the summary text and the JSON AST.
#[derive(Debug)]
pub(crate) struct Module {
    pub(crate) text: String,
    pub(crate) data: Value,
}

fn taihe_error(message: String) -> Error {
    Error::new(super::code("ANALYZE.TAIHE"), message)
}

/// Parse `path` and render it.
pub(crate) fn parse_file(path: &Path) -> Result<Module, Error> {
    let bytes = std::fs::read(path)
        .map_err(|error| taihe_error(format!("cannot read `{}`: {error}", path.display())))?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|error| taihe_error(format!("`{}` is not UTF-8: {error}", path.display())))?;
    let parsed = parse(source).map_err(|error| {
        taihe_error(format!(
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
        format: "taihe".to_string(),
    };
    Ok(render(&input, &parsed))
}

#[derive(Debug, PartialEq, Eq)]
enum Decl {
    Enum {
        name: String,
        underlying: String,
        items: Vec<EnumItem>,
    },
    Struct {
        name: String,
        fields: Vec<Member>,
    },
    Union {
        name: String,
        fields: Vec<Member>,
    },
    Interface {
        name: String,
        extends: Vec<String>,
        members: Vec<Function>,
    },
    Function(Function),
}

#[derive(Debug, PartialEq, Eq)]
struct EnumItem {
    name: String,
    value: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Member {
    name: String,
    ty: Option<TypeExpr>,
}

#[derive(Debug, PartialEq, Eq)]
struct Function {
    name: String,
    attrs: Vec<String>,
    params: Vec<Param>,
    return_type: Option<TypeExpr>,
}

#[derive(Debug, PartialEq, Eq)]
struct Param {
    name: String,
    ty: TypeExpr,
}

/// A type as written, with the decorators that prefixed it (`@arraybuffer Array<u8>`).
#[derive(Debug, PartialEq, Eq)]
struct TypeExpr {
    text: String,
    attrs: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ParsedModule {
    uses: Vec<String>,
    scope_attrs: Vec<String>,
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
    for use_item in &module.uses {
        let _ = writeln!(text, "use: {use_item}");
    }
    for scope in &module.scope_attrs {
        let _ = writeln!(text, "scope: {scope}");
    }
    for decl in &module.decls {
        match decl {
            Decl::Enum {
                name,
                underlying,
                items,
            } => {
                let _ = writeln!(text, "enum {name}: {underlying} ({} items)", items.len());
            }
            Decl::Struct { name, fields } => {
                let _ = writeln!(text, "struct {name} ({} fields)", fields.len());
            }
            Decl::Union { name, fields } => {
                let _ = writeln!(text, "union {name} ({} fields)", fields.len());
            }
            Decl::Interface {
                name,
                extends,
                members,
            } => {
                let parents = if extends.is_empty() {
                    String::new()
                } else {
                    format!(": {}", extends.join(", "))
                };
                let _ = writeln!(
                    text,
                    "interface {name}{parents} ({} members)",
                    members.len()
                );
                for member in members {
                    let params: Vec<String> = member
                        .params
                        .iter()
                        .map(|param| format!("{}: {}", param.name, type_text(&param.ty)))
                        .collect();
                    let _ = writeln!(
                        text,
                        "  {}({}){};",
                        member.name,
                        params.join(", "),
                        match &member.return_type {
                            Some(ty) => format!(": {}", ty.text),
                            None => String::new(),
                        }
                    );
                }
            }
            Decl::Function(function) => {
                let params: Vec<String> = function
                    .params
                    .iter()
                    .map(|param| format!("{}: {}", param.name, type_text(&param.ty)))
                    .collect();
                let _ = writeln!(
                    text,
                    "function {}({}){};",
                    function.name,
                    params.join(", "),
                    match &function.return_type {
                        Some(ty) => format!(": {}", ty.text),
                        None => String::new(),
                    }
                );
            }
        }
    }
    let data = json!({
        "schema": SCHEMA,
        "input": input_value(input),
        "uses": module.uses,
        "scope_attrs": module.scope_attrs,
        "declarations": module.decls.iter().map(decl_value).collect::<Vec<_>>(),
        "count": module.decls.len(),
    });
    Module { text, data }
}

/// The type as written, decorators included (`@arraybuffer Array<u8>`).
fn type_text(ty: &TypeExpr) -> String {
    if ty.attrs.is_empty() {
        ty.text.clone()
    } else {
        format!("{} {}", ty.attrs.join(" "), ty.text)
    }
}

fn decl_value(decl: &Decl) -> Value {
    match decl {
        Decl::Enum {
            name,
            underlying,
            items,
        } => json!({
            "kind": "enum",
            "name": name,
            "underlying": underlying,
            "items": items
                .iter()
                .map(|item| json!({"name": item.name, "value": item.value}))
                .collect::<Vec<_>>(),
        }),
        Decl::Struct { name, fields } => json!({
            "kind": "struct",
            "name": name,
            "fields": fields.iter().map(member_value).collect::<Vec<_>>(),
        }),
        Decl::Union { name, fields } => json!({
            "kind": "union",
            "name": name,
            "fields": fields.iter().map(member_value).collect::<Vec<_>>(),
        }),
        Decl::Interface {
            name,
            extends,
            members,
        } => json!({
            "kind": "interface",
            "name": name,
            "extends": extends,
            "members": members.iter().map(function_value).collect::<Vec<_>>(),
        }),
        Decl::Function(function) => {
            let mut value = function_value(function);
            value["kind"] = json!("function");
            value
        }
    }
}

fn member_value(member: &Member) -> Value {
    json!({
        "name": member.name,
        "type": member.ty.as_ref().map(type_text),
    })
}

fn function_value(function: &Function) -> Value {
    json!({
        "name": function.name,
        "attrs": function.attrs,
        "params": function
            .params
            .iter()
            .map(|param| json!({"name": param.name, "type": type_text(&param.ty)}))
            .collect::<Vec<_>>(),
        "return": function.return_type.as_ref().map(type_text),
    })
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
    /// `@`, `@!`, `->`, or one of the punctuation characters.
    Punct(String),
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
                if byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.') {
                    text.push(byte as char);
                    self.bump();
                } else {
                    break;
                }
            }
            return Ok(Token::Number(text));
        }
        if byte == b'"' {
            // Some fixtures inject source with Python-like triple quotes
            // (`@!sts_inject("""...""")`), so a `"""` run is one string token.
            if self.bytes.get(self.position + 1) == Some(&b'"')
                && self.bytes.get(self.position + 2) == Some(&b'"')
            {
                self.bump();
                self.bump();
                self.bump();
                let mut text = String::new();
                loop {
                    if self.peek() == Some(b'"')
                        && self.bytes.get(self.position + 1) == Some(&b'"')
                        && self.bytes.get(self.position + 2) == Some(&b'"')
                    {
                        self.bump();
                        self.bump();
                        self.bump();
                        break;
                    }
                    match self.bump() {
                        None => return Err(self.error("unterminated triple-quoted string")),
                        Some(other) => text.push(other as char),
                    }
                }
                return Ok(Token::String(text));
            }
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
        if byte == b'@' {
            self.bump();
            if self.peek() == Some(b'!') {
                self.bump();
                return Ok(Token::Punct("@!".to_string()));
            }
            return Ok(Token::Punct("@".to_string()));
        }
        self.bump();
        // Both `->` and the `=>` the callback fixtures use name the same arrow.
        if byte == b'-' && self.peek() == Some(b'>') {
            self.bump();
            return Ok(Token::Punct("->".to_string()));
        }
        if byte == b'=' && self.peek() == Some(b'>') {
            self.bump();
            return Ok(Token::Punct("->".to_string()));
        }
        Ok(Token::Punct((byte as char).to_string()))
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

    fn error(&self, message: impl Into<String>) -> ParseError {
        let (line, column) = self
            .tokens
            .get(self.index)
            .or_else(|| self.tokens.last())
            .map(|span| (span.line, span.column))
            .unwrap_or((1, 1));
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

    fn eat_punct(&mut self, punct: &str) -> bool {
        if self.peek() == Some(&Token::Punct(punct.to_string())) {
            self.index += 1;
            return true;
        }
        false
    }

    fn expect_punct(&mut self, punct: &str) -> Result<(), ParseError> {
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

    fn eat_keyword(&mut self, keyword: &str) -> bool {
        if self.peek() == Some(&Token::Ident(keyword.to_string())) {
            self.index += 1;
            return true;
        }
        false
    }

    fn parse_module(mut self) -> Result<ParsedModule, ParseError> {
        let mut module = ParsedModule::default();
        loop {
            if self.peek().is_none() || self.peek() == Some(&Token::End) {
                return Ok(module);
            }
            if self.eat_punct(";") {
                continue;
            }
            if self.eat_keyword("use") {
                let path = self.parse_path()?;
                let mut text = format!("use {path}");
                if self.eat_keyword("as") {
                    text.push_str(&format!(" as {}", self.expect_ident()?));
                }
                module.uses.push(text);
                self.expect_punct(";")?;
                continue;
            }
            if self.eat_keyword("from") {
                let path = self.parse_path()?;
                if !self.eat_keyword("use") {
                    return Err(self.error("expected `use` after `from <package>`"));
                }
                let mut names = Vec::new();
                loop {
                    let mut name = self.expect_ident()?;
                    if self.eat_keyword("as") {
                        name.push_str(&format!(" as {}", self.expect_ident()?));
                    }
                    names.push(name);
                    if self.eat_punct(",") {
                        continue;
                    }
                    break;
                }
                self.expect_punct(";")?;
                module
                    .uses
                    .push(format!("from {path} use {}", names.join(", ")));
                continue;
            }
            // `@!name(...)` is a module-scope attribute and stands alone; `@name` decorates the
            // declaration that follows.
            if let Some(Token::Punct(mark)) = self.peek().cloned() {
                if mark == "@!" {
                    if let Some(attr) = self.parse_attr()? {
                        module.scope_attrs.push(attr);
                    }
                    continue;
                }
            }
            let attrs = self.parse_attrs()?;
            if self.eat_keyword("enum") {
                module.decls.push(self.parse_enum(attrs)?);
            } else if self.eat_keyword("struct") {
                module.decls.push(self.parse_struct(attrs)?);
            } else if self.eat_keyword("union") {
                module.decls.push(self.parse_union(attrs)?);
            } else if self.eat_keyword("interface") {
                module.decls.push(self.parse_interface(attrs)?);
            } else if self.eat_keyword("function") {
                module
                    .decls
                    .push(Decl::Function(self.parse_function(attrs)?));
            } else {
                let token = self.peek().cloned();
                return Err(self.error(format!("unsupported taihe item: {token:?}")));
            }
        }
    }

    fn parse_path(&mut self) -> Result<String, ParseError> {
        let mut parts = vec![self.expect_ident()?];
        while self.eat_punct(".") {
            parts.push(self.expect_ident()?);
        }
        Ok(parts.join("."))
    }

    fn parse_attrs(&mut self) -> Result<Vec<String>, ParseError> {
        let mut attrs = Vec::new();
        while let Some(attr) = self.parse_attr()? {
            attrs.push(attr);
        }
        Ok(attrs)
    }

    /// Parse at most one decorator, so a module-scope `@!` attribute can stand alone.
    fn parse_attr(&mut self) -> Result<Option<String>, ParseError> {
        let Some(Token::Punct(mark)) = self.peek().cloned() else {
            return Ok(None);
        };
        if mark != "@" && mark != "@!" {
            return Ok(None);
        }
        {
            self.index += 1;
            let name = self.expect_ident()?;
            let mut text = format!("{mark}{name}");
            if self.eat_punct("(") {
                let mut depth = 1;
                let mut args = Vec::new();
                while depth > 0 {
                    match self.advance() {
                        None => return Err(self.error("unterminated attribute argument list")),
                        Some(Token::Punct(punct)) if punct == "(" => {
                            depth += 1;
                            args.push(punct);
                        }
                        Some(Token::Punct(punct)) if punct == ")" => {
                            depth -= 1;
                            if depth > 0 {
                                args.push(punct);
                            }
                        }
                        Some(Token::Ident(word)) => args.push(word),
                        Some(Token::Number(number)) => args.push(number),
                        Some(Token::String(text)) => args.push(format!("\"{text}\"")),
                        Some(Token::Punct(punct)) => args.push(punct),
                        Some(Token::End) => {
                            return Err(self.error("unterminated attribute argument list"))
                        }
                    }
                }
                text.push_str(&format!("({})", args.join("")));
            }
            Ok(Some(text))
        }
    }

    fn parse_enum(&mut self, _attrs: Vec<String>) -> Result<Decl, ParseError> {
        let name = self.expect_ident()?;
        self.expect_punct(":")?;
        let underlying = self.parse_type_simple()?.text;
        self.expect_punct("{")?;
        let mut items = Vec::new();
        loop {
            if self.eat_punct("}") {
                break;
            }
            let _item_attrs = self.parse_attrs()?;
            let item = self.expect_ident()?;
            let value = if self.eat_punct("=") {
                Some(self.capture_expression()?)
            } else {
                None
            };
            items.push(EnumItem { name: item, value });
            if !self.eat_punct(",") {
                self.expect_punct("}")?;
                break;
            }
        }
        Ok(Decl::Enum {
            name,
            underlying,
            items,
        })
    }

    fn parse_struct(&mut self, _attrs: Vec<String>) -> Result<Decl, ParseError> {
        let name = self.expect_ident()?;
        self.expect_punct("{")?;
        let mut fields = Vec::new();
        loop {
            if self.eat_punct("}") {
                break;
            }
            let _field_attrs = self.parse_attrs()?;
            let field = self.expect_ident()?;
            self.expect_punct(":")?;
            let ty = self.parse_type()?;
            self.expect_punct(";")?;
            fields.push(Member {
                name: field,
                ty: Some(ty),
            });
        }
        Ok(Decl::Struct { name, fields })
    }

    fn parse_union(&mut self, _attrs: Vec<String>) -> Result<Decl, ParseError> {
        let name = self.expect_ident()?;
        self.expect_punct("{")?;
        let mut fields = Vec::new();
        loop {
            if self.eat_punct("}") {
                break;
            }
            let _field_attrs = self.parse_attrs()?;
            let field = self.expect_ident()?;
            let ty = if self.eat_punct(":") {
                Some(self.parse_type()?)
            } else {
                None
            };
            self.expect_punct(";")?;
            fields.push(Member { name: field, ty });
        }
        Ok(Decl::Union { name, fields })
    }

    fn parse_interface(&mut self, _attrs: Vec<String>) -> Result<Decl, ParseError> {
        let name = self.expect_ident()?;
        let mut extends = Vec::new();
        if self.eat_punct(":") {
            loop {
                extends.push(self.parse_type_simple()?.text);
                if !self.eat_punct(",") {
                    break;
                }
            }
        }
        self.expect_punct("{")?;
        let mut members = Vec::new();
        loop {
            if self.eat_punct("}") {
                break;
            }
            let attrs = self.parse_attrs()?;
            members.push(self.parse_function(attrs)?);
        }
        Ok(Decl::Interface {
            name,
            extends,
            members,
        })
    }

    fn parse_function(&mut self, attrs: Vec<String>) -> Result<Function, ParseError> {
        let name = self.expect_ident()?;
        self.expect_punct("(")?;
        let mut params = Vec::new();
        loop {
            if self.eat_punct(")") {
                break;
            }
            let _param_attrs = self.parse_attrs()?;
            let param = self.expect_ident()?;
            self.expect_punct(":")?;
            let ty = self.parse_type()?;
            params.push(Param { name: param, ty });
            if !self.eat_punct(",") {
                self.expect_punct(")")?;
                break;
            }
        }
        let return_type = if self.eat_punct(":") {
            if self.eat_keyword("void") {
                None
            } else {
                Some(self.parse_type()?)
            }
        } else {
            None
        };
        self.expect_punct(";")?;
        Ok(Function {
            name,
            attrs,
            params,
            return_type,
        })
    }

    /// A type without decorators, used where the grammar has no attribute position.
    fn parse_type_simple(&mut self) -> Result<TypeExpr, ParseError> {
        let base = self.parse_path()?;
        if self.eat_punct("<") {
            let mut args = vec![type_text(&self.parse_type()?)];
            while self.eat_punct(",") {
                args.push(type_text(&self.parse_type()?));
            }
            self.expect_punct(">")?;
            return Ok(TypeExpr {
                text: format!("{base}<{}>", args.join(", ")),
                attrs: Vec::new(),
            });
        }
        Ok(TypeExpr {
            text: base,
            attrs: Vec::new(),
        })
    }

    fn parse_type(&mut self) -> Result<TypeExpr, ParseError> {
        let attrs = self.parse_attrs()?;
        if self.eat_punct("(") {
            // Callback type: `(param: T, ...) -> R` (the fixtures also spell the arrow `=>`).
            let mut params = Vec::new();
            loop {
                if self.eat_punct(")") {
                    break;
                }
                let _param_attrs = self.parse_attrs()?;
                let param = self.expect_ident()?;
                self.expect_punct(":")?;
                let ty = self.parse_type()?;
                params.push(format!("{param}: {}", type_text(&ty)));
                if !self.eat_punct(",") {
                    self.expect_punct(")")?;
                    break;
                }
            }
            self.expect_punct("->")?;
            let return_type = if self.eat_keyword("void") {
                String::from("void")
            } else {
                type_text(&self.parse_type()?)
            };
            return Ok(TypeExpr {
                text: format!("({}) -> {return_type}", params.join(", ")),
                attrs,
            });
        }
        let base = self.parse_path()?;
        let mut text = base;
        if self.eat_punct("<") {
            let mut args = vec![type_text(&self.parse_type()?)];
            while self.eat_punct(",") {
                args.push(type_text(&self.parse_type()?));
            }
            self.expect_punct(">")?;
            text = format!("{text}<{}>", args.join(", "));
        }
        Ok(TypeExpr { text, attrs })
    }

    /// Capture an enum value expression as text, up to a top-level `,` or `}`.
    fn capture_expression(&mut self) -> Result<String, ParseError> {
        let mut depth = 0_i32;
        let mut parts = Vec::new();
        while let Some(token) = self.peek().cloned() {
            match &token {
                Token::Punct(punct) if depth == 0 && (punct == "," || punct == "}") => break,
                Token::Punct(punct) if punct == "(" || punct == "[" => depth += 1,
                Token::Punct(punct) if punct == ")" || punct == "]" => depth -= 1,
                _ => {}
            }
            self.index += 1;
            parts.push(match token {
                Token::Ident(word) => word,
                Token::Number(number) => number,
                Token::String(text) => format!("\"{text}\""),
                Token::Punct(punct) => punct,
                Token::End => break,
            });
        }
        if parts.is_empty() {
            return Err(self.error("expected an enum value expression"));
        }
        Ok(join_expression(&parts))
    }
}

/// Join expression tokens: no spaces around operators, one space between two words.
fn join_expression(parts: &[String]) -> String {
    let is_word = |text: &str| {
        text.chars()
            .next()
            .map(|character| {
                character.is_ascii_alphanumeric() || character == '_' || character == '"'
            })
            .unwrap_or(false)
    };
    let mut out = String::new();
    for part in parts {
        let previous_word = out.chars().last().map(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '"'
        });
        if is_word(part) && previous_word.unwrap_or(false) {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

/// Parse one taihe source.
fn parse(source: &str) -> Result<ParsedModule, ParseError> {
    Parser::new(tokenize(source)?).parse_module()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
use ohos.hilog;
use ohos.bundle.bundleManager as bundleManager;

from ohos.common use Error as CommonError;

@!namespace("mate", "foo")

@const
enum Flags: f64 {
    FLAG_A = 1.0,
    FLAG_B = 1.0 + 1.0,
    @deprecated FLAG_C,
}

struct Point {
    x: i32;
    y: i32;
}

union Value {
    s: String;
    n: i32;
}

interface ExampleInterface: BaseInterface {
    GetName(): Optional<String>;
    @get Geti32(): Optional<i32>;
    FuncArray(param1: Optional<Array<i32>>): void;
    FuncBuffer(param1: Optional<@arraybuffer Array<u8>>): void;
    FuncMap(param1: Optional<@record Map<String, i32>>): void;
}

function GetInterface(): ExampleInterface;
function TestCb(f: (a: i32) => void): void;
"#;

    #[test]
    fn the_sample_parses_to_its_declarations() {
        let module = parse(SAMPLE).expect("parse taihe sample");
        assert_eq!(module.uses.len(), 3, "{:?}", module.uses);
        assert_eq!(module.scope_attrs, ["@!namespace(\"mate\",\"foo\")"]);
        assert_eq!(module.decls.len(), 6);
    }

    #[test]
    fn an_enum_keeps_its_underlying_type_and_textual_values() {
        let module = parse(SAMPLE).expect("parse");
        let Decl::Enum {
            name,
            underlying,
            items,
        } = &module.decls[0]
        else {
            panic!("expected an enum");
        };
        assert_eq!(name, "Flags");
        assert_eq!(underlying, "f64");
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].value.as_deref(), Some("1.0"));
        assert_eq!(items[1].value.as_deref(), Some("1.0+1.0"));
        assert_eq!(items[2].value, None);
    }

    #[test]
    fn a_struct_and_a_union_keep_their_fields() {
        let module = parse(SAMPLE).expect("parse");
        let Decl::Struct { name, fields } = &module.decls[1] else {
            panic!("expected a struct");
        };
        assert_eq!(name, "Point");
        assert_eq!(fields.len(), 2);
        assert_eq!(
            fields[0].ty.as_ref().map(|ty| ty.text.as_str()),
            Some("i32")
        );
        let Decl::Union { name, fields } = &module.decls[2] else {
            panic!("expected a union");
        };
        assert_eq!(name, "Value");
        assert_eq!(
            fields[0].ty.as_ref().map(|ty| ty.text.as_str()),
            Some("String")
        );
    }

    #[test]
    fn an_interface_keeps_generics_attributes_and_returns() {
        let module = parse(SAMPLE).expect("parse");
        let Decl::Interface {
            name,
            extends,
            members,
        } = &module.decls[3]
        else {
            panic!("expected an interface");
        };
        assert_eq!(name, "ExampleInterface");
        assert_eq!(extends, &["BaseInterface".to_string()]);
        assert_eq!(members.len(), 5);
        assert_eq!(
            members[0].return_type.as_ref().map(|ty| ty.text.as_str()),
            Some("Optional<String>")
        );
        assert_eq!(members[1].attrs, &["@get".to_string()]);
        assert_eq!(members[2].params[0].ty.text, "Optional<Array<i32>>");
        assert_eq!(
            members[3].params[0].ty.text,
            "Optional<@arraybuffer Array<u8>>"
        );
        assert_eq!(
            members[4].params[0].ty.text,
            "Optional<@record Map<String, i32>>"
        );
        assert_eq!(members[2].return_type, None, "`void` prints as no return");
    }

    #[test]
    fn a_callback_type_accepts_both_arrows() {
        let module = parse(SAMPLE).expect("parse");
        let Decl::Function(function) = &module.decls[5] else {
            panic!("expected a global function");
        };
        assert_eq!(function.name, "TestCb");
        assert_eq!(
            function.params[0].ty.text, "(a: i32) -> void",
            "`=>` is normalised to the grammar's `->`"
        );
        let tail = parse("function F(f: (a: i32) -> void): void;").expect("arrow form");
        let Decl::Function(function) = &tail.decls[0] else {
            panic!("expected a function");
        };
        assert_eq!(function.params[0].ty.text, "(a: i32) -> void");
    }

    #[test]
    fn a_triple_quoted_injection_is_one_string_token() {
        let source = "@!sts_inject(\"\"\"\nexport const A = 1;\n\"\"\")\nfunction F(): void;\n";
        let module = parse(source).expect("triple-quoted injection");
        assert_eq!(module.scope_attrs.len(), 1);
        assert!(module.scope_attrs[0].contains("export const A = 1"));
        assert_eq!(module.decls.len(), 1);
    }

    #[test]
    fn an_unsupported_item_is_an_error() {
        let error = parse("let x: i32;").expect_err("unsupported item");
        assert!(
            error.message.contains("unsupported taihe item"),
            "{error:?}"
        );
    }

    #[test]
    fn the_text_form_lists_every_declaration() {
        let module = parse(SAMPLE).expect("parse");
        let input = Input {
            path: std::path::PathBuf::from("example.taihe"),
            bytes: SAMPLE.len() as u64,
            sha256: sha256_hex(SAMPLE.as_bytes()),
            format: "taihe".to_string(),
        };
        let rendered = render(&input, &module);
        assert!(rendered.text.contains("enum Flags: f64 (3 items)"));
        assert!(rendered.text.contains("struct Point (2 fields)"));
        assert!(rendered
            .text
            .contains("interface ExampleInterface: BaseInterface (5 members)"));
        assert!(rendered
            .text
            .contains("function TestCb(f: (a: i32) -> void);"));
        assert!(rendered.text.contains("scope: @!namespace"));
        assert_eq!(rendered.data["count"], 6);
        assert_eq!(rendered.data["declarations"][3]["kind"], "interface");
    }
}
