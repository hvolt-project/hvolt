//! Method-name **mangling** and the `scopeNames` slot table.
//!
//! `es2abc` never files a source name on a record method item. Every method is named
//! `<record>#<parent scope chain><tag>#<self name>[^<dup>]`, where the parent chain is built
//! from one-character tags and, for any scope name that is *shorter* when written as an
//! index, `@<hex index>` into the record's `scopeNames` literal array.
//!
//! ```text
//! #   FUNC_NAME_SEPARATOR   ~  CLASS_SCOPE_TAG     * FUNCTION_TAG    > METHOD_TAG
//! =   CTOR_TAG              <  STATIC_METHOD_TAG   & NAMESPACE_TAG   % ENUM_TAG
//! ^   DUPLICATED_SEPERATOR  @  INDEX_NAME_SPICIFIER
//! ```
//!
//! The tags are `util::Helpers`' own constants (`es2panda/util/helpers.h`), and the name is
//! assembled in `FunctionScope::BindNameWithScopeInfo` / `Scope::SetFullScopeNames` /
//! `Scope::OptimizeSelfScopeName` (`es2panda/binder/scope.cpp`). Three consequences decide
//! the whole implementation:
//!
//! 1. **A slot is claimed lazily.** `OptimizeSelfScopeName` inserts a scope's name into the
//!    record's `scopeNames` map only when the full scope name is actually materialised, i.e.
//!    when a *child* scope binds, and only when `"@<hex size>"` is shorter than the name.
//!    A leaf function therefore never appears, which is why `EntryAbility`'s record lists
//!    `["EntryAbility", "onWindowStageCreate"]` and not `onDestroy`.
//! 2. **The table and the names are the same fact.** `emitter.cpp` writes the record's
//!    `scopeNames` field straight out of `Binder()->GetScopeNames()`, so the array this
//!    module returns *is* the field's contents and its indices *are* the `@n` in every name.
//! 3. **Ancestors materialise first.** `BindNameWithScopeInfo` asks the parent for its full
//!    name before writing its own, so materialising a scope inserts its whole ancestor chain
//!    root-down. [`Scopes::materialise`] reproduces that by walking the tree in binding order
//!    and ensuring each node's parent.
//!
//! See `work/migrate-align/ABC-MANGLE.md` for the readings this model is measured against.

use super::body::formal_params_length;
use super::lower::{lifecycle_name, method_name, record_descriptor};
use crate::aim::node as aim;

/// `FUNC_NAME_SEPARATOR`.
const SEP: char = '#';
/// `CLASS_SCOPE_TAG`.
pub(crate) const TAG_CLASS: &str = "~";
/// `FUNCTION_TAG`.
const TAG_FUNCTION: &str = "*";
/// `METHOD_TAG`.
const TAG_METHOD: &str = ">";
/// `CTOR_TAG`.
const TAG_CTOR: &str = "=";
/// `STATIC_METHOD_TAG`.
const TAG_STATIC_METHOD: &str = "<";
/// `NAMESPACE_TAG`.
const TAG_NAMESPACE: &str = "&";
/// `ENUM_TAG`.
const TAG_ENUM: &str = "%";
/// `DUPLICATED_SEPERATOR`.
const DUP: char = '^';
/// `INDEX_NAME_SPICIFIER`.
const INDEX: char = '@';

/// Whether the binder binds a module-level (or namespace-member) function declaration as a
/// function scope. `Binder::ResolveReference`'s SCRIPT_FUNCTION arm breaks before
/// `BuildScriptFunction` for a TS overload or declare function (`binder/binder.cpp:837-839`);
/// the parser flags a function declaration without a body OVERLOAD
/// (`parser/parserImpl.cpp:4253-4261`), and `declare` sets Declare. Only a bound scope is named,
/// counted for the duplicate index, and compiled (`compiler/core/compileQueue.cpp:478` walks
/// `Binder()->Functions()`), so an overload signature or ambient declaration is never a record
/// method item.
pub(crate) fn function_is_bound(function: &aim::FunctionDeclaration) -> bool {
    function.body.is_some() && !function.is_declare
}

/// Whether the binder binds a class member method. An abstract member (`IsAbstract`) and an
/// overload signature (a method with no body, flagged OVERLOAD by
/// `parser/parserImpl.cpp:4257-4260`) are skipped by the same binder arm
/// (`binder/binder.cpp:837-839`); `CreateClassPublicBuffer` also skips both
/// (`ir/base/classDefinition.cpp:159-167`, `compiled.Set(i); continue`), so neither is a record
/// method item nor a class-buffer entry.
pub(crate) fn method_is_bound(method: &aim::MethodDefinition) -> bool {
    !method.is_abstract && method.body.is_some()
}

/// One scope in the file: a class, a namespace, an enum, or any function scope.
#[derive(Clone)]
pub(crate) struct Node {
    tag: &'static str,
    self_name: String,
    parent: Option<usize>,
    /// `scopeDuplicateIndex_`: 0 for the first scope of a name under one parent.
    dup: u32,
    /// The `scopeNames` slot, once one has been claimed.
    slot: Option<usize>,
    /// True when this scope is a record method, in `flattened_sources` order.
    emitted: bool,
    /// `ScriptFunction::FormalParamsLength()` (`ir/base/scriptFunction.cpp:28-40`) of the
    /// function this scope is: the class public buffer's `method_affiliate` value
    /// (`ir/base/classDefinition.cpp:194`) and the immediate `defineclasswithbuffer` carries
    /// for a class's constructor (`ClassScope::params`).
    formal: u32,
    /// The class definition's own source name: the key the record's class tables use. Empty
    /// for an anonymous class expression, whose *scope* name comes from the construct that
    /// binds it (`ClassScope::GetSelfScopeName`, `binder/scope.cpp:258-278`) while the
    /// definition itself has no identifier.
    key: String,
    /// A computed member or a getter/setter: `ClassDefinition::CreateClassPublicBuffer`
    /// **breaks** at the first one, so it and everything after it is left out.
    stops_buffer: bool,
    /// A class scope's members, in source order: the class buffer's input.
    members: Vec<usize>,
}

/// The per-file scope tree, the `scopeNames` table and the mangled method names.
pub(crate) struct Scopes {
    nodes: Vec<Node>,
    table: Vec<String>,
    /// The mangled name of each emitted method, in the order its scope was registered.
    names: Vec<String>,
    /// `&<module>/src/main/ets/<path>&<version>`: the record descriptor without `L` and `;`.
    ///
    /// The version segment is the record name's own (`lower::record_parts`): empty for the entry
    /// module, the module's/package's version otherwise -- exactly what the record descriptor
    /// carries. Only the class buffer's own name uses it; a method item's name is relative to the
    /// record.
    prefix: String,
}

impl Scopes {
    /// The `scopeNames` literal array's contents, in slot order.
    pub(crate) fn table(&self) -> &[String] {
        &self.table
    }

    /// The mangled name of every method `flattened_sources` emits, in its order.
    pub(crate) fn names(&self) -> &[String] {
        &self.names
    }

    /// Every class (or component) scope in the file, with its `scopeNames` slot.
    ///
    /// The class buffer's `defineclasswithbuffer` name is `<record>#<class full name>=#<name>`
    /// and the class's own slot is what the record's `scopeNames` holds for it, so the class
    /// buffer needs the node, not just the name.
    pub(crate) fn classes(&self) -> Vec<ClassScope> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.tag == TAG_CLASS && node.parent.is_some())
            .map(|(index, node)| ClassScope {
                index,
                key: node.key.clone(),
                name: node.self_name.clone(),
                full_name: self.full_name(index),
                // The constructor is the class's first child (`binder/binder.cpp:649-651`);
                // its `FormalParamsLength()` is the immediate `defineclasswithbuffer` carries
                // (`PandaGen::DefineClassWithBuffer`, `compiler/core/pandagen.cpp:1865-1875`).
                params: node
                    .members
                    .iter()
                    .find_map(|member| {
                        let member = &self.nodes[*member];
                        (member.tag == TAG_CTOR).then_some(member.formal)
                    })
                    .unwrap_or(0),
            })
            .collect()
    }

    /// The mangled name a scope contributes as a record method item.
    ///
    /// The record is what carries the prefix, so the item's own name starts at the first
    /// separator: a real product stores `#~@0>#initialRender`, not
    /// `&entry/src/main/ets/pages/Index&#~@0>#initialRender`. `ark_disasm` prints the two
    /// joined with a `.`, which is where the longer form comes from.
    fn method_name(&self, index: usize) -> String {
        let node = &self.nodes[index];
        let mut out = String::with_capacity(32);
        out.push(SEP);
        if let Some(parent) = node.parent {
            self.chain(parent, &mut out);
        }
        out.push_str(node.tag);
        out.push(SEP);
        out.push_str(&node.self_name);
        if node.dup > 0 {
            out.push(DUP);
            out.push_str(&format!("{:x}", node.dup));
        }
        out
    }

    /// The full scope name of a class scope, the `=#<name>` qualifier's left-hand side.
    fn full_name(&self, index: usize) -> String {
        let mut out = String::new();
        self.chain(index, &mut out);
        out
    }

    /// `SetFullScopeNames`, one segment at a time: ancestors first, then this scope.
    ///
    /// The self name is written as `@<hex slot>` when the slot is shorter, which is the only
    /// place an index ever appears. The duplicate suffix is appended here, not in
    /// [`Scopes::method_name`]'s `#self name` slot, because the producer appends it to the
    /// *scope* name and the self slot keeps the bare name.
    fn chain(&self, index: usize, out: &mut String) {
        let node = &self.nodes[index];
        if let Some(parent) = node.parent {
            self.chain(parent, out);
        }
        out.push_str(node.tag);
        match node.slot {
            Some(slot) => {
                out.push(INDEX);
                out.push_str(&format!("{slot:x}"));
            }
            None => out.push_str(&node.self_name),
        }
        if node.dup > 0 {
            out.push(DUP);
            out.push_str(&format!("{:x}", node.dup));
        }
    }
}

/// A class (or component) scope, as the class buffer needs it.
pub(crate) struct ClassScope {
    /// The node index, the key for the per-class member list.
    pub(crate) index: usize,
    /// The class definition's source name: the key the record's class tables use. Empty for an
    /// anonymous class expression.
    pub(crate) key: String,
    /// `ClassScope::GetSelfScopeName` (`binder/scope.cpp:258-278`): the identifier's name, or
    /// for an anonymous class expression the name `GetName` gives the construct that binds it.
    pub(crate) name: String,
    /// `~@0` / `~@0>@1`: the chain the `defineclasswithbuffer` name uses.
    pub(crate) full_name: String,
    /// The constructor's `FormalParamsLength()`: the `defineclasswithbuffer` immediate.
    pub(crate) params: u32,
}

impl ClassScope {
    /// The constructor's filed method name, which is what `defineclasswithbuffer`'s method
    /// operand names (`PandaGen::DefineClassWithBuffer`,
    /// `compiler/core/pandagen.cpp:1865-1875`: `Ctor()->Function()->Scope()->InternalName()`).
    ///
    /// It is the class scope's own [`Scopes::method_name`] shape with the constructor tag:
    /// `#` + the class chain + `=#` + the class name, so `class V2Order` files
    /// `#~@0=#V2Order` (`mangle::tests` pins the same shape for `Holder` and `BaseThing`).
    pub(crate) fn ctor_method(&self) -> String {
        let mut out = String::with_capacity(32);
        out.push(SEP);
        out.push_str(&self.full_name);
        out.push_str(TAG_CTOR);
        out.push(SEP);
        out.push_str(&self.name);
        out
    }
}

/// Build the scope tree for one source file and mangle every method it files on the record.
///
/// `record` is `<module>/src/main/ets/<path>`, the same string [`super::record::lower_record`]
/// receives.
pub(crate) fn scopes(file: &aim::AimFile, record: &str) -> Scopes {
    let descriptor = record_descriptor(record);
    let prefix = String::from(&descriptor[1..descriptor.len() - 1]);
    let mut builder = Builder {
        scopes: Scopes {
            nodes: Vec::new(),
            table: Vec::new(),
            names: Vec::new(),
            prefix,
        },
        file,
    };
    // Node 0 is the module scope: it has no name, so it never takes a slot and its full scope
    // name is the empty string -- which is exactly what a module-level function's name shows
    // (`#*#name`).
    builder.scopes.nodes.push(Node {
        tag: "",
        self_name: String::new(),
        parent: None,
        dup: 0,
        slot: None,
        emitted: false,
        formal: 0,
        key: String::new(),
        stops_buffer: false,
        members: Vec::new(),
    });
    builder.walk_file();
    builder.scopes.materialise();
    builder.scopes.names = builder
        .scopes
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, node)| node.emitted)
        .map(|(index, _)| builder.scopes.method_name(index))
        .collect();
    builder.scopes
}

impl Scopes {
    /// Claim the slots every emitted name needs, in binding order.
    ///
    /// A scope's slot is claimed when its **first child** binds, so walking the nodes in the
    /// order they were registered and ensuring each one's parent reproduces the producer's
    /// `scopeNames` order: a class takes its slot when its first method binds, a method takes
    /// one when the first closure inside it binds.
    fn materialise(&mut self) {
        for index in 0..self.nodes.len() {
            if let Some(parent) = self.nodes[index].parent {
                self.claim(parent);
            }
        }
    }

    fn claim(&mut self, index: usize) {
        if self.nodes[index].slot.is_some() {
            return;
        }
        if let Some(parent) = self.nodes[index].parent {
            self.claim(parent);
        }
        let name = self.nodes[index].self_name.clone();
        if name.is_empty() {
            return;
        }
        // The map is keyed by the *name*: a second scope of the same name reuses the first
        // slot instead of taking a new one, which is why `initialRender` has one index no
        // matter how many components declare it.
        if let Some(slot) = self.table.iter().position(|existing| *existing == name) {
            self.nodes[index].slot = Some(slot);
            return;
        }
        let index_form = format!("{INDEX}{:x}", self.table.len());
        if name.chars().count() > index_form.chars().count() {
            self.table.push(name);
            self.nodes[index].slot = Some(self.table.len() - 1);
        }
    }
}

/// One value of a class buffer literal array.
///
/// `ClassDefinition::CreateClassPublicBuffer` (`es2panda/ir/base/classDefinition.cpp`) writes
/// three literals per method -- the property name, the method item, and the method's
/// `FormalParamsLength()` -- and then one integer: how many of those entries were **instance**
/// members. Static members are appended after the instance ones, so that integer is also where
/// the split is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BufferValue {
    /// `LiteralTag::STRING`: the property name as written in the class body.
    Str(String),
    /// `LiteralTag::METHOD` / `GETTER` / `SETTER`: the method item, by its mangled name.
    Method(String),
    /// `LiteralTag::METHODAFFILIATE`: the entry's `FormalParamsLength()`.
    Affiliate(u32),
    /// The trailing `NumberLiteral`: the number of instance members listed.
    InstanceCount(u32),
}

/// One class's `defineclasswithbuffer` literal array.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClassBuffer {
    /// The class definition's source name: the key the record's class tables use. Empty for an
    /// anonymous class expression.
    pub(crate) key: String,
    /// The class (or component) scope name, i.e. the `=#<name>` half of the buffer's own name.
    pub(crate) name: String,
    pub(crate) values: Vec<BufferValue>,
}

impl ClassBuffer {
    /// Every method this buffer names, for a caller that has to check they exist.
    pub(crate) fn methods(&self) -> Vec<&str> {
        self.values
            .iter()
            .filter_map(|value| match value {
                BufferValue::Method(name) => Some(name.as_str()),
                _ => None,
            })
            .collect()
    }
}

impl Scopes {
    /// Every class (and component) buffer, in the order the classes are declared.
    ///
    /// Measured against 583 real buffers in `fixtures/*/actual/modules.disasm`:
    ///
    /// * a constructor is **never** an entry (0/583), even when it is the class's only member;
    /// * a getter/setter or a computed member ends the list -- `ts-getter-setter`'s
    ///   `class Holder { get current(){} set current(v){} }` has exactly `{ 1 [ i32:0 ]}`, i.e.
    ///   the trailing count alone;
    /// * instance entries come first and statics follow, which is why `AccessorPair`'s buffer
    ///   ends with the static `getEntryName` and yet reports 6 instances out of 7 entries;
    /// * a repeated name reuses its slot and overwrites the method and affiliate (a get/set
    ///   pair is one entry) -- measured on the getter/setter pairs the corpus does contain.
    pub(crate) fn class_buffers(&self) -> Vec<ClassBuffer> {
        let mut out = Vec::new();
        for (index, node) in self.nodes.iter().enumerate() {
            if node.tag != TAG_CLASS {
                continue;
            }
            let mut instance: Vec<(String, String, u32)> = Vec::new();
            let mut statics: Vec<(String, String, u32)> = Vec::new();
            for member in &node.members {
                let node = &self.nodes[*member];
                if node.stops_buffer {
                    break;
                }
                if node.tag == TAG_CTOR {
                    continue;
                }
                let bucket = if node.tag == TAG_STATIC_METHOD {
                    &mut statics
                } else {
                    &mut instance
                };
                let entry = (
                    node.self_name.clone(),
                    self.method_name(*member),
                    node.formal,
                );
                match bucket.iter_mut().find(|existing| existing.0 == entry.0) {
                    Some(slot) => *slot = entry,
                    None => bucket.push(entry),
                }
            }
            let count = instance.len() as u32;
            let mut values = Vec::with_capacity(count as usize * 3 + statics.len() * 3 + 1);
            for (name, method, params) in instance.into_iter().chain(statics) {
                values.push(BufferValue::Str(name));
                values.push(BufferValue::Method(method));
                values.push(BufferValue::Affiliate(params));
            }
            values.push(BufferValue::InstanceCount(count));
            out.push(ClassBuffer {
                key: node.key.clone(),
                name: node_self_name(self, index),
                values,
            });
        }
        out
    }
}

/// The class scope's own name, for [`ClassBuffer::name`].
fn node_self_name(scopes: &Scopes, index: usize) -> String {
    scopes.nodes[index].self_name.clone()
}

/// The key `ParserImpl::GetKeyByFuncFlag` gives the static initializer
/// (`parser/parserImpl.cpp:3166-3168`): its method item is filed as if the class declared a
/// method of that name, `#~@0>#static_initializer`.
pub(crate) const STATIC_INITIALIZER_NAME: &str = "static_initializer";

/// One entry of `Compiler::CompileClassInitializer`'s walk over the class body
/// (`compiler/core/function.cpp:186-213`), in class-body order.
pub(crate) enum StaticItem<'a> {
    /// A static `ClassProperty`: `CompileField` installs `this.<key> = <value>`, and a
    /// property with no initializer installs `undefined` (`:158-165`).
    Field {
        key: &'a str,
        value: Option<&'a aim::Expression>,
    },
    /// A `ClassStaticBlock`: `CompileClassInitializer` compiles it where it stands in the
    /// class body (`compiler/core/function.cpp:196-212`), and `ClassStaticBlock::Compile`
    /// (`ir/base/classStaticBlock.cpp:46-51`) opens a `VariableEnvScope` over its statements.
    Block { statements: &'a [aim::Statement] },
}

/// A static initializer body, plus the class it belongs to: the key the class declaration
/// looks its `definemethod` operand up by.
pub(crate) struct StaticInitializer<'a> {
    pub(crate) class: &'a str,
    pub(crate) items: Vec<StaticItem<'a>>,
}

/// The static initializer a class needs, or `None` when `BuildClassEnvironment` would not set
/// `needStaticInitializer_` (`ir/base/classDefinition.cpp:470-493`) or when this batch cannot
/// model its body.
///
/// `ClassDefinition::StaticInitialize` (`:326-337`) runs the method item this describes, and
/// `ClassDefinition::Compile` calls it at `:420-423`, so the two facts travel together: a class
/// this function accepts gets the method item, and one it rejects keeps the degraded body.
pub(crate) fn static_initializer(class: &aim::ClassDeclaration) -> Option<StaticInitializer<'_>> {
    let mut items = Vec::new();
    for member in &class.members {
        match member {
            // A `ClassStaticBlock` also turns `needStaticInitializer_` on (`:478-483`); the
            // block is one more item of the same initializer body, compiled where it stands in
            // the class body between the static fields around it (`:196-212`).
            aim::ClassElement::StaticBlock(block) => {
                items.push(StaticItem::Block {
                    statements: &block.body,
                });
            }
            aim::ClassElement::Property(property) if property.is_static => {
                // A `#`-private key installs through `DefineClassPrivateField` (`:161-165`).
                if property.key.starts_with('#') {
                    return None;
                }
                // A computed key reads a lex slot the class scope owns (`:150-157`).
                if property.computed {
                    return None;
                }
                // `ToNamedPropertyKey` (`compiler/core/pandagen.cpp:2197-2232`) answers a
                // string for an identifier or a string literal and a number for an index, which
                // `DefineFieldByIndex` installs (`:659-662`).
                if property.key.is_empty() || property.key.parse::<f64>().is_ok() {
                    return None;
                }
                // An initializer that declares a function is a record method of its own; the
                // scope walk only enters bodies, not initialisers.
                if property
                    .init
                    .as_ref()
                    .is_some_and(|init| !nested_functions_in_expression(init).is_empty())
                {
                    return None;
                }
                items.push(StaticItem::Field {
                    key: property.key.as_str(),
                    value: property.init.as_ref(),
                });
            }
            _ => {}
        }
    }
    if items.is_empty() {
        return None;
    }
    Some(StaticInitializer {
        class: class.name.as_str(),
        items,
    })
}

struct Builder<'a> {
    scopes: Scopes,
    file: &'a aim::AimFile,
}

impl<'a> Builder<'a> {
    fn push(
        &mut self,
        tag: &'static str,
        self_name: String,
        parent: usize,
        emitted: bool,
    ) -> usize {
        self.push_member(tag, self_name, parent, emitted, 0, false)
    }

    // One argument per `Node` field the caller decides: the tag, the name and its parent,
    // whether the record files it, and the two facts the class buffer reads
    // (`FormalParamsLength()`, whether it ends the buffer).
    fn push_member(
        &mut self,
        tag: &'static str,
        self_name: String,
        parent: usize,
        emitted: bool,
        formal: u32,
        stops_buffer: bool,
    ) -> usize {
        // `SetSelfScopeName` keys the duplicate index on `<scope tag><self name>`
        // (`binder/scope.h:418-422`: `parent->GetDuplicateScopeIndex(tag + name)`), and
        // `GetDuplicateScopeIndex` increments per key (`:802-811`). Tag and name together are
        // the key: a constructor (`=#Class`) and a method named after the class (`>#Class`) are
        // two different keys and neither is a duplicate.
        let dup = self
            .scopes
            .nodes
            .iter()
            .filter(|node| {
                node.parent == Some(parent) && node.tag == tag && node.self_name == self_name
            })
            .count() as u32;
        let index = self.scopes.nodes.len();
        self.scopes.nodes.push(Node {
            tag,
            self_name,
            parent: Some(parent),
            dup,
            slot: None,
            emitted,
            formal,
            key: String::new(),
            stops_buffer,
            members: Vec::new(),
        });
        if tag != TAG_CLASS {
            self.scopes.nodes[parent].members.push(index);
        }
        index
    }

    /// A scope that is a record method but **not** a class-buffer member.
    ///
    /// `ClassDefinition::StaticInitializer` is a `MethodDefinition` the parser creates before
    /// the class body is parsed (`parser/parserImpl.cpp:3378-3381`), so it is filed on the
    /// record like a member method, while `CreateClassPublicBuffer` only walks
    /// `classDef->Body()` (`ir/base/classDefinition.cpp:140-146`) and therefore never sees it.
    fn push_hidden(
        &mut self,
        tag: &'static str,
        self_name: String,
        parent: usize,
        emitted: bool,
    ) -> usize {
        // `SetSelfScopeName` keys the duplicate index on `<scope tag><self name>`
        // (`binder/scope.h:418-422`: `parent->GetDuplicateScopeIndex(tag + name)`), and
        // `GetDuplicateScopeIndex` increments per key (`:802-811`). Tag and name together are
        // the key: a constructor (`=#Class`) and a method named after the class (`>#Class`) are
        // two different keys and neither is a duplicate.
        let dup = self
            .scopes
            .nodes
            .iter()
            .filter(|node| {
                node.parent == Some(parent) && node.tag == tag && node.self_name == self_name
            })
            .count() as u32;
        let index = self.scopes.nodes.len();
        self.scopes.nodes.push(Node {
            tag,
            self_name,
            parent: Some(parent),
            dup,
            slot: None,
            emitted,
            formal: 0,
            key: String::new(),
            stops_buffer: false,
            members: Vec::new(),
        });
        index
    }

    fn walk_file(&mut self) {
        for statement in &self.file.statements {
            self.walk_module_statement(statement, 0, true);
        }
        for component in &self.file.components {
            self.walk_component(component);
        }
    }

    fn walk_module_statement(
        &mut self,
        statement: &'a aim::Statement,
        parent: usize,
        emitting: bool,
    ) {
        match statement {
            aim::Statement::Declaration(declaration) => {
                self.walk_declaration(declaration, parent, emitting)
            }
            aim::Statement::ModuleDeclaration(module) => match module {
                aim::ModuleDeclaration::ExportNamed(export) => {
                    if let Some(declaration) = &export.declaration {
                        self.walk_declaration(declaration, parent, emitting);
                    }
                }
                aim::ModuleDeclaration::ExportDefault(export) => match &export.declaration {
                    aim::ExportDefaultDeclarationKind::Class(class) => {
                        self.walk_class(class, None, parent, emitting);
                    }
                    aim::ExportDefaultDeclarationKind::Function(function) => {
                        if function_is_bound(function) {
                            let index =
                                self.push(TAG_FUNCTION, function.name.clone(), parent, emitting);
                            if let Some(body) = &function.body {
                                self.walk_body(index, body, emitting);
                            }
                        }
                    }
                    aim::ExportDefaultDeclarationKind::Expression(expression) => {
                        self.walk_expression_body(0, expression, emitting);
                    }
                },
                _ => {}
            },
            // A module-level statement that is not a declaration still writes functions: the
            // arrow callbacks in `registerNamedRoute(…)` are the `#*#` / `#*#^1` methods every
            // page record carries.
            _ => {
                for nested in nested_functions_in_statement(statement) {
                    self.walk_nested(parent, nested, emitting);
                }
            }
        }
    }

    /// `emitting` is whether `flattened_sources` files this declaration's methods on the
    /// record: a module-level function, a class member and a component member are filed; the
    /// inside of a `namespace` is not, because this batch's flattening keeps namespace members
    /// out of the method table. The scopes are registered either way -- a scope that is not
    /// filed still claims its parent's `scopeNames` slot, which is what keeps the `@n` of
    /// everything after it right.
    fn walk_declaration(
        &mut self,
        declaration: &'a aim::Declaration,
        parent: usize,
        emitting: bool,
    ) {
        match declaration {
            aim::Declaration::Function(function) => {
                // An overload signature / ambient declaration is never bound
                // (`binder/binder.cpp:837-839`): no scope, no duplicate-index increment, no
                // method item. Skipping the node entirely is that break.
                if function_is_bound(function) {
                    let index = self.push(TAG_FUNCTION, function.name.clone(), parent, emitting);
                    if let Some(body) = &function.body {
                        self.walk_body(index, body, emitting);
                    }
                }
            }
            aim::Declaration::Class(class) => self.walk_class(class, None, parent, emitting),
            // A namespace is the transformer's IIFE (`VisitTsModuleDeclaration`,
            // `parser/transformer/transformer.cpp:2052-2066`): the namespace's own function
            // scope is a record method (`#&#Utils`) and every member declaration is a method
            // item under it (`#&@0*#size`), so the node and its body are filed exactly like a
            // function's.
            aim::Declaration::Namespace(namespace) => {
                let index = self.push(TAG_NAMESPACE, namespace.name.clone(), parent, emitting);
                for statement in &namespace.body {
                    self.walk_module_statement(statement, index, emitting);
                }
            }
            aim::Declaration::Enum(declaration) => {
                self.push(TAG_ENUM, declaration.name.clone(), parent, emitting);
            }
            aim::Declaration::Variable(declaration) => {
                for nested in nested_functions_in_declaration(declaration) {
                    self.walk_nested(parent, nested, emitting);
                }
            }
            aim::Declaration::Using(_) => {}
        }
    }

    fn walk_class(
        &mut self,
        class: &'a aim::ClassDeclaration,
        assigned: Option<&str>,
        parent: usize,
        emitting: bool,
    ) {
        // `ClassScope::GetSelfScopeName` (`binder/scope.cpp:258-278`): the identifier names the
        // class, and an anonymous class expression is named after the construct that binds it
        // (`GetName` of its grandparent, `util/helpers.cpp:494-558`). The definition's own
        // `name` is the key the record's class tables use, so an anonymous definition keeps the
        // empty key while its scope name comes from the binding.
        let scope_name = if class.name.is_empty() {
            assigned.unwrap_or_default().to_string()
        } else {
            class.name.clone()
        };
        let index = self.push(TAG_CLASS, scope_name.clone(), parent, false);
        self.scopes.nodes[index].key = class.name.clone();
        // `ProcessNodeInStaticInitializer` binds the static initializer **before** the
        // constructor and before the members (`binder/binder.cpp:644`, then `:649`, then
        // `:653`), so its method item, and any scope nested in it, is registered first.
        if static_initializer(class).is_some() {
            self.push_hidden(
                TAG_METHOD,
                String::from(STATIC_INITIALIZER_NAME),
                index,
                emitting,
            );
        }
        // `Binder::BuildClassDefinition` resolves `classDef->Ctor()` before it walks the body
        // (`binder/binder.cpp:649-651`), and a class that declares no constructor gets the
        // parser's implicit one (`ParserImpl::CreateImplicitMethod`,
        // `parser/parserImpl.cpp:3182-3250`), so the constructor scope is always the class's
        // first child. It also claims the class's `scopeNames` slot: `class BaseThing {}` has
        // no member at all, yet the reference files `#~@0=#BaseThing` with slot 0.
        let constructor = class.members.iter().find_map(|member| match member {
            aim::ClassElement::Method(method)
                if matches!(method.kind, aim::MethodKind::Constructor) =>
            {
                Some(method)
            }
            _ => None,
        });
        let ctor_index = match constructor {
            Some(method) => {
                // `flattened_sources` skips a computed method and a method with no key, so
                // those nodes must not claim a place in `names`.
                let filed = emitting && !method.computed && !method_name(method).is_empty();
                self.push_member(
                    TAG_CTOR,
                    scope_name.clone(),
                    index,
                    filed,
                    formal_params_length(&method.params) as u32,
                    false,
                )
            }
            None => self.push(TAG_CTOR, scope_name.clone(), index, true),
        };
        // The transformer implements a public instance property by moving its initializer
        // into the constructor body (`binder/binder.cpp:860-872`: the TS branch for a key that
        // is neither static nor `#`-private enters `Helpers::GetContainingConstructor`'s
        // scope and resolves the whole node there). The moved store reads `this.<key> =
        // <value>`, and `FunctionName` -> `GetName(ASSIGNMENT_EXPRESSION)`
        // (`util/helpers.cpp:471-491`, `:531-539`) names a function only after a bare
        // identifier on the left, so every function in that initializer keeps the empty self
        // name the reference shows (`#~@2=@2*#`). The transformer inserts the initializers at
        // the top of the constructor body, so they are bound before the constructor's own
        // statements.
        for member in &class.members {
            let aim::ClassElement::Property(property) = member else {
                continue;
            };
            if property.is_static || property.key.starts_with('#') {
                continue;
            }
            let Some(init) = &property.init else {
                continue;
            };
            for nested in nested_functions_in_expression(init) {
                self.walk_nested(ctor_index, nested, emitting);
            }
        }
        // The constructor's own statements are resolved after the moved initializers.
        if let Some(method) = constructor {
            let filed = emitting && !method.computed && !method_name(method).is_empty();
            if let Some(body) = &method.body {
                self.walk_body(ctor_index, body, filed);
            }
        }
        // The rest of the class body, in source order. The constructor is already registered.
        for member in &class.members {
            let aim::ClassElement::Method(method) = member else {
                continue;
            };
            if matches!(method.kind, aim::MethodKind::Constructor) {
                continue;
            }
            // An abstract member or an overload signature is neither bound nor buffered
            // (`binder/binder.cpp:837-839`, `ir/base/classDefinition.cpp:159-167`).
            if !method_is_bound(method) {
                continue;
            }
            let (tag, self_name) = if method.is_static {
                (TAG_STATIC_METHOD, method.key.clone())
            } else {
                (TAG_METHOD, method.key.clone())
            };
            // `flattened_sources` skips a computed method and a method with no key, so those
            // nodes must not claim a place in `names`.
            let filed = emitting && !method.computed && !method_name(method).is_empty();
            let stops = method.computed
                || matches!(method.kind, aim::MethodKind::Get | aim::MethodKind::Set);
            let member_index = self.push_member(
                tag,
                self_name,
                index,
                filed,
                formal_params_length(&method.params) as u32,
                stops,
            );
            if let Some(body) = &method.body {
                self.walk_body(member_index, body, filed);
            }
        }
    }

    /// A class with no declared constructor still has one, and that is what claims the class's
    /// `scopeNames` slot when nothing else does.
    ///
    /// Measured: `class BaseThing {}` has no member at all, yet the reference names it
    /// `#~@0=#BaseThing` with slot 0 -- only an implicit constructor can have claimed it.
    fn implicit_constructor(&mut self, index: usize, name: &str, has_constructor: bool) {
        if has_constructor {
            return;
        }
        self.push(TAG_CTOR, String::from(name), index, true);
    }

    fn walk_component(&mut self, component: &'a aim::Component) {
        let index = self.push(TAG_CLASS, component.name.clone(), 0, false);
        let mut has_constructor = false;
        for method in &component.methods {
            if method.computed {
                continue;
            }
            if matches!(method.kind, aim::MethodKind::Constructor) {
                has_constructor = true;
            }
            let (tag, self_name) = match method.kind {
                aim::MethodKind::Constructor => (TAG_CTOR, component.name.clone()),
                _ if method.is_static => (TAG_STATIC_METHOD, method.key.clone()),
                _ => (TAG_METHOD, method.key.clone()),
            };
            let filed = !method_name(method).is_empty();
            let stops = matches!(method.kind, aim::MethodKind::Get | aim::MethodKind::Set);
            let member_index = self.push_member(
                tag,
                self_name,
                index,
                filed,
                formal_params_length(&method.params) as u32,
                stops,
            );
            if let Some(body) = &method.body {
                self.walk_body(member_index, body, filed);
            }
        }
        for lifecycle in &component.lifecycle {
            // `LifecycleMember` carries no parameter list, so the affiliate is the protocol's
            // one and AIM's zero disagrees with it (see ABC-CODEGEN-1.md §9.1 gap 2).
            let member_index = self.push(
                TAG_METHOD,
                String::from(lifecycle_name(lifecycle.kind)),
                index,
                true,
            );
            if let Some(body) = &lifecycle.body {
                self.walk_body(member_index, body, true);
            }
        }
        // `build` becomes `initialRender`, the last method `flattened_sources` pushes.
        if component.build.is_some() {
            self.push(TAG_METHOD, String::from("initialRender"), index, true);
        }
        self.implicit_constructor(index, &component.name, has_constructor);
    }

    /// Register every function scope nested directly in `body` as a child, then recurse.
    ///
    /// The nested scopes are anonymous for the most part, so they never take a `scopeNames`
    /// slot themselves -- but their existence is what claims their parent's slot, which is the
    /// whole reason this walk exists.
    fn walk_body(&mut self, parent: usize, body: &'a aim::Block, emitting: bool) {
        for nested in nested_functions_in_block(body) {
            self.walk_nested(parent, nested, emitting);
        }
    }

    fn walk_expression_body(
        &mut self,
        parent: usize,
        expression: &'a aim::Expression,
        emitting: bool,
    ) {
        for nested in nested_functions_in_expression(expression) {
            self.walk_nested(parent, nested, emitting);
        }
    }

    /// A closure is a record method like any other: the product files it under
    /// `#~@0>@1*#` and gives it a `CodeItem`. This batch names it but does not generate its
    /// body, so it is filed with a degraded body -- the same treatment every other body
    /// outside the four shapes gets.
    fn walk_nested(&mut self, parent: usize, nested: Nested<'a>, emitting: bool) {
        match nested {
            Nested::Arrow(arrow, _) => {
                let index = self.push(TAG_FUNCTION, nested.self_name(), parent, emitting);
                match &arrow.body {
                    aim::ArrowBody::Block(block) => self.walk_body(index, block, emitting),
                    aim::ArrowBody::Expression(expression) => {
                        self.walk_expression_body(index, expression, emitting)
                    }
                }
            }
            Nested::Function(function, _, _) => {
                let index = self.push(TAG_FUNCTION, nested.self_name(), parent, emitting);
                self.walk_body(index, &function.body, emitting);
            }
            Nested::Class(class, assigned) => self.walk_class(class, assigned, parent, emitting),
        }
    }
}

/// A function or class scope nested directly inside a body or an initializer.
pub(crate) enum Nested<'a> {
    /// An arrow function, plus the name the construct that binds it gives it.
    Arrow(&'a aim::ArrowFunctionExpression, Option<&'a str>),
    /// A function expression, plus the same binding name, plus whether it is an object-literal
    /// method (`{ f() {} }` / `{ get f() {} }`), which the parser flags METHOD
    /// (`parser/expressionParser.cpp:2210`) so `SetFunctionKind` reads `GetMethodKind`
    /// (`compiler/core/pandagen.cpp:64-66`) rather than the plain-function kind.
    Function(&'a aim::FunctionExpression, Option<&'a str>, bool),
    /// A class expression, plus the same binding name. Its class scope is a child of the
    /// enclosing scope just like a function's, and `ClassScope::GetSelfScopeName`
    /// (`binder/scope.cpp:258-278`) names an anonymous one after that binding construct.
    Class(&'a aim::ClassDeclaration, Option<&'a str>),
}

impl<'a> Nested<'a> {
    /// The name `FunctionName`/`GetName` hands a function that declares none of its own.
    ///
    /// `es2panda` files an anonymous function under the name of the construct that binds it:
    /// `FunctionName` takes `func->Id()` when the node has one and otherwise asks `GetName` for
    /// the parent (`util/helpers.cpp:471-491`), whose `VARIABLE_DECLARATOR` branch returns the
    /// declarator's binding (`:494-558`, `:497-503`). The upstream expectation
    /// `test/parser/binder/anonymous-func-name-ts-expected.txt` pins the result: `let a = () => {}`
    /// files `.#*#a`, `a = function () {}` files `.#*#a^1`, and a bare arrow files `.#*#`.
    ///
    /// That name is what makes `let paramsLambda = () => { … }` file `#…*#paramsLambda` instead
    /// of a bare `#…*#`.
    fn self_name(&self) -> String {
        match self {
            Nested::Arrow(_, assigned) => assigned.map(|name| name.to_string()).unwrap_or_default(),
            Nested::Function(function, assigned, _) => function
                .name
                .clone()
                .or_else(|| assigned.map(|name| name.to_string()))
                .unwrap_or_default(),
            Nested::Class(class, assigned) => {
                if class.name.is_empty() {
                    assigned.map(|name| name.to_string()).unwrap_or_default()
                } else {
                    class.name.clone()
                }
            }
        }
    }
}

/// The name a binding pattern contributes to a function expression it is the initializer of.
fn binding_name(pattern: &aim::BindingPattern) -> Option<&str> {
    match pattern {
        aim::BindingPattern::Identifier(name) => Some(name.as_str()),
        _ => None,
    }
}

pub(crate) fn nested_functions_in_block<'a>(block: &'a aim::Block) -> Vec<Nested<'a>> {
    let mut out = Vec::new();
    for statement in &block.statements {
        collect_in_statement(statement, &mut out);
    }
    out
}

pub(crate) fn nested_functions_in_statement<'a>(statement: &'a aim::Statement) -> Vec<Nested<'a>> {
    let mut out = Vec::new();
    collect_in_statement(statement, &mut out);
    out
}

pub(crate) fn nested_functions_in_expression<'a>(
    expression: &'a aim::Expression,
) -> Vec<Nested<'a>> {
    let mut out = Vec::new();
    collect_in_expression(expression, &mut out);
    out
}

/// The closures a `let` / `const` / `var` declaration binds anywhere in its initializers.
///
/// The binder files every function expression under a scope name, including the ones a
/// declarator initializer holds (`Binder::BuildFunction` walks every function node; a direct
/// `let a = () => {}` takes the binding's name, `GetName`'s `VARIABLE_DECLARATOR` branch,
/// `util/helpers.cpp:494-558` `:497-503`). A module-level declaration is compiled by
/// `func_main_0`, which emits `definefunc` for those closures, so the name table must carry
/// them exactly as it does for a declaration inside a function body.
pub(crate) fn nested_functions_in_declaration<'a>(
    declaration: &'a aim::VariableDeclaration,
) -> Vec<Nested<'a>> {
    let mut out = Vec::new();
    collect_in_declaration(declaration, &mut out);
    out
}

fn collect_in_statement<'a>(statement: &'a aim::Statement, out: &mut Vec<Nested<'a>>) {
    match statement {
        aim::Statement::Block(block) => {
            for statement in &block.statements {
                collect_in_statement(statement, out);
            }
        }
        aim::Statement::Expression(statement) => collect_in_expression(&statement.expression, out),
        aim::Statement::Return(statement) => {
            if let Some(argument) = &statement.argument {
                collect_in_expression(argument, out);
            }
        }
        aim::Statement::Throw(statement) => collect_in_expression(&statement.argument, out),
        aim::Statement::If(statement) => {
            collect_in_expression(&statement.test, out);
            collect_in_statement(&statement.consequent, out);
            if let Some(alternate) = &statement.alternate {
                collect_in_statement(alternate, out);
            }
        }
        aim::Statement::While(statement) => {
            collect_in_expression(&statement.test, out);
            collect_in_statement(&statement.body, out);
        }
        aim::Statement::DoWhile(statement) => {
            collect_in_statement(&statement.body, out);
            collect_in_expression(&statement.test, out);
        }
        aim::Statement::For(statement) => {
            match &statement.init {
                Some(aim::ForInit::VariableDeclaration(declaration)) => {
                    collect_in_declaration(declaration, out)
                }
                Some(aim::ForInit::Expression(expression)) => {
                    collect_in_expression(expression, out)
                }
                None => {}
            }
            if let Some(test) = &statement.test {
                collect_in_expression(test, out);
            }
            if let Some(update) = &statement.update {
                collect_in_expression(update, out);
            }
            collect_in_statement(&statement.body, out);
        }
        aim::Statement::ForIn(statement) => {
            collect_in_expression(&statement.right, out);
            collect_in_statement(&statement.body, out);
        }
        aim::Statement::ForOf(statement) => {
            collect_in_expression(&statement.right, out);
            collect_in_statement(&statement.body, out);
        }
        aim::Statement::Switch(statement) => {
            collect_in_expression(&statement.discriminant, out);
            for case in &statement.cases {
                if let Some(test) = &case.test {
                    collect_in_expression(test, out);
                }
                for statement in &case.statements {
                    collect_in_statement(statement, out);
                }
            }
        }
        aim::Statement::Try(statement) => {
            for statement in &statement.block.statements {
                collect_in_statement(statement, out);
            }
            if let Some(handler) = &statement.handler {
                for statement in &handler.body.statements {
                    collect_in_statement(statement, out);
                }
            }
            if let Some(finalizer) = &statement.finalizer {
                for statement in &finalizer.statements {
                    collect_in_statement(statement, out);
                }
            }
        }
        aim::Statement::Labeled(statement) => collect_in_statement(&statement.body, out),
        aim::Statement::With(statement) => {
            collect_in_expression(&statement.object, out);
            collect_in_statement(&statement.body, out);
        }
        aim::Statement::Declaration(aim::Declaration::Variable(declaration)) => {
            collect_in_declaration(declaration, out)
        }
        aim::Statement::ModuleDeclaration(_) => {}
        _ => {}
    }
}

fn collect_in_declaration<'a>(
    declaration: &'a aim::VariableDeclaration,
    out: &mut Vec<Nested<'a>>,
) {
    for declarator in &declaration.declarations {
        let Some(init) = &declarator.init else {
            continue;
        };
        // A function expression that is the declarator's own initializer is named after the
        // binding (`GetName`'s `VARIABLE_DECLARATOR` branch, `util/helpers.cpp:497-503`). One
        // nested deeper inside the initializer keeps the empty name: the same branch reads the
        // node's *direct* parent, so `let a = wrap(() => {})` files a bare `#…*#`.
        let name = binding_name(&declarator.binding);
        match init {
            aim::Expression::Arrow(arrow) => out.push(Nested::Arrow(arrow, name)),
            aim::Expression::Function(function) => {
                out.push(Nested::Function(function, name, false))
            }
            aim::Expression::Class(class) => out.push(Nested::Class(&class.class, name)),
            other => collect_in_expression(other, out),
        }
    }
}

fn collect_in_expression<'a>(expression: &'a aim::Expression, out: &mut Vec<Nested<'a>>) {
    match expression {
        aim::Expression::Arrow(arrow) => out.push(Nested::Arrow(arrow, None)),
        aim::Expression::Function(function) => out.push(Nested::Function(function, None, false)),
        aim::Expression::Class(class) => out.push(Nested::Class(&class.class, None)),
        aim::Expression::Call(call) => {
            collect_in_expression(&call.callee, out);
            for argument in &call.arguments {
                match argument {
                    aim::Argument::Expression(expression) => collect_in_expression(expression, out),
                    aim::Argument::Spread(spread) => collect_in_expression(&spread.argument, out),
                }
            }
        }
        aim::Expression::New(new) => {
            collect_in_expression(&new.callee, out);
            for argument in &new.arguments {
                collect_in_expression(argument, out);
            }
        }
        aim::Expression::Assignment(assignment) => {
            // `a = function () {}` takes the left-hand name (`GetName`'s
            // `ASSIGNMENT_EXPRESSION` / `ASSIGNMENT_PATTERN` branch, `util/helpers.cpp:494-558`);
            // a compound operator cannot name a function, so it keeps the empty name.
            let name = (assignment.operator == "=")
                .then(|| match &assignment.left {
                    aim::AssignmentTarget::Expression(expression) => match &**expression {
                        aim::Expression::Identifier(identifier) => Some(identifier.name.as_str()),
                        _ => None,
                    },
                    aim::AssignmentTarget::Pattern(pattern) => binding_name(pattern),
                })
                .flatten();
            match &*assignment.right {
                aim::Expression::Arrow(arrow) => out.push(Nested::Arrow(arrow, name)),
                aim::Expression::Function(function) => {
                    out.push(Nested::Function(function, name, false))
                }
                aim::Expression::Class(class) => out.push(Nested::Class(&class.class, name)),
                other => collect_in_expression(other, out),
            }
        }
        aim::Expression::Sequence(sequence) => {
            for expression in &sequence.expressions {
                collect_in_expression(expression, out);
            }
        }
        aim::Expression::Conditional(conditional) => {
            collect_in_expression(&conditional.test, out);
            collect_in_expression(&conditional.consequent, out);
            collect_in_expression(&conditional.alternate, out);
        }
        aim::Expression::Parenthesized(parenthesized) => {
            collect_in_expression(&parenthesized.expression, out)
        }
        aim::Expression::Binary(binary) => {
            collect_in_expression(&binary.left, out);
            collect_in_expression(&binary.right, out);
        }
        aim::Expression::Logical(logical) => {
            collect_in_expression(&logical.left, out);
            collect_in_expression(&logical.right, out);
        }
        aim::Expression::Unary(unary) => collect_in_expression(&unary.argument, out),
        aim::Expression::Update(update) => collect_in_expression(&update.argument, out),
        aim::Expression::Await(await_) => collect_in_expression(&await_.argument, out),
        aim::Expression::Yield(yield_) => {
            if let Some(argument) = &yield_.argument {
                collect_in_expression(argument, out);
            }
        }
        aim::Expression::Array(array) => {
            for element in &array.elements {
                match element {
                    aim::ArrayElement::Expression(expression) => {
                        collect_in_expression(expression, out)
                    }
                    // `PandaGen::CreateArray` compiles a spread element's argument in the
                    // same scope (`elem->AsSpreadElement()->Argument()->Compile(this)`,
                    // `compiler/core/pandagen.cpp:1779-1781`), so a function inside it is
                    // nested in this body exactly like an ordinary element and must be
                    // filed on the record as one.
                    aim::ArrayElement::Spread(spread) => {
                        collect_in_expression(&spread.argument, out)
                    }
                    aim::ArrayElement::Elision(_) => {}
                }
            }
        }
        aim::Expression::Object(object) => {
            for property in &object.properties {
                let Some(value) = &property.value else {
                    continue;
                };
                // An object property names the function it holds after its constant key
                // (`GetName`'s `PROPERTY` / `CLASS_PROPERTY` branch); a computed key names
                // nothing.
                let name = property.key.as_deref().filter(|_| !property.computed);
                match value {
                    aim::Expression::Arrow(arrow) => out.push(Nested::Arrow(arrow, name)),
                    aim::Expression::Function(function) => {
                        // `ParsePropertyValue` flags a shorthand method and an object
                        // getter/setter METHOD (`parser/expressionParser.cpp:2186/2210`);
                        // `aim::ObjectProperty.method` carries the shorthand-method bit
                        // (`node.rs:1115`), and an accessor kind is the other METHOD path.
                        let is_method = property.method
                            || matches!(
                                property.kind,
                                aim::PropertyKind::Get | aim::PropertyKind::Set
                            );
                        out.push(Nested::Function(function, name, is_method))
                    }
                    aim::Expression::Class(class) => out.push(Nested::Class(&class.class, name)),
                    other => collect_in_expression(other, out),
                }
            }
        }
        aim::Expression::Template(template) => {
            for expression in &template.expressions {
                collect_in_expression(expression, out);
            }
        }
        aim::Expression::TaggedTemplate(tagged) => {
            collect_in_expression(&tagged.tag, out);
            for expression in &tagged.quasi.expressions {
                collect_in_expression(expression, out);
            }
        }
        aim::Expression::StaticMember(member) => collect_in_expression(&member.object, out),
        aim::Expression::ComputedMember(member) => {
            collect_in_expression(&member.object, out);
            collect_in_expression(&member.expression, out);
        }
        aim::Expression::PrivateField(member) => collect_in_expression(&member.object, out),
        aim::Expression::Chain(chain) => collect_in_expression(&chain.expression, out),
        aim::Expression::TsAs(expression) => collect_in_expression(&expression.expression, out),
        aim::Expression::TsSatisfies(expression) => {
            collect_in_expression(&expression.expression, out)
        }
        aim::Expression::TsTypeAssertion(expression) => {
            collect_in_expression(&expression.expression, out)
        }
        aim::Expression::TsNonNull(expression) => {
            collect_in_expression(&expression.expression, out)
        }
        aim::Expression::TsInstantiation(expression) => {
            collect_in_expression(&expression.expression, out)
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build::lower::ets2aim::frontend::legacy as frontend;
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::SourceType;

    const RECORD: &str = "entry/src/main/ets/pages/Index";

    fn aim_file(source: &str) -> aim::AimFile {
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

    fn names(source: &str) -> Vec<String> {
        let file = aim_file(source);
        scopes(&file, RECORD).names().to_vec()
    }

    fn table(source: &str) -> Vec<String> {
        let file = aim_file(source);
        scopes(&file, RECORD).table().to_vec()
    }

    #[test]
    fn a_module_function_is_filed_under_the_function_tag() {
        assert_eq!(
            names("function helper(): string { return ''; }"),
            vec![String::from("#*#helper")]
        );
        // Nothing asks for `helper`'s full scope name, so it takes no slot.
        assert!(table("function helper(): string { return ''; }").is_empty());
    }

    #[test]
    fn a_class_method_is_filed_under_its_class_slot() {
        let source = "
class Holder {
    run(): void {}
    static make(): Holder { return new Holder(); }
}
";
        // The constructor is registered before the body: `BuildClassDefinition` resolves
        // `classDef->Ctor()` first (`binder/binder.cpp:649-651`), so `#~@0=#Holder` comes first
        // even though the source declares no constructor.
        assert_eq!(
            names(source),
            vec![
                String::from("#~@0=#Holder"),
                String::from("#~@0>#run"),
                String::from("#~@0<#make"),
            ]
        );
        assert_eq!(table(source), vec![String::from("Holder")]);
    }

    #[test]
    fn a_get_set_pair_is_told_apart_by_the_duplicate_suffix() {
        let source = "
class Holder {
    get current(): number { return 0; }
    set current(next: number) {}
}
";
        assert_eq!(
            names(source),
            vec![
                String::from("#~@0=#Holder"),
                String::from("#~@0>#current"),
                String::from("#~@0>#current^1"),
            ]
        );
    }

    #[test]
    fn a_class_property_arrow_is_filed_under_the_constructor() {
        // `@LocalBuilder` is lowered to a class property arrow (`fixtures/local-builder-context/
        // golden.ts:72`, `:88`; `fixtures/v2-local-builder/golden.ts:18`). `Binder`'s
        // `CLASS_PROPERTY` arm for a TS key that is neither static nor `#`-private enters
        // `Helpers::GetContainingConstructor`'s scope and resolves the whole node there
        // (`binder/binder.cpp:860-872`), i.e. the transformer has moved `this.<key> = <value>`
        // into the constructor body. The left side is a member expression, so
        // `GetName(ASSIGNMENT_EXPRESSION)` (`util/helpers.cpp:531-539`) names the function with
        // the empty string: `#~@0=@0*#`, `#~@0=@0*#^1`. The declarator inside the arrow body
        // keeps its own name (`util/helpers.cpp:497-503`), so it is `#~@0=@0**#inner`.
        let source = "
class Holder {
    title = (g: string) => { const inner = () => 1; };
    content = () => 2;
}
";
        assert_eq!(
            names(source),
            vec![
                String::from("#~@0=#Holder"),
                String::from("#~@0=@0*#"),
                String::from("#~@0=@0**#inner"),
                String::from("#~@0=@0*#^1"),
            ]
        );
        // Neither the arrow nor the declarator is a `MethodDefinition`, so the class buffer has
        // no entry for them: `CreateClassPublicBuffer` skips every non-method body statement
        // (`ir/base/classDefinition.cpp:140-146`).
        let file = aim_file(source);
        let buffers = scopes(&file, RECORD).class_buffers();
        assert_eq!(buffers[0].name, "Holder");
        assert_eq!(buffers[0].values, vec![BufferValue::InstanceCount(0)]);
    }

    #[test]
    fn an_implicit_constructor_is_filed_and_claims_the_class_slot() {
        // `BaseThing` has no member at all; the producer still names it `#~@0=#BaseThing`.
        let source = "
class BaseThing {}
class Second {}
";
        assert_eq!(
            names(source),
            vec![
                String::from("#~@0=#BaseThing"),
                String::from("#~@1=#Second"),
            ]
        );
        assert_eq!(
            table(source),
            vec![String::from("BaseThing"), String::from("Second")]
        );
    }

    #[test]
    fn a_closure_is_named_after_the_chain_that_contains_it() {
        let source = "
class Holder {
    run(): void {
        const local = () => 1;
        [1].forEach((item) => item);
    }
}
";
        // The declarator names the arrow it binds (`GetName`'s `VARIABLE_DECLARATOR` branch,
        // `util/helpers.cpp:497-503`; upstream expectation `anonymous-func-name-ts-expected.txt`:
        // `let a = () => {}` files `.#*#a`), so `local` is filed under its own name and the
        // `forEach` callback -- a call argument, whose parent names nothing -- keeps the empty
        // one. Both are then first of their name, so neither carries a `^` duplicate index.
        assert_eq!(
            names(source),
            vec![
                String::from("#~@0=#Holder"),
                String::from("#~@0>#run"),
                String::from("#~@0>@1*#local"),
                String::from("#~@0>@1*#"),
            ]
        );
        // `run` materialises a name because its closures do; the class slot comes first.
        assert_eq!(
            table(source),
            vec![String::from("Holder"), String::from("run")]
        );
    }

    #[test]
    fn an_array_spread_argument_is_searched_for_nested_functions() {
        // `PandaGen::CreateArray` compiles a spread element's argument in the **same** scope
        // (`elem->AsSpreadElement()->Argument()->Compile(this)`,
        // `compiler/core/pandagen.cpp:1779-1781`), so the functions inside it are nested in
        // the enclosing body exactly like an ordinary element's and are filed on the record.
        // `fixtures/configuration-page/actual.ts:1849` is the shape that caught the missing
        // arm: `return [ { … callback: () => {…} }, ...(!item.disableUpdate ? [{ …
        // callback: () => {…} }] : []) ]` files three `callback` arrows, and before this arm
        // the two behind the spread were never registered.
        let source = "
class Holder {
    run(flag: boolean): void {
        const items = [{ callback: () => 1 }, ...(flag ? [{ callback: () => 2 }] : [])];
    }
}
";
        assert_eq!(
            names(source),
            vec![
                String::from("#~@0=#Holder"),
                String::from("#~@0>#run"),
                String::from("#~@0>@1*#callback"),
                String::from("#~@0>@1*#callback^1"),
            ]
        );
        assert_eq!(
            table(source),
            vec![String::from("Holder"), String::from("run")]
        );
    }

    #[test]
    fn a_module_level_closure_has_no_parent_chain() {
        let source = "registerNamedRoute(() => 1, 2);";
        assert_eq!(names(source), vec![String::from("#*#")]);
        assert!(table(source).is_empty());
    }

    #[test]
    fn a_module_level_initializer_closure_is_filed_and_named() {
        // `func_main_0` compiles a module-level declarator, so a closure in its initializer is a
        // method item of the record: the binder files every function expression
        // (`Binder::BuildFunction`) and `GetName` names a direct initializer after the binding
        // (`util/helpers.cpp:494-558`) and an object property after its constant key
        // (`:1050-1068`). Before this rule the closure had no name and `func_main_0` degraded.
        let source = "const cfg = { run: () => 1 };\nconst cb = () => 2;";
        assert_eq!(
            names(source),
            vec![String::from("#*#run"), String::from("#*#cb")]
        );
    }

    #[test]
    fn a_short_scope_name_keeps_its_spelling_instead_of_a_slot() {
        // `@0` is two characters; a one- or two-character name is not shorter than that, so
        // `OptimizeSelfScopeName` leaves it in the name and takes no slot.
        let source = "
class Id {
    run(): void {
        const local = () => 1;
        local();
    }
}
";
        assert_eq!(
            names(source),
            vec![
                String::from("#~Id=#Id"),
                String::from("#~Id>#run"),
                // `local` is the declarator's own name, so it is the scope's self name; it has no
                // child scope, so it never materialises and never takes a table slot of its own.
                String::from("#~Id>@0*#local"),
            ]
        );
        // `run` is three characters and does take slot 0; `Id` is two and does not.
        assert_eq!(table(source), vec![String::from("run")]);
    }

    #[test]
    fn the_class_buffer_lists_instance_methods_then_statics_and_counts_instances() {
        // Measured shape: `AccessorPair` files 6 instance methods, then the static
        // `getEntryName`, and its trailing integer is 6, not 7.
        let source = "
class Pair {
    first(): void {}
    second(): void {}
    static make(): void {}
}
";
        let file = aim_file(source);
        let buffers = scopes(&file, RECORD).class_buffers();
        assert_eq!(buffers.len(), 1);
        let values = &buffers[0].values;
        assert_eq!(buffers[0].name, "Pair");
        assert_eq!(
            values,
            &vec![
                BufferValue::Str(String::from("first")),
                BufferValue::Method(String::from("#~@0>#first")),
                BufferValue::Affiliate(0),
                BufferValue::Str(String::from("second")),
                BufferValue::Method(String::from("#~@0>#second")),
                BufferValue::Affiliate(0),
                BufferValue::Str(String::from("make")),
                BufferValue::Method(String::from("#~@0<#make")),
                BufferValue::Affiliate(0),
                BufferValue::InstanceCount(2),
            ]
        );
    }

    #[test]
    fn a_getter_ends_the_class_buffer() {
        // `ts-getter-setter`'s `class Holder` has exactly `{ 1 [ i32:0 ]}`: the buffer stops at
        // the first getter and the constructor is never an entry.
        let source = "
class Holder {
    run(): void {}
    get current(): number { return 0; }
    set current(next: number) {}
    after(): void {}
}
";
        let file = aim_file(source);
        let buffers = scopes(&file, RECORD).class_buffers();
        assert_eq!(
            buffers[0].values,
            vec![
                BufferValue::Str(String::from("run")),
                BufferValue::Method(String::from("#~@0>#run")),
                BufferValue::Affiliate(0),
                BufferValue::InstanceCount(1),
            ]
        );
    }

    #[test]
    fn the_affiliate_stops_before_a_default_parameter() {
        // `ScriptFunction::FormalParamsLength()` stops at the first parameter carrying a
        // default, so `(want: object = {}, launch: object)` reports 0, not 2
        // (`ir/base/scriptFunction.cpp:28-40`); `CreateClassPublicBuffer` files that value as
        // the method affiliate (`ir/base/classDefinition.cpp:194`).
        let source = "
class Holder {
    onCreate(want: object = {}, launch: object): void {}
}
";
        let file = aim_file(source);
        let buffers = scopes(&file, RECORD).class_buffers();
        assert_eq!(buffers[0].values[2], BufferValue::Affiliate(0));
    }

    #[test]
    fn the_affiliate_is_the_formal_parameter_length() {
        // `ClassDefinition::CreateClassPublicBuffer` passes
        // `func->Function()->FormalParamsLength()` (`ir/base/classDefinition.cpp:194`), which
        // stops before a parameter that carries a default or is a rest element
        // (`ir/base/scriptFunction.cpp:28-40`).
        let source = "
class Holder {
    onCreate(want: object, launch: object): void {}
}
";
        let file = aim_file(source);
        let buffers = scopes(&file, RECORD).class_buffers();
        assert_eq!(buffers[0].values[2], BufferValue::Affiliate(2));
    }

    #[test]
    fn a_private_modified_method_is_an_ordinary_buffer_entry() {
        // `MethodDefinition::IsPrivate()` is the `#`-signed key, not the TS `private`
        // modifier: `CreateClassPublicBuffer` skips `#`-private members only
        // (`ir/base/classDefinition.cpp:152-158`), so a `private`-modified method is listed
        // under its plain key like any other instance member. `fixtures/indent-unit`'s
        // reference buffer is the measured instance: its `private twoSpace()` /
        // `fourSpace()` / `templateText()` are all entries.
        let source = "
class Holder {
    private twoSpace(): number { return 0; }
    fourSpace(): number { return 0; }
}
";
        let file = aim_file(source);
        let buffers = scopes(&file, RECORD).class_buffers();
        assert_eq!(
            buffers[0].values,
            vec![
                BufferValue::Str(String::from("twoSpace")),
                BufferValue::Method(String::from("#~@0>#twoSpace")),
                BufferValue::Affiliate(0),
                BufferValue::Str(String::from("fourSpace")),
                BufferValue::Method(String::from("#~@0>#fourSpace")),
                BufferValue::Affiliate(0),
                BufferValue::InstanceCount(2),
            ]
        );
    }

    #[test]
    fn a_namespace_is_a_filed_iife_over_its_members() {
        // `VisitTsModuleDeclaration` (`parser/transformer/transformer.cpp:2052-2066`): the
        // namespace's own function scope is the IIFE `#&#Holder`, and the member function is a
        // method item under it, `#&@0*#size` -- `Holder` is longer than `@0`, so the member's
        // chain uses the `scopeNames` index.
        let source = "
namespace Holder {
    export function size(): number { return 0; }
}
";
        assert_eq!(
            names(source),
            vec![String::from("#&#Holder"), String::from("#&@0*#size")]
        );
        assert_eq!(table(source), vec![String::from("Holder")]);
    }

    fn first_class(file: &aim::AimFile) -> &aim::ClassDeclaration {
        match &file.statements[0] {
            aim::Statement::Declaration(aim::Declaration::Class(class)) => class,
            _ => panic!("the test source must start with a class declaration"),
        }
    }

    #[test]
    fn a_static_block_is_one_item_of_the_static_initializer() {
        // `BuildClassEnvironment` turns `needStaticInitializer_` on for a `ClassStaticBlock`
        // (`ir/base/classDefinition.cpp:478-483`) exactly as it does for a static property, and
        // `CompileClassInitializer` compiles the block where it stands among them
        // (`compiler/core/function.cpp:196-212`). The class therefore files its
        // `#~@0>#static_initializer` method item and the block is one item of that body.
        let source = "
class Holder {
    static count: number = 0;
    static {
        Holder.count = 1;
    }
    method(): number { return 1; }
}
";
        let file = aim_file(source);
        let init = static_initializer(first_class(&file)).expect("a static block needs one");
        assert_eq!(init.class, "Holder");
        assert_eq!(init.items.len(), 2);
        assert!(matches!(
            init.items[0],
            StaticItem::Field { key: "count", .. }
        ));
        assert!(matches!(init.items[1], StaticItem::Block { .. }));
        assert_eq!(
            names(source),
            vec![
                String::from("#~@0>#static_initializer"),
                String::from("#~@0=#Holder"),
                String::from("#~@0>#method"),
            ]
        );
        // `CreateClassPublicBuffer` walks only `classDef->Body()`
        // (`ir/base/classDefinition.cpp:140-146`) and the initializer is not in it, so the
        // buffer still lists just the declared method.
        assert_eq!(
            scopes(&file, RECORD).class_buffers()[0].values,
            vec![
                BufferValue::Str(String::from("method")),
                BufferValue::Method(String::from("#~@0>#method")),
                BufferValue::Affiliate(0),
                BufferValue::InstanceCount(1),
            ]
        );
    }

    #[test]
    fn an_anonymous_class_expression_is_named_after_its_binding() {
        // `ClassScope::GetSelfScopeName` (`binder/scope.cpp:258-278`): a class definition
        // without an identifier is named after the construct that binds it, which for
        // `const Anonymous = class { … }` is the declarator's binding (`GetName`'s
        // `VARIABLE_DECLARATOR` branch, `util/helpers.cpp:497-503`). The definition's own source
        // name stays empty, and that is the key the record's class tables use.
        let source = "
const Anonymous = class {
    value: number = 1;
};
";
        let file = aim_file(source);
        assert_eq!(names(source), vec![String::from("#~@0=#Anonymous")]);
        let scopes = scopes(&file, RECORD);
        let classes = scopes.classes();
        assert_eq!(classes.len(), 1);
        assert_eq!(classes[0].key, "");
        assert_eq!(classes[0].name, "Anonymous");
        assert_eq!(classes[0].ctor_method(), "#~@0=#Anonymous");
        assert_eq!(classes[0].params, 0);
        let buffers = scopes.class_buffers();
        assert_eq!(buffers.len(), 1);
        assert_eq!(buffers[0].key, "");
        assert_eq!(buffers[0].name, "Anonymous");
        assert_eq!(buffers[0].values, vec![BufferValue::InstanceCount(0)]);
    }

    #[test]
    fn the_two_registered_shapes_lower_without_a_body_degrade() {
        // The measured end of both registrations: the class with a static block and the page
        // with an anonymous class expression both compile their `func_main_0` instead of
        // refusing the class (`static-field` / `class-buffer` were the two reasons).
        for fixture in [
            "arkts-method-reassignment",
            "arkts-prototype-and-class-literal",
        ] {
            let source = std::fs::read_to_string(format!("fixtures/{fixture}/actual.ts"))
                .expect("the fixture page");
            let alloc = Allocator::default();
            let parsed = Parser::new(&alloc, &source, SourceType::ts()).parse();
            assert!(parsed.errors.is_empty(), "{fixture}: {:?}", parsed.errors);
            let ctx = crate::build::lower::ets2aim::frontend::legacy::LowerCtx::new(&source);
            let file = crate::build::lower::ets2aim::frontend::legacy::lower_program(
                &ctx,
                &parsed.program,
            );
            let lowered = crate::aim::backend::abc::record::lower_record(&file, RECORD)
                .expect("the page lowers");
            for reason in ["static-field", "class-buffer"] {
                assert!(
                    !lowered.report.body_degraded.contains_key(reason),
                    "{fixture} still degrades {reason}: {:?}",
                    lowered.report.body_degraded
                );
            }
        }
    }
}
